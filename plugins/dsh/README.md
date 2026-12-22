# DSH 插件（@dsjerry/prompt-lens）

PromptLens 的 DSH 前端（薄壳）。注册 `/prompt-lens` 斜杠命令，调用本机 `prompt-lens` 二进制扫描会话，并把 `--json` 报告渲染成聊天里的摘要；同时监听宿主 `session/event` 的 `turn/end`，把每轮摘要追加到 inbox 供 `prompt-lens suggest` 使用。解析、指标、归因都在 CLI 里，插件不含任何分析逻辑。

## 命令

| 命令 | 作用 |
|---|---|
| `/prompt-lens` | 用法 + 体检（二进制、各数据源、无头 agent） |
| `/prompt-lens here [--project X] [--since 30d]` | 只扫当前项目（默认取会话目录名） |
| `/prompt-lens all [--since 30d] [--source dsh,opencode]` | 扫描全部来源 |
| `/prompt-lens review [N] [--reviewer auto\|mock\|claude\|codex\|dsh]` | 评审 N 轮（默认 5，未指定时透传配置里的 `reviewer`） |
| `/prompt-lens suggest` | 调用 `prompt-lens suggest --json`，渲染最近一轮建议 |
| `/prompt-lens rules [agents\|claude\|dsh]` | 调用 `prompt-lens rules` 导出规则片段，写入 `<root>/reports/rules-<format>.md` 并返回文本 |
| `/prompt-lens report` | 生成完整 markdown 报告，返回路径 |
| `/prompt-lens open` | 用系统默认应用打开最近一份完整报告 |
| `/prompt-lens doctor` | 体检 |

扫描和评审会同时把完整 markdown 写到 `<root>/reports/report-*.md`，摘要末尾给出路径。`<root>` 默认是 `$HOME/.prompt-lens`，环境变量 `PROMPT_LENS_HOME` 非空时优先用它。

`suggest` / `rules` 需要支持对应子命令的较新 CLI；若二进制不支持，卡片会给出明确的「不支持」提示而不是静默失败。`rules` 优先调用 `prompt-lens rules --format <fmt> --json` 取 `rules` 数组（也接受顶层数组 / 对象规则），失败或输出无法解析时回退到纯文本 `prompt-lens rules --format <fmt>`。

## 实时接入：turn/end → inbox

`apply(ctx, config)` 会防御式探测宿主的 `session/event` 监听 API（依次尝试 `ctx.on('session/event', ...)`、`ctx.events.on(...)`、`ctx.inject(['events'], ...)`），宿主不提供时安静跳过，不影响命令功能。DSH 0.3.0-rc.4 的宿主实现使用 `ctx.on('session/event', (session, event) => ...)`，事件带有 `{ type, seq, time, data }`，`turn/end` 的 `data` 为 `{ turn, reason }`。

收到 `turn/end` 时，插件从 `session.snapshotEvents()`（依次兼容 `session.events` / `session.ownEvents()`，并补上当前事件）折叠本轮信息：

- `user/message`（只取 `source.kind === 'user'`；DSH 0.3.0-rc.4 的 time-context / runtime-context / skill-catalog / agent-instructions / tool-jobs / retry / repeat-tool-reminder 等注入消息都忽略；仅缺少 `source.kind` 的旧事件回退兼容）→ `userPrompt`
- `assistant/message` 的文本块 → `assistantText`
- `tool/call` 事件数（没有时退回 assistant 消息里的 `tool-call` 块数）→ `toolCalls`
- `tool/result` 中 `message.isError === true` 或带 `data.error` 的数量 → `toolErrors`
- `turn/start` 与 `turn/end` 的 `time` 差 → `durationMs`（缺失时为 `null`）
- `session.header.cwd`（及其它常见位置 / 会话文件兜底）→ `cwd`，目录名 → `project`

`config.realtime` 默认 `true`，设为 `false` 时不注册监听、不写 inbox。同一 `sessionId + turn` 只写一次（内存中去重，最多保留 512 条键），防止宿主重复投递同一事件。写入是同步追加、错误全部吞掉，避免影响宿主。

inbox 位置：`<root>/inbox/<sessionId 安全化>.jsonl`。文件名只保留 `[A-Za-z0-9._-]`，其他字符替换成 `_`。每行一个 JSON 对象（只追加，不覆盖）：

```json
{"ts":1734787200000,"sessionId":"...","source":"dsh","project":"demo","cwd":"/path/to/demo","turn":1,"userPrompt":"...","assistantText":"...","toolCalls":2,"toolErrors":0,"durationMs":1500}
```

`userPrompt` / `assistantText` 会做路径脱敏（家目录和 `/Users/<name>`、`/home/<name>`、`C:\Users\<name>` 替换为 `~`），并分别截断到 4000 / 8000 字符以内，避免单行过大。`cwd` 按契约原样保留。

## 关于聊天里的显示形式

DSH 对斜杠命令结果默认用「通用命令卡片」：纯文本、不解析 markdown、多行时默认折叠（源码里 `CommandStatusRow` 的 `expanded` 初始为 `false`），宿主插件改不了。但 chat 视图会按**命令名**分发 `conversation.chat.commandview` 插槽（keyed），未被注册的 key 才落到通用卡片——`/team` 命令就是这样自定义渲染的。

所以本插件分两半：

- `index.js`（Host）：跑 `prompt-lens`，输出同时适合纯文本与 markdown 的摘要（「标签：值」、`- ` / `1. ` 列表、空行分块，不用 `**` 和 `| 表格 |`）。
- `client.js`（浏览器端，经 `package.json` 的 `dsh.client` + `exports["./client"]` 声明，由 dsh-client-modules 加载）：注册 `key: 'prompt-lens'`，把结果渲染成**始终展开**的卡片——小标题行 + 第一行加粗 + 其余交给 DSH 自己的 `MarkdownText`，列表、分段都按 DSH 的样式排版。卡片右上角有「复制」按钮（规则/建议卡片可一键复制）：优先 `navigator.clipboard.writeText` 复制卡片完整结果文本，失败时退到 `document.execCommand('copy')`，再失败静默忽略，不影响其它功能。

没有客户端渲染器时（例如远程 Web 端没加载到本插件），自动退回通用纯文本卡片，内容仍然可读（包括 `rules` 返回的片段）。完整表格版报告用 `/prompt-lens open` 在默认应用里看。

## 安装

先确保 `prompt-lens` 可用：`npm install -g @dsjerry/prompt-lens`（自动安装对应平台二进制，需 Node 18+），或从 [GitHub Releases](https://github.com/dsjerry/prompt-lens/releases) 下载二进制；从源码构建用 `cargo build --release`。插件也会按 `../../target/release/prompt-lens` → `~/.cargo/bin/prompt-lens` → PATH 的顺序探测，也可在 profile config 里用 `bin` 指定绝对路径。

### 通过 npm 安装（推荐，一条命令）

**完全退出 DSH** 后执行（macOS 用应用内 dsh CLI，其他系统换成你的 `dsh` 路径）：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add @dsjerry/prompt-lens
```

重开 DSH，输入 `/prompt-lens` 验证；`/prompt-lens suggest` 与 `/prompt-lens rules` 可验证实时 inbox 与规则导出。

卸载：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop remove @dsjerry/prompt-lens
```

### 本地 link（开发 / 离线，Release 包内也含插件）

Release 包与仓库都包含 `plugins/dsh`（`<pkg>` 为解压包目录或仓库根）：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add "link:<pkg>/plugins/dsh"
```

以本地 link 安装时依赖名是 `@local/dsh-prompt-lens`，卸载用：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop remove @local/dsh-prompt-lens
```

## 配置

通过 profile 的 `cordis.patch.yml` 覆盖 `prompt-lens-host` 的 config：

| 键 | 说明 | 默认 |
|---|---|---|
| `bin` | `prompt-lens` 可执行文件路径 | 自动探测 |
| `since` | 默认时间范围 | `all` |
| `timeoutMs` | 单次调用超时 | `60000` |
| `reviewer` | `review` 默认评审器：`auto` / `mock` / `claude` / `codex` / `dsh`；未显式传 `--reviewer` 时透传 | 不传（由 CLI 决定） |
| `sample` | `review` 默认轮数 | `5` |
| `realtime` | 是否监听 `session/event` 的 `turn/end` 并写 inbox | `true` |

环境变量 `PROMPT_LENS_HOME` 用于覆盖 `<root>`（inbox、reports 都会跟着变），测试里可指向临时目录，不碰真实 `$HOME`。

## 开发

```bash
cd plugins/dsh && node --test test/plugin.test.mjs test/client.test.mjs
```

## 未在真实 DSH 中实测的说明

- 本插件的命令、客户端卡片、复制按钮和 `turn/end → inbox` 已用 Node 测试（fake ctx / fake CLI / 测试桩）覆盖，但**尚未在重启后的真实 DSH desktop 里人工验证**：需要完全退出并重开 DSH 后确认 `/prompt-lens suggest`、`/prompt-lens rules` 的卡片渲染、复制按钮是否可点、以及真实 `session/event` 写入的 inbox 文件字段是否符合预期。
- `ctx.on('session/event', ...)` 的签名与 `turn/end` / `user/message` / `assistant/message` / `tool/call` / `tool/result` 字段来自本机 DSH 0.3.0-rc.4 运行时源码探测，并已用隔离 `DSH_HOME` 的真实 headless 运行验证插件加载与 `turn/end` 写入 inbox；桌面 GUI 里的卡片渲染、复制按钮仍待重启 DSH 后人工确认。若宿主版本变化，插件会尽量兜底并安静跳过无法识别的字段。
- 真实 `prompt-lens suggest` / `prompt-lens rules` CLI 子命令由并行任务实现；插件按其 JSON 契约调用，当前测试使用假 CLI 验证透传与渲染，未对真实 CLI 输出做过端到端验证。
