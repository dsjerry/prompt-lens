# PromptLens

**A cross-CLI AI collaboration quality analyzer.** It scans local session history from DSH / OpenCode / Claude Code / Codex CLI / ZCode / Gemini CLI / Cursor, treats each turn as a unit of **user instruction + assistant response + tool results**, and outputs deterministic metrics, likely-rework attribution, optional LLM reviews, and copy-ready rewrite/rule snippets.

[简体中文](README.md) | [English](README.en.md)

[![CI](https://github.com/dsjerry/prompt-lens/actions/workflows/ci.yml/badge.svg)](https://github.com/dsjerry/prompt-lens/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-1.80%2B-orange)

> Status: M0–M4 are implemented and went through one round of real-environment validation (OpenCode v2.4.5 plugin loading and scan, DSH isolated headless plugin loading, real Claude Code / Codex hook triggers, and a real `dsh headless` review). Items still needing manual confirmation (DSH desktop GUI cards / copy button, real Gemini CLI / Cursor samples, release channels) are tracked in [`docs/plan/05-实施计划.md`](docs/plan/05-实施计划.md) (Chinese).

## What it solves

Reading only your prompts mistakes "the model got it wrong" for "the user was unclear." PromptLens analyzes the whole turn, attributes rework first, and then gives matching advice:

| Attribution | Meaning | Suggested direction |
|---|---|---|
| `UnclearPrompt` | Missing constraints, context, or acceptance criteria | Rewrite the prompt |
| `ModelMisread` | Instructions were clear, but the model went off track or ignored constraints | Add examples, split the task |
| `ToolFailure` | A tool or environment failure caused the rework | Switch tools or isolate the failing step |
| `ScopeChange` | A normal change of requirements, not a quality issue | No prompt change needed |

Core design:

- **Whole-turn analysis**: user instruction, assistant response, and tool results together, not prompts alone.
- **Deterministic first**: metrics that can be computed with rules or statistics are not sent to an LLM; the LLM only refines attribution and rewrites.
- **Local-first and lightweight**: a single Rust binary, streaming reads, read-only SQLite, no background daemon by default; absolute paths are redacted by default.
- **Thin plugins**: the DSH / OpenCode plugins only call the CLI's JSON output and render it; they contain no parsing or metrics logic.

## Supported sources

| Source | Static scan | Realtime | Status |
|---|---|---|---|
| **DSH** | `~/.dsh/sessions` (zstd jsonl v4) | DSH plugin `turn/end` → inbox | Verified, implemented |
| **OpenCode** | `~/.local/share/opencode/opencode.db` (read-only SQLite, respects `XDG_DATA_HOME`) | `plugins/opencode` event bridge | Verified; plugin validated on v2.4.5 |
| **Claude Code** | `~/.claude/projects/**/*.jsonl` | `hook` + `init` | Verified, implemented |
| **Codex CLI** | `~/.codex/sessions/**/rollout-*.jsonl` | `hook` + `init` | Verified, implemented |
| Gemini CLI | Best-effort file parsing | — | Needs real sample calibration |
| **ZCode** | `~/.zcode/cli/db/db.sqlite` (read-only SQLite; skips subagent sessions and runtime injections) | — | Verified on a real database (25 root sessions / 491 turns) |
| Cursor | Best-effort file parsing | — | Needs real sample calibration |
| generic | Any jsonl passed via `--path` | — | Fallback (unnormalized) |

## Quick start

### Install

Download the prebuilt package for your platform from [GitHub Releases](https://github.com/dsjerry/prompt-lens/releases) (with matching `.sha256` files):

| Platform | Asset |
|---|---|
| macOS arm64 / x86_64 | `prompt-lens-<tag>-macos-arm64.tar.gz` / `...-macos-x86_64.tar.gz` |
| Linux x86_64 / aarch64 | `prompt-lens-<tag>-linux-x86_64.tar.gz` / `...-linux-aarch64.tar.gz` |
| Windows x86_64 | `prompt-lens-<tag>-windows-x86_64.zip` |

Packages contain the binary, both plugins (`plugins/dsh`, `plugins/opencode`), docs, and examples.

You can also install via npm (Node 18+; the matching binary is pulled in through `optionalDependencies`):

```bash
npm install -g @dsjerry/prompt-lens
# One package contains the CLI shim + prebuilt binaries for macOS/Linux/Windows + DSH/OpenCode plugins
```

You can also build from source (Rust 1.80+; `rusqlite` and `zstd` are bundled, so no system libraries are needed):

```bash
cargo build --release --locked
# Or install into ~/.cargo/bin
cargo install --path crates/cli --locked
```

The examples below assume `prompt-lens` is on `PATH`; when running from the repository build directly, use `./target/release/prompt-lens`.

### 1. Check your environment

```bash
prompt-lens doctors          # Detect data sources and headless reviewers (claude / codex / dsh)
```

### 2. Scan and report

```bash
prompt-lens scan                            # Terminal summary
prompt-lens scan --out report.md            # Full markdown report
prompt-lens scan --html report.html         # Self-contained HTML report (shareable, redacted)
prompt-lens scan --since 30d --project app  # Last 30 days / filter by project
prompt-lens scan --json                     # Report JSON for plugins or frontends
prompt-lens scan --source generic --path ./some.jsonl   # Fallback for arbitrary jsonl
```

### 3. LLM review

Reuses any installed headless coding agent on your machine; no extra API key required. Turns are reviewed serially and cached by content hash.

```bash
prompt-lens review --sample 8 --yes               # auto: claude → codex → dsh
prompt-lens review --reviewer dsh --sample 4 --yes
prompt-lens review --reviewer mock --sample 4     # Offline flow validation
prompt-lens review --export-rules agents.md       # Export only review-produced rules
```

### 4. Rule extraction and export

No model call. Aggregates, deduplicates, and ranks collaboration rules from scan metrics and cached reviews, then exports `AGENTS.md` / `CLAUDE.md` / DSH rule snippets.

```bash
prompt-lens rules --format agents --out AGENTS.md
prompt-lens rules --json
```

### 5. Realtime integration

```bash
prompt-lens init --source claude-code --dry-run   # Preview the hooks config diff, write nothing
prompt-lens init --source claude-code             # Write ~/.claude/settings.json (backup first)
prompt-lens init --source codex                   # Write ~/.codex/hooks.json (backup first)

printf '{"session_id":"s1","cwd":"/tmp/demo"}' | prompt-lens hook claude Stop

prompt-lens suggest                               # Suggestions for the latest inbox event
prompt-lens suggest --json --watch                # Watch for new events
prompt-lens uninstall --source claude-code        # Remove only prompt-lens hook entries
```

`init` / `uninstall` back up existing config, print a unified diff, preserve other hooks (such as entries written by Orca), deduplicate by command, and are idempotent.

### 6. Labeling set and evaluation

```bash
prompt-lens sample --since 30d --n 150 --out prompt-lens-labels.csv   # all suspected rework + random non-rework
python3 scripts/eval-labels.py prompt-lens-labels.csv                 # run after filling label_* columns
```

The CSV includes redacted prompts/assistant excerpts/tool summaries plus the rule verdict. Fill `label_rework` (yes/no) and `label_attribution` (one of the four classes); the evaluator reports rework detection P/R/F1, attribution coverage, accuracy, and a confusion matrix. Protocol: [`docs/labeling.md`](docs/labeling.md) (Chinese).

## Using with Claude Code / Codex

No plugin is needed, only `prompt-lens` on `PATH` (the host runs the hook command directly, so it must be able to find it).

### Static scanning (zero config)

```bash
prompt-lens scan --source claude-code
prompt-lens scan --source codex
prompt-lens scan --source claude-code,codex --since 30d --out report.md
prompt-lens review --source claude-code,codex --sample 8 --reviewer auto --yes
prompt-lens rules --source claude-code,codex --format claude --out CLAUDE.md
```

Default paths: Claude Code uses `~/.claude/projects/**/*.jsonl`; Codex CLI uses `~/.codex/sessions/**/rollout-*.jsonl`.

### Realtime hooks (optional)

```bash
prompt-lens init --source claude-code --dry-run   # Preview the diff, write nothing
prompt-lens init --source claude-code             # Write ~/.claude/settings.json (backup first)
prompt-lens init --source codex                   # Write ~/.codex/hooks.json (backup first)
```

- **Claude Code**: installs `Stop` / `SessionEnd` hooks; use `claude` or `claude -p` normally. **Do not use `--bare`** (it skips all hooks). At `Stop`, the transcript may land ~100 ms later; the hook waits up to 300 ms.
- **Codex CLI**: installs `Stop` / `Interrupt` hooks. New hooks need trust: run `/hooks` interactively in Codex once; non-interactive `codex exec` needs `--dangerously-bypass-hook-trust`.
- Hooks call `prompt-lens hook <claude|codex> <Event>` and append the latest turn to `~/.prompt-lens/inbox/<session>.jsonl`; then run `prompt-lens suggest` or `prompt-lens suggest --watch`.
- Uninstall: `prompt-lens uninstall --source claude-code|codex` (removes only entries containing `prompt-lens hook`, keeps other hooks, also backs up + diffs).
- Windows default config paths: `%USERPROFILE%\.claude\settings.json`, `%USERPROFILE%\.codex\hooks.json`.
- Manual pipeline check:

```bash
printf '{"session_id":"s1","cwd":"/tmp/demo"}' | prompt-lens hook claude Stop
prompt-lens suggest --json
```

Troubleshooting: if `suggest` prints nothing, check whether `<root>/inbox/` has files; if not, verify `prompt-lens` is on the host's `PATH`, Claude is not using `--bare`, and Codex hooks are trusted. A model/credential error from `review` is a local headless-agent environment issue and does not affect `scan`, hooks, or `suggest`; use `--reviewer mock` to validate the flow offline.

## Command reference

| Command | Purpose |
|---|---|
| `scan` | Scan sessions and output a deterministic metrics report |
| `review` | Select turns from the scan for LLM review, refine attribution, and produce rewrites |
| `rules` | Extract collaboration rules from metrics and cached reviews without a model call |
| `suggest` | Read the realtime inbox and produce 1–3 rule-based suggestions (`--review` optionally calls a model, falling back on failure) |
| `hook <claude\|codex> <Event>` | Entry point for hooks: reads an event from stdin and silently writes the inbox |
| `init` / `uninstall` | Install or remove hooks config (backup + diff + never overwrite existing entries) |
| `doctors` | Detect data sources and headless reviewers |
| `sample` | Stratified sampling of suspected-rework / random turns into a labeling CSV |

Shared options (`scan` / `review` / `rules`):

```text
--source <csv>         dsh,opencode,claude-code,codex,zcode,gemini-cli,cursor,generic (all by default)
--since <30d|12h|all>  Time window (all by default)
--project <substr>     Project name filter
--path <file-or-dir>   Explicit path for the generic source; repeatable
--out <file>           Write a markdown report
--html <file>          Write a self-contained HTML report
--json                 Print JSON to stdout
--max-lines <N>        Per-session line limit (default 50000)
--limit <N>            Maximum number of sessions to analyze
--no-redact            Disable path redaction
```

Extra options:

- `review`: `--sample <N>` (default 8), `--reviewer auto|mock|claude|codex|dsh`, `--yes`, `--timeout <seconds>` (default 60), `--no-cache`, `--export-rules <file>`.
- `rules`: `--format agents|claude|dsh` (all three groups by default).
- `sample`: `--out <csv>` (default `prompt-lens-labels.csv`), `--n <N>` (default 150), `--seed <N>` (default 42).
- `suggest`: `--watch` (250 ms polling), `--json`, `--review`.
- `init` / `uninstall`: `--source claude-code|codex`, `--config <path>`; `init` also accepts `--dry-run`.

## Data directory and privacy

The data root is `PROMPT_LENS_HOME` when set and non-empty, otherwise `$HOME/.prompt-lens`:

| Path | Content |
|---|---|
| `<root>/inbox/<session>.jsonl` | Realtime events written by the DSH / OpenCode plugins and `hook`, read by `suggest` |
| `<root>/cache/review/` | Review cache |
| `<root>/reports/` | Reports and rule snippets produced by plugins |

- Reports redact absolute paths by default (`/Users/<name>/x` → `~/x`); disable with `--no-redact`.
- Review sends only redacted user instructions, assistant excerpts, and tool summaries to the local headless agent; session data stays on your machine unless that agent sends it to its own backend.
- The inbox is append-only, one JSON object per line:

```json
{"ts":1767225600000,"sessionId":"ses_abc","source":"dsh|opencode|claude-code|codex","project":"demo","cwd":"~/demo","turn":1,"userPrompt":"...","assistantText":"...","toolCalls":2,"toolErrors":1,"durationMs":1200}
```

## Plugins

### DSH plugin (`plugins/dsh`)

Compatible with DSH 0.3.0-rc.2 through 0.4.x (`engines.dsh: >=0.3.0-rc.2 <0.5.0`; install, startup, and `/prompt-lens` command registration verified on 0.4.0-rc.1). Make sure `prompt-lens` is on `PATH` (`npm install -g @dsjerry/prompt-lens` or the release package; or set `bin` to an absolute path in the profile config), then **fully quit DSH** and install the npm package:

```bash
# macOS; on other systems use your own dsh executable
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add @dsjerry/prompt-lens@0.1.5
```

> Pin an exact version (such as `@0.1.5`) when installing or updating. DSH 0.4's plugin manager follows pnpm's `minimumReleaseAge` release cooldown, so a freshly published version may be skipped or an older version installed by the GUI. Installing an exact version from the CLI records it in the profile's `minimumReleaseAgeExclude` and installs it immediately; with the GUI you can wait out the cooldown, uninstall and install the exact version as prompted, or add it manually to the profile's `pnpm-workspace.yaml`:
>
> ```yaml
> minimumReleaseAgeExclude:
>   - '@dsjerry/prompt-lens@0.1.5'
> ```
>
> Profile paths: `~/.dsh/profiles/desktop/pnpm-workspace.yaml` on macOS/Linux, `%USERPROFILE%\.dsh\profiles\desktop\pnpm-workspace.yaml` on Windows. Restart DSH after installing or updating.

You can also install the local plugin from the release package or repository (`<pkg>` is the extracted package or repository root):

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add "link:<pkg>/plugins/dsh"
```

Reopen DSH and type `/prompt-lens` to verify:

| Command | Purpose |
|---|---|
| `/prompt-lens` | Usage + environment check |
| `/prompt-lens here [--project X]` | Scan the current project only |
| `/prompt-lens all [--since 30d]` | Scan all sources |
| `/prompt-lens review [N]` | Review N turns |
| `/prompt-lens suggest` | Read the realtime inbox and suggest for the latest turn |
| `/prompt-lens rules [agents\|claude\|dsh]` | Export rule snippets to `reports/rules-<format>.md` |
| `/prompt-lens report` / `open` | Generate / open the full report |

The plugin listens for the host's `session/event` `turn/end` events and writes them to the inbox; after each turn, run `/prompt-lens suggest` for suggestions. In the profile's `cordis.patch.yml`, override `prompt-lens-host` config keys `bin` / `since` / `timeoutMs` / `reviewer` / `sample` / `realtime`; cards support one-click copy for rules and suggestions (visuals need manual confirmation after restarting DSH). Uninstall (`@dsjerry/prompt-lens` for the npm install; `@local/dsh-prompt-lens` for a local link):

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop remove @dsjerry/prompt-lens
```

See [`plugins/dsh/README.md`](plugins/dsh/README.md) for full details.

### OpenCode plugin (`plugins/opencode`)

A single-file bridge using only Node built-in modules. It supports both the OpenCode plugin API V2 descriptor and the V1 factory, and appends per-turn summaries to the shared inbox. Recommended terminal install:

```bash
opencode plugin add @dsjerry/prompt-lens
```

You can also copy the single file from the release package or repository manually (no extra dependencies):

```bash
mkdir -p ~/.config/opencode/plugins
cp <pkg>/plugins/opencode/index.js ~/.config/opencode/plugins/prompt-lens.js
```

On Windows the plugin directory is usually `%USERPROFILE%\.config\opencode\plugins\` (use your actual OpenCode config directory). Fully quit and restart OpenCode; a `loading plugin` log line with no `failed to load plugin` means it loaded. After normal chat or `opencode run`, each turn is written to the inbox; inspect suggestions with `prompt-lens suggest` / `prompt-lens suggest --json --watch`. Static scanning via `prompt-lens scan --source opencode` does not depend on the plugin. If `suggest` prints nothing, check `~/.prompt-lens/inbox/` and the OpenCode logs.

See [`plugins/opencode/README.md`](plugins/opencode/README.md) (plugin loading, inbox, `suggest`, and `scan` validated in an isolated OpenCode v2.4.5 run; the V1 compatibility shape and other versions are untested).

## Project layout

```text
crates/core       schema / adapter trait / metrics / attribution / review / report / html / rules / sample
crates/adapters   dsh / opencode / claude-code / codex / zcode / gemini-cli / cursor / generic
crates/cli        prompt-lens binary (scan / review / rules / suggest / hook / init / uninstall / doctors)
plugins/dsh       DSH plugin: host slash commands + browser-side rich cards
plugins/opencode  OpenCode bridge plugin: events → inbox
examples/         Synthetic sanitized samples (claude-code / codex / gemini-cli / cursor / generic)
scripts/bench.sh  Reproducible performance benchmark (synthetic data)
docs/             Format notes, distribution plan, benchmarks, and design plan
.github/          CI (ubuntu + macos; Rust tests + node tests for both plugins)
```

## Documentation

- [`docs/formats.md`](docs/formats.md): session format notes and limitations (Chinese)
- [`docs/distribution.md`](docs/distribution.md): distribution options and unverified channels (GitHub Releases / cargo / Homebrew / npm / dsh plugin)
- [`docs/benchmarks.md`](docs/benchmarks.md): benchmark usage and latest local results
- [`docs/plan/00-概览.md`](docs/plan/00-概览.md): design and implementation plan entry point; progress in [`docs/plan/05-实施计划.md`](docs/plan/05-实施计划.md)
- [`plugins/dsh/README.md`](plugins/dsh/README.md), [`plugins/opencode/README.md`](plugins/opencode/README.md)

## Development and tests

```bash
cargo test --workspace --locked
cargo build --release --locked

(cd plugins/dsh && node --test test/plugin.test.mjs test/client.test.mjs)
(cd plugins/opencode && node --test test/plugin.test.mjs)

bash -n scripts/bench.sh
```

CI runs the tests and release build above on `ubuntu-latest` and `macos-latest` with Node 22.

## Analysis methodology

- **Likely rework** (rules): the current turn contains correction words and is under 200 characters; or the previous turn errored / had at least half of its tool calls fail and the user retries; or the previous model turn ended with a question and the user replies very briefly. Greetings and "continue" do not count.
- **Attribution** (rule-based, refinable by review): scope change > tool failure > model misread > unclear prompt > unattributed, each with evidence.
- **Model-side metrics**: tool loops, tool failures / retries, self-corrections, whether a turn ends with a question, and outcome.
- **Output**: terminal summary + markdown report; `--json` emits a stable `Report` object.

## Known limitations

- Rework word lists are heuristic and will be calibrated on real data; precise judgment is delegated to `review`.
- Claude Code has no explicit turn-end event: a turn is considered done once all tool calls have returned (or none are pending); sessions follow the `uuid`/`parentUuid` ancestor chain of the last leaf as the main branch, ignore branches, do not count `type:"summary"` as a turn, and fall back to file order when `uuid`/`parentUuid` is missing or the chain breaks.
- Old DSH sessions may lack token usage; OpenCode uses session-level tokens.
- The Codex adapter was checked against local rollouts (`response_item` primary; `event_msg` `task_started`/`task_complete`/`token_count`/`item_completed` as supplements; `reasoning` and developer/system injections are excluded).
- Gemini CLI and Cursor use best-effort static parsing: no official Gemini CLI session data was available locally and Cursor is not installed, so fields and storage layout are not verified against real data; unrecognized input produces warnings/empty sessions without panicking.
- Headless review depends on local agents and credentials: `dsh headless` needs a working provider/credential in the DSH profile (otherwise it reports `MISSING_CREDENTIAL`); local `claude -p` / `codex exec` are currently affected by gateway model recognition and account/network issues. Use `--reviewer mock` to validate the flow offline. CI tests do not call a real LLM.
- `rules` only extracts rules from metrics and cached reviews; it does not call a model.
- Homebrew taps, npm packages, and plugin marketplace channels are not published yet; prebuilt binaries are distributed via GitHub Releases (macOS arm64/x64, Linux x86_64/aarch64, Windows x86_64). The Windows package includes the CLI and JS plugins only (`scripts/bench.sh` is Unix-only); see [`docs/distribution.md`](docs/distribution.md).
