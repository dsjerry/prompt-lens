# PromptLens（工作名）

跨 CLI 的 AI 协作质量诊断器（Rust）。扫描本机 DSH / OpenCode / Claude Code 的历史会话，把每一轮「用户指令 + 模型回答 + 工具结果」作为分析单元，输出确定性指标、疑似返工归因和报告；可选调用本机无头 agent 做逐轮评审并生成改写建议。

> 状态：M1 完成（扫描 + 指标 + 规则归因 + 报告），M2 评审流程已接入 `claude -p` / `codex exec` / `dsh headless`，并提供不调用模型的规则提炼与导出（`rules`）。

## 构建与运行

```bash
cd ~/Workspace/prompt-lens
cargo build --release -j 4
./target/release/prompt-lens doctors            # 体检：各数据源与无头 agent 是否可用
./target/release/prompt-lens scan --out report.md          # 扫描全部来源
./target/release/prompt-lens scan --source dsh,opencode --since 30d
./target/release/prompt-lens scan --json        # 输出 Report JSON（插件用）
./target/release/prompt-lens review --sample 8 --yes       # 规则归因 + 本机 agent 评审
./target/release/prompt-lens review --reviewer mock --sample 4   # 离线验证流程
./target/release/prompt-lens review --export-rules agents.md     # 导出规则片段
./target/release/prompt-lens review --reviewer dsh --sample 4 --yes  # 用本机 dsh headless 评审
./target/release/prompt-lens rules --format agents --out AGENTS.md   # 规则提炼并导出单一格式
./target/release/prompt-lens rules --json        # 规则 JSON（插件卡片复制用）
./target/release/prompt-lens scan --source generic --path ./some.jsonl  # 任意 jsonl 兜底
```

依赖：Rust 1.80+，`rusqlite` 与 `zstd` 均为 bundled，无需系统库。首次编译需拉取 crates（如需代理：`export https_proxy=http://127.0.0.1:7890`）。

## 命令

| 命令 | 作用 |
|---|---|
| `scan` | 扫描并输出确定性指标报告（终端摘要 + markdown） |
| `review` | 在 scan 基础上挑轮次做 LLM 评审，修正归因、给出改写与规则片段 |
| `rules` | 不调用模型，从扫描指标与已有评审缓存提炼、去重、排序协作规则，并导出 AGENTS / CLAUDE / DSH 片段 |
| `doctors` | 检测 DSH / OpenCode / Claude Code 数据源，以及 claude / codex / dsh 无头模式 |

`scan` 参数：`--source dsh,opencode,claude-code,generic`、`--since 30d|12h|all`、`--project <子串>`、`--path <jsonl>`、`--out <md>`、`--json`、`--max-lines`、`--limit`、`--no-redact`。
`review` 额外参数：`--sample N`、`--reviewer auto|mock|claude|codex|dsh`、`--yes`、`--timeout`、`--no-cache`、`--export-rules <file>`。
`rules` 参数：复用 scan 的 `--source` / `--since` / `--project` / `--path` / `--max-lines` / `--limit` / `--no-redact`，另有 `--format agents|claude|dsh`（默认输出三类片段）、`--out <file>`、`--json`。规则来源包括扫描指标（`metrics`）与 `~/.prompt-lens/cache/review/*.json` 里的评审缓存（`review-cache`），按频次/影响排序并去重，最多 12 条，每条附项目/次数/归因等证据。默认 markdown 含 `## AGENTS.md`、`## CLAUDE.md`、`## DSH 规则片段` 三组；`--format` 只输出对应片段，`--out` 写文件并打印路径。
`rules --json` 输出稳定结构：`{"generatedAt":"YYYY-MM-DD HH:MM","rules":[{"text":"...","format":"agents|claude|dsh|all","source":"metrics|review-cache","evidence":"..."}]}`。
环境变量 `PROMPT_LENS_HOME`（非空时生效）可覆盖 `~/.prompt-lens` 根目录，评审缓存位于 `<PROMPT_LENS_HOME>/cache/review/`。

## 结构

```
crates/core       schema / adapter trait / metrics / attribution / review / report
crates/adapters   dsh（zstd jsonl）/ opencode（SQLite 只读）/ claude-code / generic
crates/cli        prompt-lens 二进制
plugins/dsh       DSH 插件：index.js（Host，/prompt-lens 斜杠命令）+ client.js（浏览器端富文本渲染）
docs/formats.md   本机核对到的会话格式
docs/plan/        设计与计划（00 概览 → 06 风险），进度与后续候选见 docs/plan/05-实施计划.md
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
| `/prompt-lens report` | 生成完整报告并返回路径 |
| `/prompt-lens open` | 用系统默认应用打开最近一份完整报告 |

完整说明见 `plugins/dsh/README.md`。

## 分析口径

- **疑似返工**（规则）：本轮含纠正词且 < 200 字；或上一轮出错/工具半数失败后用户再次发起；或上一轮模型在追问、本轮只回了很短一句。寒暄与「继续」不计。
- **归因**（规则，可被评审修正）：需求变更 > 工具失败 > 模型理解偏差 > 需求不清 > 未归因，每条附证据。
- **模型侧指标**：工具循环、工具失败/重试、自我纠正、是否以追问收尾、结束状态。
- 报告中的路径默认脱敏（`/Users/<name>/x` → `~/x`）。

## 已知限制

- 返工词表是启发式的，会在真实数据上校准；精确判断交给 `review`。
- Claude Code 没有显式轮次结束事件，工具全部返回即视为完成。
- DSH 旧会话可能没有 token 用量；OpenCode 以会话级 token 为准。
- 无头评审依赖本机 agent：`claude -p` 当前经由自定义网关返回空响应，`codex exec` 报模型与账号不匹配，两者都是环境问题，不是本工具的问题；本机 claude / codex 不可用时可用 `dsh headless`（PATH 中没有 `dsh` 时会探测 macOS 应用路径 `/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh`），流程也可用 `--reviewer mock` 离线验证。
- `rules` 只基于规则指标与已有评审缓存做提炼，不调用模型；测试与演示使用假 `dsh` 脚本 / 合成输入验证命令构造与输出，未在测试中真实调用 LLM。
