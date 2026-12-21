# OpenCode PromptLens 桥接插件

PromptLens 的 OpenCode 薄插件：监听 OpenCode 会话事件，把每轮摘要追加写入共享 inbox（`<root>/inbox/<安全化 sessionId>.jsonl`），作为 `prompt-lens suggest` 的实时数据源。插件只做事件收集与落盘，不做解析、指标或建议；只用 Node 内置模块，没有第三方依赖。

## 支持的 OpenCode 插件 API

- **主目标：OpenCode 插件 API V2**（默认导出描述符 `{ id, server }`，`server` 为插件工厂；本机 OpenCode v2.4.5 的插件入口形态）。
- **兼容：V1 工厂形态**（模块具名导出 `PromptLensPlugin(ctx, options)`，OpenCode 直接调用它拿 hook 表）。
- 同一份 hook 表同时注册两代 hook 名：`event`、`tool.after`（V2）、`tool.execute.after`（V1）、`chat.message`（V1 兼容）、`dispose`。`tool.before` 为空实现（不拦截工具）。
- 事件读取是防御式的：同时兼容 `{ type, properties }`、`{ type, data }`、`{ event: { type, properties } }` 和直接传事件对象；兼容 `session.idle` / `session.status(idle)` / `session.ended` / `session.error` 结束轮次，兼容 `message.updated` + `message.part.updated`（V1/V2 快照事件）与 `session.next.text.*` / `session.text.*`（V2 流式事件）、`tool.execute.after` / `tool.after` / `session.tool.success|failed` / `session.next.tool.*` 统计工具调用与失败。缺字段、坏事件、抛错 getter、inbox 不可写都不会向宿主抛错。

> **未在真实 OpenCode 运行时端到端验证**：当前只用 `node --test` 的 fake ctx/事件验证了契约；字段名与事件形状参考本机安装的 OpenCode v2.4.5 的插件接口与事件模型。不同 OpenCode 版本可能调整字段名或插件加载方式，接入真实 OpenCode 后如 `suggest` 读不到事件，请对照日志检查事件形状（插件本身不会抛错中断会话）。

## 共享 inbox 契约

- 根目录：`PROMPT_LENS_HOME` 非空则用它，否则 `$HOME/.prompt-lens`；inbox 目录为 `<root>/inbox/`。
- 文件名：`sessionId` 只保留 `[A-Za-z0-9._-]`，其他字符替换为 `_`；空值/`.`/`..` 兜底为 `unknown` / `_`。
- 仅追加，每行一个 JSON 对象，字段固定：

```json
{
  "ts": 1767225600000,
  "sessionId": "ses_abc",
  "source": "opencode",
  "project": "demo",
  "cwd": "~/Workspace/demo",
  "turn": 1,
  "userPrompt": "改一下 src/lib.rs",
  "assistantText": "已修改 src/lib.rs。",
  "toolCalls": 2,
  "toolErrors": 1,
  "durationMs": 8300
}
```

- `durationMs` 用该轮第一条用户消息到轮次结束事件的时间；拿不到起始时间时为 `null`。
- 路径脱敏与 CLI 一致：`/Users/<name>/x`、`/home/<name>/x` → `~/x`（作用于 `project`、`cwd`、`userPrompt`、`assistantText`）。`userPrompt` / `assistantText` 超过 8000 字符会截断并加 `…`。
- 同一轮里重复的 `session.idle` 不会重复写；同一 part 的后续快照覆盖旧文本；工具调用按 `callID` / part id 去重。

## 在 OpenCode 中加载

本插件是单文件 ESM（`index.js`），不需要 `npm install` 依赖。未发布到 npm；以下为本地加载方式：

1. 直接放入 OpenCode 全局插件目录（本机为 `~/.config/opencode/plugins/`）：

   ```bash
   mkdir -p ~/.config/opencode/plugins
   cp plugins/opencode/index.js ~/.config/opencode/plugins/prompt-lens.js
   ```

2. 完全退出并重启 OpenCode（或重载插件）。文件导出 `{ id: 'prompt-lens-opencode', server: PromptLensPlugin }` 默认描述符与具名 `PromptLensPlugin` 工厂，按你的 OpenCode 版本支持的形态加载。
3. 每轮结束后应出现 `~/.prompt-lens/inbox/<sessionId>.jsonl`（或 `PROMPT_LENS_HOME/inbox/`）；用 `prompt-lens suggest [--json]` 读取最新一轮。

如果要把插件放到项目级目录或通过 `opencode plugin add` 安装，需要先按你的 OpenCode 版本的插件文档确认包入口格式；本仓库尚未验证这些安装路径（见 `docs/distribution.md`）。

## 配置

配置可通过插件工厂第二参数（如 OpenCode 支持传入插件 options）或 `ctx.config` / `options.config` 传入：

| 键 | 说明 | 默认 |
|---|---|---|
| `realtime` | `false` 时完全不写 inbox（仍返回空 hook 表） | `true` |
| `inbox` | 直接覆盖 inbox 目录路径（优先级高于 `PROMPT_LENS_HOME`，便于测试） | `<root>/inbox` |

例如：

```js
// 概念示例：具体 options 传法取决于 OpenCode 版本
await PromptLensPlugin(ctx, { realtime: true, inbox: '/tmp/prompt-lens-inbox' })
```

如果 OpenCode 目前不向插件传 options，可用环境变量 `PROMPT_LENS_HOME` 控制根目录；要临时关闭实时写入，可在 `~/.config/opencode/plugins/prompt-lens.js` 外包一层：

```js
import { PromptLensPlugin } from '<repo>/plugins/opencode/index.js'
export const promptLens = (ctx) => PromptLensPlugin(ctx, { realtime: false })
export default { id: 'prompt-lens-opencode', server: promptLens }
```

## 开发与测试

```bash
cd plugins/opencode
node --test test/plugin.test.mjs
```

测试用临时 `PROMPT_LENS_HOME` 与 `config.inbox`，不接触真实会话；覆盖 JSONL 字段、文件名安全化、路径脱敏、工具计数去重、`realtime=false`、`config.inbox` 覆盖、坏事件不抛错，以及 V2 流式事件形状。

## 已知限制

- 未在真实 OpenCode 中端到端验证（见上）；OpenCode V1→V2 过渡期字段/加载方式可能变化。
- 只保留每轮的文本与工具计数，不传 token/模型/完整消息结构；完整分析仍走 Rust 静态扫描（`~/.local/share/opencode/opencode.db`）。
- 工具调用在 `message.part.updated`、`tool.after`/`tool.execute.after`、`session.tool.*` 多路事件同时出现时按 id 去重；若某版本各通道 id 完全不同，可能多计一次（`suggest` 只用粗略阈值）。
- 写入是同步追加（每轮一次、量很小）；inbox 文件不会自动轮转或清理。
