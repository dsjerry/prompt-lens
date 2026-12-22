# PromptLens

**A cross-CLI AI collaboration quality analyzer.** Scan local session history from DSH / OpenCode / Claude Code / Codex CLI / Gemini CLI / Cursor, analyze each turn (user instruction + assistant response + tool results), and get deterministic metrics, likely-rework attribution, optional LLM reviews, and copy-ready rewrite/rule snippets.

[简体中文 README](https://github.com/dsjerry/prompt-lens/blob/main/README.md) · [English README](https://github.com/dsjerry/prompt-lens/blob/main/README.en.md) · [GitHub](https://github.com/dsjerry/prompt-lens)

## Install

```bash
npm install -g @dsjerry/prompt-lens
# or run without installing:
npx @dsjerry/prompt-lens doctors
```

This package is a thin Node shim. The matching prebuilt binary is installed automatically through `optionalDependencies` (`prompt-lens-darwin-arm64`, `prompt-lens-darwin-x64`, `prompt-lens-linux-x64`, `prompt-lens-linux-arm64`, `prompt-lens-windows-x64`). Requires Node 18+.

Other installation options (GitHub Releases archives, `cargo install`, Homebrew coming later) are documented in the [repository](https://github.com/dsjerry/prompt-lens#quick-start).

## Quick start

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

## Plugins

```bash
opencode plugin add prompt-lens-plugin-opencode
dsh plugin --profile desktop add prompt-lens-plugin-dsh
```

Plugins write per-turn summaries to `~/.prompt-lens/inbox/` (override with `PROMPT_LENS_HOME`); `prompt-lens suggest` reads the latest event.

## Privacy

Reports redact absolute paths by default (`--no-redact` disables). Session data stays local; `review` only sends redacted summaries to a local headless agent. See the repository README for full docs, supported sources, and known limitations.
