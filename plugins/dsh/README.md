# @local/dsh-prompt-lens

PromptLens 的 DSH 前端（薄壳）。注册 `/prompt-lens` 斜杠命令，调用本机 `prompt-lens` 二进制扫描会话，并把 `--json` 报告渲染成聊天里的摘要。解析、指标、归因都在 CLI 里，插件不含任何分析逻辑。

## 命令

| 命令 | 作用 |
|---|---|
| `/prompt-lens` | 用法 + 体检（二进制、各数据源、无头 agent） |
| `/prompt-lens here [--project X] [--since 30d]` | 只扫当前项目（默认取会话目录名） |
| `/prompt-lens all [--since 30d] [--source dsh,opencode]` | 扫描全部来源 |
| `/prompt-lens review [N] [--reviewer auto\|mock\|claude\|codex]` | 评审 N 轮（默认 5） |
| `/prompt-lens report` | 生成完整 markdown 报告，返回路径 |
| `/prompt-lens open` | 用系统默认应用打开最近一份完整报告 |
| `/prompt-lens doctor` | 体检 |

扫描和评审会同时把完整 markdown 写到 `~/.prompt-lens/reports/`，摘要末尾给出路径。

## 关于聊天里的显示形式

DSH 对斜杠命令结果默认用「通用命令卡片」：纯文本、不解析 markdown、多行时默认折叠（源码里 `CommandStatusRow` 的 `expanded` 初始为 `false`），宿主插件改不了。但 chat 视图会按**命令名**分发 `conversation.chat.commandview` 插槽（keyed），未被注册的 key 才落到通用卡片——`/team` 命令就是这样自定义渲染的。

所以本插件分两半：

- `index.js`（Host）：跑 `prompt-lens`，输出同时适合纯文本与 markdown 的摘要（「标签：值」、`- ` / `1. ` 列表、空行分块，不用 `**` 和 `| 表格 |`）。
- `client.js`（浏览器端，经 `package.json` 的 `dsh.client` + `exports["./client"]` 声明，由 dsh-client-modules 加载）：注册 `key: 'prompt-lens'`，把结果渲染成**始终展开**的卡片——小标题行 + 第一行加粗 + 其余交给 DSH 自己的 `MarkdownText`，列表、分段都按 DSH 的样式排版。

没有客户端渲染器时（例如远程 Web 端没加载到本插件），自动退回通用纯文本卡片，内容仍然可读。完整表格版报告用 `/prompt-lens open` 在默认应用里看。

## 安装

先构建 CLI（插件默认找 `../../target/release/prompt-lens`，其次 `~/.cargo/bin/prompt-lens`，最后 PATH）：

```bash
cd ~/Workspace/prompt-lens && cargo build --release -j 4
```

完全退出 DSH 后注册本地 bundle（与 `dsh-doubao` 同一方式）：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add "link:$HOME/Workspace/prompt-lens/plugins/dsh"
```

重开 DSH，输入 `/prompt-lens` 验证。

卸载：

```bash
".../bin/dsh" plugin --profile desktop remove @local/dsh-prompt-lens
```

## 配置

通过 profile 的 `cordis.patch.yml` 覆盖 `prompt-lens-host` 的 config：

| 键 | 说明 | 默认 |
|---|---|---|
| `bin` | `prompt-lens` 可执行文件路径 | 自动探测 |
| `since` | 默认时间范围 | `all` |
| `timeoutMs` | 单次调用超时 | `60000` |

## 开发

```bash
cd plugins/dsh && node --test test/plugin.test.mjs
```
