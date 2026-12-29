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

## Codex CLI（rollout jsonl，本机已核对）

- 路径：`~/.codex/sessions/<YYYY>/<MM>/<DD>/rollout-*.jsonl`（递归匹配 `rollout-*.jsonl`；`id` 取文件名）。
- 每行一个事件，顶层 `{timestamp(ISO 8601), ordinal?, type, payload}`。`type` 取值：`session_meta` / `response_item` / `event_msg` / `turn_context` / `token_usage_record` / `world_state`。
- `session_meta`：`payload.cwd`、`payload.id/session_id`、`payload.timestamp`、`originator`、`cli_version`。
- `turn_context`：`payload.cwd`、`payload.model`（用于补全项目名与模型）。
- `response_item`（主数据源）：
  - `payload.type = "message"`：`role` = user / assistant / developer；`content[]` 为块数组，块类型 `input_text` / `output_text` / `text`，取 `text`。
  - `role=user` 里可能混入 `<environment_context>` / `<user_instructions>` 等注入文本，适配器按前缀过滤，不计入用户轮次。
  - `payload.type = "function_call"` / `"custom_tool_call"` / `"local_shell_call"`：`name`、`call_id`、`arguments`（或 `input`）、`status`。
  - `payload.type = "function_call_output"` / `"custom_tool_call_output"` / `"local_shell_call_output"`：`call_id`、`output`（字符串或 `[{type, text}]`），与调用配对后判定工具状态与耗时。
- `event_msg`：
  - `task_started` / `task_complete` / `turn_aborted`：轮次边界与结束状态（`turn_aborted.reason` = interrupted → 放弃）。
  - `token_count`：`info.total_token_usage{input_tokens,cached_input_tokens,cache_write_input_tokens,output_tokens,reasoning_output_tokens,total_tokens}` 为会话累计；`info.last_token_usage` 为本请求增量（用于逐轮 usage）。`input_tokens` 含 `cached_input_tokens`，适配器换算成 `input = input_tokens - cached_input_tokens`、`cache_read = cached_input_tokens`，与 Claude 口径一致。
  - 较新变体：`item_completed.item.type` = `UserMessage` / `AgentMessage` / `Reasoning` / `CommandExecution` / `FileChange` / `ImageView` / `Extension`。其中 `UserMessage`/`AgentMessage` 与 `response_item` 消息重复，仅在缺少 `response_item` 时回退使用；`CommandExecution` 带 `status`/`exit_code`/`aggregated_output`/`duration{secs,nanos}`，`FileChange` 带 `status`，用于补充紧随其后的工具输出状态。
  - 旧版事件 `user_message` / `agent_message` / `exec_command_end` / `patch_apply_end` 也做了兼容回退。
- 限制：`reasoning` 块（常为加密内容）不解析；`developer` / `system` 注入不计入用户输入；`max_lines` 按行截断并写入 warning；坏行与缺字段分别计数写入 warnings。token 语义来自本机 rollout（`input_tokens` 含缓存），其他 Codex 版本若字段口径不同需再核对。

## Gemini CLI（best-effort，本机无官方 CLI 数据）

- 已知路径：`~/.gemini/tmp/<project-hash>/chats/session-*.json`（会话记录），同级或上级目录的 `.project_root` 文本文件记录真实项目路径；同时扫描 `~/.gemini/history/` 下的 json / jsonl。本机 `~/.gemini` 下只有 Antigravity 数据（`antigravity-cli/conversations/*.db`、`config/projects/*.json`），**未作为 Gemini CLI 会话解析**。
- 猜测的会话结构：顶层 `{sessionId, projectHash, startTime, lastUpdated, messages[]}`；`messages[]` 元素 `{id, timestamp, type: "user"|"gemini"|"info"|"error", content, model?, tokens?, toolCalls?}`。
  - `tokens` 猜测字段：`input` / `output` / `cached`（也兼容 `*_tokens` 命名）。
  - `toolCalls[]` 猜测字段：`id` / `name` / `args` / `status`（success / error / …）/ `result` / `error`。
- 兼容性：若整文件不是 JSON，则退回按 jsonl 逐行解析；也支持顶层为消息数组的 `logs.json` 风格 `{sessionId, type, message, timestamp}`。
- 限制：字段名与 `tokens` 口径未经官方 CLI 真实数据核对，解析为 best-effort：无法识别时产出带 warning 的空会话；坏行/缺字段计数，不 panic；`max_lines` 按消息条数（JSON）或行数（JSONL）截断。由于本机没有 `~/.gemini/tmp`，Gemini CLI 目前仅以合成样例验证。

## Cursor（best-effort，本机未安装）

- 候选路径：
  - `~/.cursor/chats/**/*.{json,jsonl}`（若 `chats` 不存在则扫描 `~/.cursor` 浅层）
  - macOS：`~/Library/Application Support/Cursor/User/workspaceStorage/*/state.vscdb` 与 `globalStorage/state.vscdb`
  - Linux：`~/.config/Cursor/User/workspaceStorage/*/state.vscdb` 与 `globalStorage/state.vscdb`
- `state.vscdb` 为 VS Code 风格 SQLite：`ItemTable(key, value)`，只读打开（`SQLITE_OPEN_READ_ONLY`）。适配器在所有含 JSON 的 value 中寻找「最像消息列表」的数组（键名提示 `messages` / `bubbles` / `conversation` / `history` / `chat` / `turns` 等，或元素同时有 role/type 与 text/content），取元素最多的一个；同一工作区目录下的 `workspace.json` 的 `folder` 字段用于推断项目名。
- 猜测的消息字段：`role`/`type`/`sender`（`user`/`human`/`1` → 用户，`assistant`/`ai`/`bot`/`2` → 助手）；正文 `text` / `content` / `message` / `value`；`usage` / `tokens` 里 `input`/`output`/`cacheRead` 等；`toolCalls` / `toolInfo` 的 `name`/`status`/`error`/`result`。
- 限制：Cursor 闭源，**没有真实会话数据核对**，格式随时可能变化；无法识别结构时只产出 warning 与空会话（CLI 会跳过空轮次会话）；`state.vscdb` 中若有多个聊天数组只取最大的一份，可能遗漏其它会话；JSON/JSONL 支持 `max_lines` 截断，坏行/缺字段计数，不 panic。

## ZCode（zcode cli db.sqlite）

- 路径：`~/.zcode/cli/db/db.sqlite`（SQLite，WAL；同目录 `-wal` / `-shm`）。
- 关键表：`session`、`message`、`part`、`turn_usage`、`tool_usage`（还有 workflow / 敏感设置表，适配器不读取）。
- `session`：`id, parent_id, directory, title, time_created, time_updated, last_outcome`。**`parent_id` 非空是 subagent 子会话，默认跳过**。
- `message.data`(JSON)：`role=user|assistant`；user 消息 `semantics.kind=user_prompt`（`origin=real_user`）才是真人输入，`todo_reminder / background_notification / system_reminder / fork_notice` 为运行时注入。assistant 带 `modelID`、`tokens{input,output,reasoning,cache{read,write}}`、`time{created,completed}`。
- `part.data`(JSON)：`type=text|reasoning|tool|step-start|step-finish|...`；`tool` 带 `tool`、`state{status,input,output,error,time{start,end}}`。工具失败以 part 为准（`tool_usage` 表不完整，且 `turn_usage.tool_error_count` 恒为 0）。
- `turn_usage`：按 `user_message_id` 对齐每轮 `status=completed|error|cancelled`、tokens、`duration_ms`；老会话可能没有对应行（适配器回退到 message tokens 与 Outcome::Unknown）。
- 实测（2026-12，一份 148 MB 库）：53 会话（28 个 subagent）/ 25 根会话；536 条 user_prompt、315 条 turn_usage；6558 次工具调用（180 次 error）。
