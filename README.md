# PromptLens

**跨 CLI 的 AI 协作质量诊断器**：扫描本机 DSH / OpenCode / Claude Code / Codex CLI / ZCode / Gemini CLI / Cursor 的历史会话，把每一轮「用户指令 + 模型回答 + 工具结果」作为分析单元，输出确定性指标、疑似返工归因、LLM 评审与可粘贴的改写/规则片段。

[简体中文](README.md) | [English](README.en.md)

[![CI](https://github.com/dsjerry/prompt-lens/actions/workflows/ci.yml/badge.svg)](https://github.com/dsjerry/prompt-lens/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-1.80%2B-orange)

> 状态：M0–M4 已实现并完成一轮真实环境验证（OpenCode v2.4.5 插件加载与扫描、DSH 隔离 headless 插件加载、Claude Code / Codex 真实 hooks 触发、`dsh headless` 真实评审）。仍需人工确认的项（DSH desktop GUI 卡片/复制按钮、Gemini CLI / Cursor 真实样本、发布渠道）见 [`docs/plan/05-实施计划.md`](docs/plan/05-实施计划.md)。

## 它解决什么

只看你的 prompt，会把「模型做错了」误判成「用户没说清」。PromptLens 分析整轮交互，并先判断返工原因，再给出对应建议：

| 归因 | 含义 | 建议方向 |
|---|---|---|
| `UnclearPrompt` | 需求不清：指令缺约束、素材或验收条件 | 改写提示词 |
| `ModelMisread` | 模型理解偏差：指令清楚但做偏/忽略约束 | 补样例、拆步骤 |
| `ToolFailure` | 工具或环境失败导致 | 换工具、单独跑通失败步骤 |
| `ScopeChange` | 正常需求变更，不算质量问题 | 无需修改提示词 |

核心设计：

- **整轮分析**：用户指令 + 模型回答 + 工具结果一起看，不只看 prompt。
- **确定性优先**：能用规则和统计计算的指标不交给 LLM；LLM 只做归因修正与改写。
- **本地优先、资源克制**：Rust 单二进制，流式解析，SQLite 只读，默认无后台常驻进程；路径默认脱敏。
- **插件是薄前端**：DSH / OpenCode 插件只调用 CLI 的 JSON 输出并渲染，不含解析与指标代码。

## 支持的数据源

| 来源 | 静态扫描 | 实时接入 | 状态 |
|---|---|---|---|
| **DSH** | `~/.dsh/sessions`（zstd jsonl v4） | DSH 插件 `turn/end` → inbox | 已核对，已实现 |
| **OpenCode** | `~/.local/share/opencode/opencode.db`（SQLite 只读，遵守 `XDG_DATA_HOME`） | `plugins/opencode` 事件桥接 | 已核对；插件已在 v2.4.5 实测 |
| **Claude Code** | `~/.claude/projects/**/*.jsonl` | `hook` + `init` | 已核对，已实现 |
| **Codex CLI** | `~/.codex/sessions/**/rollout-*.jsonl` | `hook` + `init` | 已核对，已实现 |
| Gemini CLI | 文件解析（best-effort） | — | 待真实样本校准 |
| **ZCode** | `~/.zcode/cli/db/db.sqlite`（SQLite 只读；跳过 subagent 子会话与运行时注入） | — | 已在真实库核对（25 个根会话 / 491 轮） |
| Cursor | 文件解析（best-effort） | — | 待真实样本校准 |
| generic | `--path` 指定任意 jsonl | — | 兜底（未归一化） |

## 快速开始

### 安装

从 [GitHub Releases](https://github.com/dsjerry/prompt-lens/releases) 下载对应平台的预编译包（附 `.sha256` 校验）：

| 平台 | 资产 |
|---|---|
| macOS arm64 / x86_64 | `prompt-lens-<tag>-macos-arm64.tar.gz` / `...-macos-x86_64.tar.gz` |
| Linux x86_64 / aarch64 | `prompt-lens-<tag>-linux-x86_64.tar.gz` / `...-linux-aarch64.tar.gz` |
| Windows x86_64 | `prompt-lens-<tag>-windows-x86_64.zip` |

压缩包内含二进制、两个插件（`plugins/dsh`、`plugins/opencode`）、文档与样例。

也可以通过 npm 安装（需 Node 18+，会按当前平台通过 `optionalDependencies` 自动装上对应二进制）：

```bash
npm install -g @dsjerry/prompt-lens
# 单个包内含 CLI shim + macOS/Linux/Windows 5 个平台预编译二进制 + DSH/OpenCode 插件
```

也可以从源码构建（需要 Rust 1.80+；`rusqlite` 与 `zstd` 均为 bundled，无需系统库）：

```bash
cargo build --release --locked
# 或安装到 ~/.cargo/bin
cargo install --path crates/cli --locked
```

以下示例假设 `prompt-lens` 已在 PATH；直接运行仓库构建时用 `./target/release/prompt-lens`。

### 1. 体检

```bash
prompt-lens doctors          # 检测各数据源与无头评审器（claude / codex / dsh）
```

### 2. 扫描与报告

```bash
prompt-lens scan                            # 终端摘要
prompt-lens scan --out report.md            # 完整 markdown 报告
prompt-lens scan --html report.html         # 自包含 HTML 报告（可分享，已脱敏）
prompt-lens scan --since 30d --project app  # 只看最近 30 天 / 指定项目
prompt-lens scan --json                     # Report JSON（供插件或前端消费）
prompt-lens scan --source generic --path ./some.jsonl   # 任意 jsonl 兜底
```

### 3. LLM 评审

复用本机已装的无头 agent，不要求额外 API key；按需串行调用，结果按内容哈希缓存。

```bash
prompt-lens review --sample 8 --yes               # auto：claude → codex → dsh
prompt-lens review --reviewer dsh --sample 4 --yes
prompt-lens review --reviewer mock --sample 4     # 离线验证流程
prompt-lens review --export-rules agents.md       # 只导出评审产出的规则片段
```

### 4. 规则提炼与导出

不调用模型，从扫描指标与已有评审缓存提炼、去重、排序协作规则，可导出 `AGENTS.md` / `CLAUDE.md` / DSH 规则片段。

```bash
prompt-lens rules --format agents --out AGENTS.md
prompt-lens rules --json
```

### 5. 实时接入

```bash
prompt-lens init --source claude-code --dry-run   # 预览 hooks 配置 diff，不写入
prompt-lens init --source claude-code             # 写入 ~/.claude/settings.json（先备份）
prompt-lens init --source codex                   # 写入 ~/.codex/hooks.json（先备份）

printf '{"session_id":"s1","cwd":"/tmp/demo"}' | prompt-lens hook claude Stop

prompt-lens suggest                               # 读取 inbox 最新一条给建议
prompt-lens suggest --json --watch                # 持续监听新事件
prompt-lens uninstall --source claude-code        # 只移除 prompt-lens hook 条目
```

`init` / `uninstall` 会先备份原配置、打印 unified diff、保留已有 hooks（例如 Orca 写入的条目），按 command 去重且幂等。

### 6. 标注集与评估

```bash
prompt-lens sample --since 30d --n 150 --out prompt-lens-labels.csv   # 全量疑似返工 + 随机非返工补足
python3 scripts/eval-labels.py prompt-lens-labels.csv                 # 填完 label_* 后跑评估
```

导出的 CSV 包含脱敏后的用户指令/模型摘录/工具摘要与规则判定，填 `label_rework`（yes/no）与 `label_attribution`（`unclear_prompt` / `model_misread` / `tool_failure` / `none`；主动追加/变更需求属正常迭代，记 no 不计返工），评估脚本输出返工检出 P/R/F1、归因覆盖率、准确率与混淆矩阵。标注口径与评测记录见 [`docs/labeling.md`](docs/labeling.md)。

> **评测现状（如实说明）**：3 个真实返工 golden fixture 全部通过。另有 LLM 预标注 + codex 交叉标注（**未人工复核**）的三套样本：120 条调参集上规则 P≈96%、R≈98%；60 条交叉集 P≈97%、R≈97%；但在**完全未参与调参的新留出集**（60 条，10 条规则已标 + 50 条随机）上只有 P≈91%、R≈44%——规则明显偏保守、召回不足，正在继续补缺陷表述信号。不要把调参集数字当对外准确率。

## 在 Claude Code / Codex 中使用

不需要安装插件，只需 `prompt-lens` 在 PATH 中（hook 由宿主执行，必须能直接找到命令）。

### 直接静态扫描（零配置）

```bash
prompt-lens scan --source claude-code
prompt-lens scan --source codex
prompt-lens scan --source claude-code,codex --since 30d --out report.md
prompt-lens review --source claude-code,codex --sample 8 --reviewer auto --yes
prompt-lens rules --source claude-code,codex --format claude --out CLAUDE.md
```

默认路径：Claude Code 为 `~/.claude/projects/**/*.jsonl`，Codex CLI 为 `~/.codex/sessions/**/rollout-*.jsonl`。

### 实时 hooks（可选）

```bash
prompt-lens init --source claude-code --dry-run   # 先预览 diff，不写入
prompt-lens init --source claude-code             # 写入 ~/.claude/settings.json（先备份）
prompt-lens init --source codex                   # 写入 ~/.codex/hooks.json（先备份）
```

- **Claude Code**：写入 `Stop` / `SessionEnd` hook；正常用 `claude` 或 `claude -p`。**不要加 `--bare`**（它会跳过所有 hooks）。`Stop` 时 transcript 可能晚约百毫秒落盘，hook 最多等待 300ms。
- **Codex CLI**：写入 `Stop` / `Interrupt` hook。新 hooks 需要信任：交互式在 Codex 里执行 `/hooks` 信任一次；非交互 `codex exec` 需要加 `--dangerously-bypass-hook-trust`。
- hooks 调用 `prompt-lens hook <claude|codex> <Event>`，把最后一轮追加到 `~/.prompt-lens/inbox/<session>.jsonl`；之后运行 `prompt-lens suggest` 或 `prompt-lens suggest --watch`。
- 卸载：`prompt-lens uninstall --source claude-code|codex`（只移除含 `prompt-lens hook` 的条目，保留其他 hooks，同样备份 + diff）。
- Windows 默认配置路径：`%USERPROFILE%\.claude\settings.json`、`%USERPROFILE%\.codex\hooks.json`。
- 手动验证链路：

```bash
printf '{"session_id":"s1","cwd":"/tmp/demo"}' | prompt-lens hook claude Stop
prompt-lens suggest --json
```

排查：`suggest` 没输出先看 `<root>/inbox/` 是否生成文件；没有则确认 `prompt-lens` 在宿主 PATH 中、Claude 未使用 `--bare`、Codex hooks 已信任。`review` 报模型/凭据错误属于本机无头 agent 环境问题，不影响 `scan`、hooks 与 `suggest`，可用 `--reviewer mock` 离线验证流程。

## 命令速查

| 命令 | 作用 |
|---|---|
| `scan` | 扫描会话并输出确定性指标报告 |
| `review` | 在 scan 基础上挑选轮次做 LLM 评审，修正归因并给出改写 |
| `rules` | 从指标与评审缓存提炼协作规则，不调用模型 |
| `suggest` | 读取实时 inbox，规则给出 1–3 条建议（`--review` 可选调用模型，失败降级） |
| `hook <claude\|codex> <Event>` | 供 hooks 配置调用：从 stdin 读事件，安静写入 inbox |
| `init` / `uninstall` | 安装或卸载 hooks 配置（备份 + diff + 不覆盖已有条目） |
| `doctors` | 检测各数据源与无头评审器是否可用 |
| `sample` | 分层抽样疑似返工/随机轮次，导出人工标注 CSV |

共用参数（`scan` / `review` / `rules`）：

```text
--source <csv>         dsh,opencode,claude-code,codex,zcode,gemini-cli,cursor,generic（默认全部）
--since <30d|12h|all>  时间范围（默认 all）
--project <子串>       项目名过滤
--path <文件或目录>    generic 来源显式路径，可多次
--out <file>           写出 markdown 报告
--html <file>          写出自包含 HTML 报告
--json                 stdout 输出 JSON
--max-lines <N>        单会话读取上限（默认 50000）
--limit <N>            最多分析多少个会话
--no-redact            关闭路径脱敏
```

额外参数：

- `review`：`--sample <N>`（默认 8）、`--reviewer auto|mock|claude|codex|dsh`、`--yes`、`--timeout <秒>`（默认 60）、`--no-cache`、`--export-rules <file>`。
- `rules`：`--format agents|claude|dsh`（默认同时输出三类片段）。
- `sample`：`--out <csv>`（默认 `prompt-lens-labels.csv`）、`--n <N>`（默认 150）、`--seed <N>`（默认 42）。
- `suggest`：`--watch`（250ms 轮询）、`--json`、`--review`。
- `init` / `uninstall`：`--source claude-code|codex`、`--config <path>`；`init` 另有 `--dry-run`。

## 数据目录与隐私

数据根目录优先取环境变量 `PROMPT_LENS_HOME`（非空时生效），否则 `$HOME/.prompt-lens`：

| 路径 | 内容 |
|---|---|
| `<root>/inbox/<session>.jsonl` | 实时事件（DSH / OpenCode 插件与 `hook` 写入，`suggest` 读取） |
| `<root>/cache/review/` | 评审结果缓存 |
| `<root>/reports/` | 插件生成的报告与规则片段 |

- 报告默认对绝对路径脱敏（`/Users/<name>/x` → `~/x`），`--no-redact` 可关闭。
- 评审只把脱敏后的用户指令、模型回答摘录与工具摘要发送给本机无头 agent；会话数据默认不出本机。
- inbox 只追加写入；每行一个 JSON 对象：

```json
{"ts":1767225600000,"sessionId":"ses_abc","source":"dsh|opencode|claude-code|codex","project":"demo","cwd":"~/demo","turn":1,"userPrompt":"...","assistantText":"...","toolCalls":2,"toolErrors":1,"durationMs":1200}
```

## 插件

### DSH 插件（`plugins/dsh`）

兼容 DSH 0.3.0-rc.2 ~ 0.4.x（`engines.dsh: >=0.3.0-rc.2 <0.5.0`，0.4.0-rc.1 已实测安装、启动与 `/prompt-lens` 命令注册）。先确保 `prompt-lens` 在 PATH 中（`npm install -g @dsjerry/prompt-lens` 或 Release 包；也可在 profile config 里配 `bin` 绝对路径），**完全退出 DSH** 后注册 npm 包：

```bash
# macOS；其他系统把命令换成你的 dsh 可执行文件
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add @dsjerry/prompt-lens@0.1.5
```

> 建议安装/更新时指定精确版本（如上面的 `@0.1.5`，可按需替换）。DSH 0.4 的插件管理使用 pnpm 的 `minimumReleaseAge` 发布冷却期：刚发布的新版本在 GUI 自动更新时可能暂不安装或装成旧版本。用命令行安装精确版本时，pnpm 会把它记入 profile 的 `minimumReleaseAgeExclude` 并立即安装；若用 GUI，可等冷却期、按提示先卸载再安装精确版本，或手动在 profile 的 `pnpm-workspace.yaml` 添加：
>
> ```yaml
> minimumReleaseAgeExclude:
>   - '@dsjerry/prompt-lens@0.1.5'
> ```
>
> profile 路径：macOS/Linux `~/.dsh/profiles/desktop/pnpm-workspace.yaml`，Windows `%USERPROFILE%\.dsh\profiles\desktop\pnpm-workspace.yaml`。安装/更新后重启 DSH。

也可以使用 Release 包或仓库里的本地插件（`<pkg>` 为解压包目录或仓库根）：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add "link:<pkg>/plugins/dsh"
```

重开 DSH 后输入 `/prompt-lens` 验证：

| 命令 | 作用 |
|---|---|
| `/prompt-lens` | 用法 + 体检 |
| `/prompt-lens here [--project X]` | 只扫当前项目 |
| `/prompt-lens all [--since 30d]` | 扫描全部来源 |
| `/prompt-lens review [N]` | 评审 N 轮 |
| `/prompt-lens suggest` | 读取实时 inbox，给出最近一轮建议 |
| `/prompt-lens rules [agents\|claude\|dsh]` | 导出规则片段并写入 `reports/rules-<format>.md` |
| `/prompt-lens report` / `open` | 生成 / 打开完整报告 |

插件监听宿主 `session/event` 的 `turn/end` 并写入 inbox；每轮结束可用 `/prompt-lens suggest` 看建议。profile 的 `cordis.patch.yml` 可覆盖 `prompt-lens-host` 的 `bin` / `since` / `timeoutMs` / `reviewer` / `sample` / `realtime`；卡片支持一键复制规则与建议（需重启 DSH 后人工确认视觉效果）。卸载（npm 方式用 `@dsjerry/prompt-lens`，本地 link 方式用 `@local/dsh-prompt-lens`）：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop remove @dsjerry/prompt-lens
```

完整说明见 [`plugins/dsh/README.md`](plugins/dsh/README.md)。

### OpenCode 插件（`plugins/opencode`）

纯 Node 内置模块单文件桥接，兼容 OpenCode 插件 API V2 描述符与 V1 工厂，把每轮摘要追加到共享 inbox。推荐用 OpenCode 终端命令安装：

```bash
opencode plugin add @dsjerry/prompt-lens
```

也可以手动复制 Release 包或仓库里的单文件（无需额外依赖）：

```bash
mkdir -p ~/.config/opencode/plugins
cp <pkg>/plugins/opencode/index.js ~/.config/opencode/plugins/prompt-lens.js
```

Windows 插件目录通常为 `%USERPROFILE%\.config\opencode\plugins\`（以 OpenCode 实际配置目录为准）。完全退出并重启 OpenCode，日志出现 `loading plugin` 且无 `failed to load plugin` 即加载成功；正常聊天或 `opencode run` 后每轮写入 inbox，再用 `prompt-lens suggest` / `prompt-lens suggest --json --watch` 查看建议。静态扫描 `prompt-lens scan --source opencode` 不依赖插件。若 `suggest` 无输出，检查 `~/.prompt-lens/inbox/` 与 OpenCode 日志。

详见 [`plugins/opencode/README.md`](plugins/opencode/README.md)（已在 OpenCode v2.4.5 隔离环境实测插件加载、inbox、`suggest` 与 `scan`；V1 兼容形态与其他版本未实测）。

## 项目结构

```text
crates/core       schema / adapter trait / metrics / attribution / review / report / html / rules / sample
crates/adapters   dsh / opencode / claude-code / codex / zcode / gemini-cli / cursor / generic
crates/cli        prompt-lens 二进制（scan / review / rules / suggest / hook / init / uninstall / doctors）
plugins/dsh       DSH 插件：Host 斜杠命令 + 浏览器端富文本卡片
plugins/opencode  OpenCode 插件桥接：事件 → inbox
examples/         合成脱敏样例（claude-code / codex / gemini-cli / cursor / generic）
scripts/bench.sh  可重复性能基准（合成数据）
docs/             格式核对、分发方案、基准与设计计划
.github/          CI（ubuntu + macos；Rust 测试 + 两个插件 node 测试）
```

## 文档

- [`docs/formats.md`](docs/formats.md)：各家会话格式核对记录与限制
- [`docs/distribution.md`](docs/distribution.md)：分发方案与未验证渠道说明（GitHub Releases / cargo / Homebrew / npm / dsh plugin）
- [`docs/benchmarks.md`](docs/benchmarks.md)：基准脚本用法与最近本机结果
- [`docs/plan/00-概览.md`](docs/plan/00-概览.md)：设计与实施计划入口；进度见 [`docs/plan/05-实施计划.md`](docs/plan/05-实施计划.md)
- [`plugins/dsh/README.md`](plugins/dsh/README.md)、[`plugins/opencode/README.md`](plugins/opencode/README.md)

## 开发与测试

```bash
cargo test --workspace --locked
cargo build --release --locked

(cd plugins/dsh && node --test test/plugin.test.mjs test/client.test.mjs)
(cd plugins/opencode && node --test test/plugin.test.mjs)

bash -n scripts/bench.sh
```

CI 在 `ubuntu-latest` 与 `macos-latest`（Node 22）上运行上述测试与 release 构建。

## 分析口径

- **疑似返工**（规则）：本轮含纠正词且 < 200 字；或上一轮出错 / 工具半数失败后用户再次发起；或上一轮模型在追问、本轮只回了很短一句。寒暄与「继续」不计。
- **归因**（规则，可被评审修正）：需求变更 > 工具失败 > 模型理解偏差 > 需求不清 > 未归因，每条附证据。
- **模型侧指标**：工具循环、工具失败/重试、自我纠正、是否以追问收尾、结束状态。
- **输出**：终端摘要 + markdown 报告；`--json` 输出稳定 `Report` 对象。

## 已知限制

- 返工词表是启发式的，会在真实数据上校准；精确判断交给 `review`。
- Claude Code 没有显式轮次结束事件：助手回复后工具全部返回（或无挂起工具）即视为完成；会话按 `uuid`/`parentUuid` 取最后叶子的祖先链为主线，分支忽略，`type:"summary"` 不计轮次，缺 `uuid`/`parentUuid` 或链断时退回原文件顺序。
- DSH 旧会话可能没有 token 用量；OpenCode 以会话级 token 为准。
- Codex 适配器已按本机 rollout 核对（`response_item` 为主，`event_msg` 的 `task_started`/`task_complete`/`token_count`/`item_completed` 补充；`reasoning` 与 developer/system 注入不计入）。
- Gemini CLI 与 Cursor 为 best-effort 静态解析：本机无官方 Gemini CLI 会话数据、未安装 Cursor，字段与存储结构未经真实数据核对；无法识别时只产出 warning 与空会话，不 panic。
- 无头评审依赖本机 agent 与凭据：`dsh headless` 需要在 DSH profile 中配置可用的 provider/凭据（缺少时报 `MISSING_CREDENTIAL`）；本机 `claude -p` / `codex exec` 当前分别受网关模型识别与账号/网络环境影响，可用 `--reviewer mock` 离线验证流程。CI 测试不调用真实 LLM。
- `rules` 只基于规则指标与已有评审缓存做提炼，不调用模型。
- Homebrew tap、npm 包与插件市场渠道尚未发布；预编译二进制通过 GitHub Releases 提供（macOS arm64/x64、Linux x86_64/aarch64、Windows x86_64），Windows 包仅含 CLI 与 JS 插件（`scripts/bench.sh` 仅 Unix），见 [`docs/distribution.md`](docs/distribution.md)。
