# 会话格式核对（2026-12-21，本机）

只记录结构，不含会话内容。

## DSH v4

- 路径：`~/.dsh/sessions/<编码后的项目路径>/<session-id>/session.v4.jsonl.zstd`（zstd 压缩的 jsonl，同级有 `session.lock`）。
- 首行：`{"type":"session","version":4,"id","cwd","createdAt"(epoch ms),"agentPreset",...}`。
- 后续每行：`{"type","seq","time"(epoch ms),"data"}`。
- 关键事件：

| type | data 要点 |
|---|---|
| `turn/start` / `turn/end` | `turn` 编号；end 带 `reason.kind` = completed / aborted / error |
| `user/message` | `content[]`（text）；**`source.kind` 只有 `user` 才是真实输入**，其余为 time-context / skill-catalog / agent-instructions / runtime-context / tool-jobs / user-approval / model-selection |
| `assistant/message` | `turn`、`step`、`message.content[]`（text / reasoning / tool-call{id,name,arguments}）、`usage{inputTokens,outputTokens,cacheReadTokens,totalTokens}`，`totalTokens = input + output + cacheRead` |
| `tool/result` | `message.toolCallId`、`message.isError`、`message.content[]`（text）、`meta{cwd/files/truncated}` |

- 旧会话 `usage` 可能全为 0。
- 本机：11 个会话文件，约 86 个用户轮次。

## OpenCode（session_v2 schema）

- 路径：`~/.local/share/opencode/opencode.db`（SQLite，WAL）。
- 表：`session_v2`、`session_message`、`session_part`（还有 account / credential 等敏感表，适配器不读取）。
- `session_v2`：`id, directory, model(JSON 字符串，可空), time_created, time_updated, tokens_input, tokens_output, tokens_cache_read, tokens_cache_write, idle_outcome`。
- `session_message`：`id, session_id, type, seq, time_created, data(JSON)`。`type` 取值：user / assistant / idle / synthetic / system / compaction / model-switched。
  - `user`：`data.text`。
  - `assistant`：`data.tokens{input,output,reasoning,cache{read,write}}`、`data.model`、`data.finish`。
  - `idle`：`data.outcome` = succeeded / failed / interrupted，表示本轮结束状态。
- `session_part`：`message_id, ordinal, type, data`。`type`：text / reasoning / tool。
  - `tool`：`data.name`、`data.state.status`（completed / error / …）、`data.state.content[]`、`data.state.time{start,end}`。
- 本机：8 个会话，25 个用户轮次。

## Claude Code

- 路径：`~/.claude/projects/<编码目录>/<session-id>.jsonl`。
- 每行：`type` = user / assistant / summary；`message.content` 为字符串或块数组（text / tool_use / tool_result）；`message.usage{input_tokens,output_tokens,cache_read_input_tokens,cache_creation_input_tokens}`；`timestamp` 为 ISO 8601。
- 事件链：user / assistant 事件带 `uuid` 与 `parentUuid`（根为 `null`），组成一棵事件树。
  - 主线：取文件顺序中最后一个无子事件的叶子，沿 `parentUuid` 回溯到根再反转；同一 `parentUuid` 下的其他分支不进入主线。
  - 压缩/摘要：`type:"summary"` 行（通常只有 `summary` 与 `leafUuid`，无 `uuid`/`parentUuid`）只作压缩标记，不作为轮次；压缩后若从新的根（`parentUuid` 为 `null` 或指向缺失 uuid）继续，各条根链按最早出现位置排序合并，不丢轮次。
  - 兼容与容错：缺少 `uuid`/`parentUuid` 或 `parentUuid` 指向缺失事件（链断）时，按各链在原文件中的出现顺序处理；只有 `uuid` 的行按原文件顺序；简化的 `{role, content}` 行同样兼容。
  - 坏 JSON 行跳过并汇总为 warning；`max_lines` 截断保留前 N 行并警告。
- 过滤与回填：`isMeta` 及 `<command-name>` / `<local-command*>` / `<system-reminder>` / `Caveat:` 开头的用户内容不作为 prompt；`tool_result` 按 `tool_use_id` 回填工具成功/失败、错误摘要与耗时；`message.usage` 按轮次聚合。
- 没有显式轮次结束事件；助手回复后所有工具调用均已返回（或无挂起工具）即视为完成，用户提问后尚无助手回复保持未知。
- 本机：7 个会话文件，10 个用户轮次。
