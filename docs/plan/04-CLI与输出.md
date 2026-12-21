# 04 CLI 与输出

## 1. 命令设计

| 命令 | 作用 | 关键参数 |
|---|---|---|
| `prompt-lens scan` | 扫描本机所有已安装 CLI 的会话，输出确定性指标报告 | `--since 30d` `--source claude-code,codex` `--project <name>` `--path <dir>` `--out report.md` `--json` |
| `prompt-lens review` | 在 scan 基础上追加 LLM 评审 | `--sample 8` `--turn <id>` `--reviewer claude\|codex\|dsh\|auto` `--yes` |
| `prompt-lens suggest` | 读取实时 inbox，给出最近一轮的建议 | `--watch` 持续监听 |
| `prompt-lens hook <claude\|codex> <Event>` | 供 hooks 配置调用的入口 | 读取 stdin 事件 JSON |
| `prompt-lens init` | 安装/更新 hooks 配置（备份 + diff 确认） | `--source claude-code` `--dry-run` |
| `prompt-lens doctors` | 体检：检测各 CLI 是否安装、数据路径是否存在、解析器版本 | |

## 2. 报告结构（markdown）

```
# PromptLens 报告  <日期范围>  <来源：Claude Code, DSH>

## 概览
会话数 / 轮数 / 疑似返工率 / 工具失败率 / 模型绕圈轮数 / Token 合计 / 缓存命中比

## 按项目
| 项目 | 轮数 | 疑似返工率 | 主要归因 | 失败率 | Token | 等级 |

## 返工归因分布
| 归因 | 次数 | 占比 | 典型轮次 |
| 需求不清 | | | #12, #30 |
| 模型理解偏差 | | | |
| 工具失败 | | | |
| 需求变更（不计入质量问题） | | | |

## 主要问题（按影响排序）
1. 返工集中在 <项目>：N 轮疑似纠正，其中 X 轮归因为"需求不清"，典型句："……"
2. 模型绕圈：<项目> 有 M 轮工具循环 > 10 次，涉及工具："……"
3. 工具失败集中在 <工具名>：M 次，常见错误："……"
4. …

## 逐轮评审（如启用 review）
### 轮 #12  <会话短 id>  <项目>
上一轮用户：……
上一轮模型：……（截断）
本轮用户：……
规则归因：需求不清（confidence 0.6）
评审归因：模型理解偏差 —— 模型忽略了"不要改测试文件"
缺的约束：……
模型问题：……
改写建议：……（可复制）

## 可导出的片段
### AGENTS.md / CLAUDE.md / DSH 规则建议
- ……

## 解析说明
来源适配器版本、解析失败条数、被截断的会话、缓存命中的评审
```

## 3. 输出格式

- 终端：表格 + 颜色等级，默认不输出逐轮详情。
- `--out report.md`：完整 markdown。
- `--json`：`Report` 对象原样输出，供 DSH 插件或其他前端消费。
- `--export-rules agents.md`：只导出可粘贴的规则片段。

## 4. 实时建议（suggest）

- hook 在 `Stop` 事件写入 `~/.prompt-lens/inbox/<session>.jsonl`。
- `suggest` 读取最新一条，用规则快速给出 1–3 条建议（默认不调模型，`--review` 才调）。
- 输出保持在一屏内，可复制。

## 5. DSH 插件作为前端

- 命令面板：扫描本项目 / 扫描全部 / 查看最近报告。
- 渲染：复用 core 的 `Report` → 插件内表格。
- 设置：开启实时建议、选择 reviewer。
- 插件内不实现任何解析和指标逻辑。

## 6. 配置文件

`~/.prompt-lens/config.json`：

```json
{
  "since": "30d",
  "sources": ["claude-code", "codex", "opencode", "dsh"],
  "reviewer": "auto",
  "sample": 8,
  "limits": { "maxLinesPerSession": 50000, "maxConcurrentAdapters": 2 },
  "privacy": { "redactPaths": true }
}
```

## 7. 隐私

- 报告默认对绝对路径做脱敏（只保留项目名），`--no-redact` 关闭。
- 评审只发送用户 prompt 与指标，发送前列出将发送的轮次。
