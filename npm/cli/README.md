# PromptLens

**A cross-CLI AI collaboration quality analyzer.** Scan local session history from DSH / OpenCode / Claude Code / Codex CLI / Gemini CLI / Cursor, analyze each turn (user instruction + assistant response + tool results), and get deterministic metrics, likely-rework attribution, optional LLM reviews, and copy-ready rewrite/rule snippets.

[简体中文 README](https://github.com/dsjerry/prompt-lens/blob/main/README.md) · [English README](https://github.com/dsjerry/prompt-lens/blob/main/README.en.md) · [GitHub](https://github.com/dsjerry/prompt-lens)

This single package contains:

- the `prompt-lens` CLI shim and prebuilt binaries for **macOS arm64/x64, Linux x86_64/arm64, and Windows x64** (all platforms bundled);
- the DSH plugin (`/prompt-lens` slash commands + realtime `turn/end` inbox);
- the OpenCode plugin bridge (per-turn events → inbox).

Requires Node 18+.

## Install

```bash
npm install -g @dsjerry/prompt-lens
# or run without installing:
npx @dsjerry/prompt-lens doctors
```

## CLI quick start

```bash
prompt-lens doctors                     # detect data sources and headless reviewers
prompt-lens scan                        # scan local sessions, print summary
prompt-lens scan --out report.md        # full markdown report
prompt-lens scan --json                 # stable Report JSON
prompt-lens review --sample 8 --yes     # LLM review via local claude / codex / dsh
prompt-lens rules --format agents --out AGENTS.md

# Realtime hooks (Claude Code / Codex)
prompt-lens init --source claude-code --dry-run
prompt-lens init --source claude-code
prompt-lens init --source codex
prompt-lens suggest
```

## Plugins (same package)

```bash
# OpenCode
opencode plugin add @dsjerry/prompt-lens

# DSH (fully quit DSH first; adjust the dsh path on your system)
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add @dsjerry/prompt-lens@0.1.5
```

The DSH plugin declares `engines.dsh: >=0.3.0-rc.2 <0.5.0` (DSH 0.3.0-rc.2 through 0.4.x) and is verified on DSH 0.4.0-rc.1.

> Pin an exact version (e.g. `@0.1.5`) when installing/updating DSH: DSH 0.4's plugin manager follows pnpm's `minimumReleaseAge` release cooldown, so the GUI may skip a freshly published version or install an older one. Installing an exact version via the CLI adds it to `minimumReleaseAgeExclude` in the profile's `pnpm-workspace.yaml` (`~/.dsh/profiles/desktop/pnpm-workspace.yaml`, Windows `%USERPROFILE%\.dsh\profiles\desktop\pnpm-workspace.yaml`). Restart DSH after installing/updating.

Plugins write per-turn summaries to `~/.prompt-lens/inbox/` (override with `PROMPT_LENS_HOME`); `prompt-lens suggest` reads the latest event.

## Privacy

Reports redact absolute paths by default (`--no-redact` disables). Session data stays local; `review` only sends redacted summaries to a local headless agent. See the repository README for full docs, supported sources, and known limitations.
