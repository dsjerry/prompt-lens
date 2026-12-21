# PromptLens（工作名）

跨 CLI 的 AI 协作质量诊断器（Rust）。扫描本机 DSH / OpenCode / Claude Code / Codex CLI / Gemini CLI / Cursor 的历史会话，把每一轮「用户指令 + 模型回答 + 工具结果」作为分析单元，输出确定性指标、疑似返工归因和报告；可选调用本机无头 agent 做逐轮评审并生成改写建议。

> 状态：M0–M4 已实现（DSH / OpenCode / Claude Code / Codex 适配 + Gemini CLI / Cursor best-effort；`dsh headless` 评审与 `rules` 导出；实时 `hook` / `suggest` / `init` / `uninstall`；DSH 与 OpenCode 插件桥接；CI 与基准）。仍需真实环境验证的项见 `docs/plan/05-实施计划.md` 进度更新。

## 构建与运行

```bash
cd ~/Workspace/prompt-lens
cargo build --release -j 4
./target/release/prompt-lens doctors            # 体检：各数据源与无头 agent 是否可用
./target/release/prompt-lens scan --out report.md          # 扫描全部来源
./target/release/prompt-lens scan --source dsh,opencode,codex --since 30d
./target/release/prompt-lens scan --json        # 输出 Report JSON（插件用）
./target/release/prompt-lens review --sample 8 --yes       # 规则归因 + 本机 agent 评审
./target/release/prompt-lens review --reviewer mock --sample 4   # 离线验证流程
./target/release/prompt-lens review --export-rules agents.md     # 导出规则片段
./target/release/prompt-lens review --reviewer dsh --sample 4 --yes  # 用本机 dsh headless 评审
./target/release/prompt-lens rules --format agents --out AGENTS.md   # 规则提炼并导出单一格式
./target/release/prompt-lens rules --json        # 规则 JSON（插件卡片复制用）
./target/release/prompt-lens scan --source generic --path ./some.jsonl  # 任意 jsonl 兜底

# 实时接入（hooks + inbox）
./target/release/prompt-lens init --source claude-code --dry-run   # 预览 hooks 配置 diff（不写入）
./target/release/prompt-lens init --source codex                  # 写入 ~/.codex/hooks.json（先备份）
printf '{"session_id":"s1","cwd":"/tmp/demo"}' | ./target/release/prompt-lens hook claude Stop
./target/release/prompt-lens suggest                              # 读取 inbox 最新一条给建议
./target/release/prompt-lens suggest --json --watch               # 持续监听并输出 JSON
./target/release/prompt-lens uninstall --source claude-code       # 只移除 prompt-lens hook 条目
```

依赖：Rust 1.80+，`rusqlite` 与 `zstd` 均为 bundled，无需系统库。首次编译需拉取 crates（如需代理：`export https_proxy=http://127.0.0.1:7890`）。

## 命令

| 命令 | 作用 |
|---|---|
| `scan` | 扫描并输出确定性指标报告（终端摘要 + markdown） |
| `review` | 在 scan 基础上挑轮次做 LLM 评审，修正归因、给出改写与规则片段 |
| `hook <claude\|codex> <Event>` | hooks 配置调用的入口：从 stdin 读事件 JSON，安静写入 inbox（不调模型、不重扫） |
| `suggest` | 读取 inbox 最新一条事件，规则快速给出 1–3 条可复制建议；`--watch` 轮询新事件 |
| `init` | 安装/更新 hooks 配置：备份原文件、打印 unified diff、保留已有 hooks、按 command 去重幂等 |
| `uninstall` | 移除 hooks 配置里 command 含 `prompt-lens hook` 的条目，保留其他 hooks，同样备份 + diff |
| `rules` | 不调用模型，从扫描指标与已有评审缓存提炼、去重、排序协作规则，并导出 AGENTS / CLAUDE / DSH 片段 |
| `doctors` | 检测全部适配器（DSH / OpenCode / Claude Code / Codex / Gemini CLI / Cursor / generic）与无头评审器（claude / codex / dsh） |

`scan` 参数：`--source dsh,opencode,claude-code,codex,gemini-cli,cursor,generic`（默认即全部来源；generic 需配 `--path`）、`--since 30d|12h|all`、`--project <子串>`、`--path <jsonl>`、`--out <md>`、`--json`、`--max-lines`、`--limit`、`--no-redact`。
`review` 额外参数：`--sample N`、`--reviewer auto|mock|claude|codex|dsh`、`--yes`、`--timeout`、`--no-cache`、`--export-rules <file>`。
`rules` 参数：复用 scan 的 `--source` / `--since` / `--project` / `--path` / `--max-lines` / `--limit` / `--no-redact`，另有 `--format agents|claude|dsh`（默认输出三类片段）、`--out <file>`、`--json`。规则来源包括扫描指标（`metrics`）与 `~/.prompt-lens/cache/review/*.json` 里的评审缓存（`review-cache`），按频次/影响排序并去重，最多 12 条，每条附项目/次数/归因等证据。默认 markdown 含 `## AGENTS.md`、`## CLAUDE.md`、`## DSH 规则片段` 三组；`--format` 只输出对应片段，`--out` 写文件并打印路径。
`rules --json` 输出稳定结构：`{"generatedAt":"YYYY-MM-DD HH:MM","rules":[{"text":"...","format":"agents|claude|dsh|all","source":"metrics|review-cache","evidence":"..."}]}`。
`suggest` 参数：`--watch`（250ms 轮询新追加事件，Ctrl-C 结束）、`--json`（稳定 JSON：`sessionId/source/project/ts/suggestions`）、`--review`（可选调用本机无头 agent，失败自动降级为规则建议）。
`hook` 参数：位置参数 `<claude|codex>` 与 `<Event>`（如 `Stop` / `SessionEnd` / `Interrupt`）；stdin 缺字段或坏 JSON、未知事件均安静退出码 0。
`init` 参数：`--source claude-code|codex`（默认 `claude-code`，默认路径 `~/.claude/settings.json` / `~/.codex/hooks.json`）、`--config <path>`（覆盖配置路径，便于测试）、`--dry-run`（只打印 diff，不写入/不备份）。文件已存在时先备份为 `<file>.bak-<timestamp>`。
`uninstall` 参数：`--source claude-code|codex`、`--config <path>`。
环境变量 `PROMPT_LENS_HOME`（非空时生效）可覆盖 `~/.prompt-lens` 根目录，评审缓存位于 `<PROMPT_LENS_HOME>/cache/review/`。

### 实时 inbox 契约

数据根目录优先取 `PROMPT_LENS_HOME`（非空），否则 `$HOME/.prompt-lens`；inbox 为 `<root>/inbox/`。每行一个 JSON 对象，文件名由 sessionId 安全化（只保留 `[A-Za-z0-9._-]`，其他替换为 `_`），只追加写入：

```json
{"ts":1797865266210,"sessionId":"...","source":"dsh|opencode|claude-code|codex","project":"demo","cwd":"~/demo","turn":1,"userPrompt":"...","assistantText":"...","toolCalls":2,"toolErrors":1,"durationMs":1200}
```

`prompt-lens hook` 从事件 JSON 提取 `session_id/sessionId`、`cwd`、`transcript_path`、`stop_hook_active` 等，并从事件或 transcript jsonl（Claude Code / Codex rollout）读取最后一轮后按上述格式追加；路径默认脱敏。

## 结构

```
crates/core       schema / adapter trait / metrics / attribution / review / report
crates/adapters   dsh（zstd jsonl）/ opencode（SQLite 只读）/ claude-code / codex（rollout jsonl）/ gemini-cli / cursor（best-effort）/ generic
crates/cli        prompt-lens 二进制
plugins/dsh       DSH 插件：index.js（Host，/prompt-lens 斜杠命令）+ client.js（浏览器端富文本渲染）
plugins/opencode  OpenCode 插件桥接：事件 → ~/.prompt-lens/inbox/<session>.jsonl（供 suggest 读取）
examples/         合成脱敏小样例：codex/、gemini-cli/、cursor/、claude-code/、generic/（均为 DEMO 假数据）
scripts/bench.sh  可重复性能基准（合成数据，不读真实会话）
docs/formats.md   本机核对到的会话格式（Codex / Claude Code 已核对；Gemini CLI / Cursor 为 best-effort 猜测）
docs/distribution.md  分发方案（cargo install / Homebrew / npm optionalDependencies / dsh plugin）
docs/benchmarks.md    基准脚本用法与最近本机结果
docs/plan/        设计与计划（00 概览 → 06 风险），进度与后续候选见 docs/plan/05-实施计划.md
.github/workflows/ci.yml  CI：cargo test / release build / 两个插件 node --test
reports/          扫描产出的报告
```

## 设计与计划

`docs/plan/00-概览.md` 是入口：路线 B（独立工具 + 多家适配）的定位、分层（采集 / 归一化 / 分析 / 输出）与各文档索引；`05-实施计划.md` 记录 M0–M4 的进度与后续候选。

## DSH 插件

`plugins/dsh` 已以本地 link 注册到 DSH desktop profile（`dsh plugin --profile desktop add link:...`）。打开 DSH 后：

| 命令 | 作用 |
|---|---|
| `/prompt-lens` | 用法 + 体检 |
| `/prompt-lens here [--project X]` | 只扫当前项目 |
| `/prompt-lens all [--since 30d]` | 扫描全部来源 |
| `/prompt-lens review [N]` | 评审 N 轮 |
| `/prompt-lens suggest` | 读取实时 inbox，给出最近一轮建议 |
| `/prompt-lens rules [agents\|claude\|dsh]` | 导出规则片段并写入 `reports/rules-<format>.md` |
| `/prompt-lens report` | 生成完整报告并返回路径 |
| `/prompt-lens open` | 用系统默认应用打开最近一份完整报告 |

插件还会监听宿主 `session/event` 的 `turn/end` 并写入 inbox（`<root>/inbox/<session>.jsonl`）。完整说明见 `plugins/dsh/README.md`。

## OpenCode 插件桥接

`plugins/opencode` 是纯 Node 内置模块的单文件插件：监听 OpenCode 会话事件（防御式兼容插件 API V1 工厂与 V2 `{ id, server }` 描述符，事件 `session.*`、`message.*`、`tool.after` / `tool.execute.after` 等），把每轮摘要追加到共享 inbox：

- 根目录：`PROMPT_LENS_HOME` 非空则用它，否则 `$HOME/.prompt-lens`；文件为 `<root>/inbox/<安全化 sessionId>.jsonl`。
- 每行 JSON：`ts, sessionId, source("opencode"), project, cwd, turn, userPrompt, assistantText, toolCalls, toolErrors, durationMs`；路径脱敏，错误吞掉不影响宿主。
- 配置支持 `realtime`（`false` 完全不写）与 `inbox`（直接覆盖 inbox 目录）。

本地加载（未在真实 OpenCode 端到端验证，详见 `plugins/opencode/README.md`）：

```bash
cp plugins/opencode/index.js ~/.config/opencode/plugins/prompt-lens.js
# 重启 OpenCode；每轮结束后用 prompt-lens suggest [--json] 读取最新事件
cd plugins/opencode && node --test test/plugin.test.mjs
```

## 分发与工程质量

- 分发方案与未验证限制：`docs/distribution.md`（`cargo install --path crates/cli --locked`、Homebrew tap、npm `optionalDependencies` 平台二进制、`dsh plugin add <git 地址>` 与 PATH 检测）。
- 性能基准：`docs/benchmarks.md` / `scripts/bench.sh`（合成 jsonl，不依赖真实会话；最近本机 50×50 约 10000 行：22–23 ms / 峰值约 7 MB）。
- Golden 样例：`examples/generic/golden-session.jsonl` + `crates/adapters/tests/generic_golden.rs`（解析、usage、工具状态/耗时、返工归因、坏行容错）。
- CI：`.github/workflows/ci.yml`（ubuntu + macos；`cargo test`、`cargo build --release`、`plugins/opencode` 与 `plugins/dsh` 的 `node --test`）。

## 分析口径

- **疑似返工**（规则）：本轮含纠正词且 < 200 字；或上一轮出错/工具半数失败后用户再次发起；或上一轮模型在追问、本轮只回了很短一句。寒暄与「继续」不计。
- **归因**（规则，可被评审修正）：需求变更 > 工具失败 > 模型理解偏差 > 需求不清 > 未归因，每条附证据。
- **模型侧指标**：工具循环、工具失败/重试、自我纠正、是否以追问收尾、结束状态。
- 报告中的路径默认脱敏（`/Users/<name>/x` → `~/x`）。

## 已知限制

- 返工词表是启发式的，会在真实数据上校准；精确判断交给 `review`。
- Claude Code 没有显式轮次结束事件：助手回复后工具全部返回（或无挂起工具）即视为完成，用户提问后尚无回复保持未知；会话按 `uuid`/`parentUuid` 取最后叶子的祖先链为主线，分支忽略，`type:"summary"` 不计轮次，缺 `uuid`/`parentUuid` 或链断时退回原文件顺序。
- DSH 旧会话可能没有 token 用量；OpenCode 以会话级 token 为准。
- Codex 适配器已按本机 rollout 核对（`response_item` 为主、`event_msg` 的 `task_started`/`task_complete`/`token_count`/`item_completed` 补充；`reasoning` 与 developer/system 注入不计入）。
- Gemini CLI 与 Cursor 为 best-effort 静态解析：本机无官方 Gemini CLI 会话数据、未安装 Cursor，字段与存储结构未经真实数据核对；无法识别时只产出 warning 与空会话，不 panic。
- 无头评审依赖本机 agent：`claude -p` 当前经由自定义网关返回空响应，`codex exec` 报模型与账号不匹配，两者都是环境问题，不是本工具的问题；本机 claude / codex 不可用时可用 `dsh headless`（PATH 中没有 `dsh` 时会探测 macOS 应用路径 `/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh`），流程也可用 `--reviewer mock` 离线验证。
- `rules` 只基于规则指标与已有评审缓存做提炼，不调用模型；测试与演示使用假 `dsh` 脚本 / 合成输入验证命令构造与输出，未在测试中真实调用 LLM。
