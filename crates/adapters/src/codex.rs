//! Codex CLI 适配器：`~/.codex/sessions/**/rollout-*.jsonl`。
//!
//! 行类型（本机已核对）：
//! - `session_meta`：payload 带 `cwd` / `id` / `timestamp` 等。
//! - `response_item`：`message`（role=user/assistant/developer，content[] 为 input_text/output_text）、
//!   `function_call` / `custom_tool_call` / `local_shell_call` 与对应的 `*_output`。
//! - `event_msg`：`task_started` / `task_complete` / `turn_aborted`（轮次边界与结束状态）、
//!   `token_count`（`info.last_token_usage` 为本请求增量，`info.total_token_usage` 为会话累计）、
//!   以及较新的 `item_completed`（与 response_item 内容重复，仅作回退和工具状态补充）。
//! - `turn_context`：`cwd` / `model`。

use prompt_lens_core::adapter::{file_mtime_ms, file_size, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct CodexAdapter;

fn root() -> Result<PathBuf, String> {
    text::home_dir()
        .map(|h| h.join(".codex").join("sessions"))
        .ok_or_else(|| "HOME / USERPROFILE 未设置".to_string())
}

fn archived_root() -> Result<PathBuf, String> {
    text::home_dir()
        .map(|h| h.join(".codex").join("archived_sessions"))
        .ok_or_else(|| "HOME / USERPROFILE 未设置".to_string())
}

/// 递归查找 `rollout-*.jsonl`（不跟随符号链接，限制深度避免异常目录）
pub fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, 0, &mut out);
    out.sort();
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            walk(&p, depth + 1, out);
        } else if ft.is_file() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                out.push(p);
            }
        }
    }
}

pub fn detect_at(root: &Path) -> DetectResult {
    let installed = root.is_dir();
    let count = if installed { list_files(root).len() } else { 0 };
    DetectResult {
        installed,
        roots: vec![root.display().to_string()],
        note: if installed { Some(format!("{count} 个 rollout 会话文件")) } else { Some("未找到 ~/.codex/sessions".to_string()) },
    }
}

pub fn list_at(root: &Path, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
    let mut out = Vec::new();
    for path in list_files(root) {
        let mtime = file_mtime_ms(&path);
        if let (Some(since), Some(m)) = (opts.since_ms, mtime) {
            if m < since {
                continue;
            }
        }
        let key = path.display().to_string();
        if let Some(f) = &opts.project_filter {
            if !key.to_lowercase().contains(&f.to_lowercase()) {
                continue;
            }
        }
        out.push(RawSession { path: key.clone(), key, mtime_ms: mtime, size_bytes: file_size(&path) });
    }
    Ok(out)
}

impl Adapter for CodexAdapter {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn detect(&self) -> Result<DetectResult, String> {
        let mut roots_found = Vec::new();
        let mut count = 0usize;
        for r in [root()?, archived_root()?] {
            if r.is_dir() {
                count += list_files(&r).len();
                roots_found.push(r.display().to_string());
            }
        }
        let installed = !roots_found.is_empty();
        Ok(DetectResult {
            installed,
            roots: if installed { roots_found } else { vec![root()?.display().to_string()] },
            note: if installed { Some(format!("{count} 个 rollout 会话文件")) } else { Some("未找到 ~/.codex/sessions".to_string()) },
        })
    }

    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
        // sessions/（活跃）与 archived_sessions/（归档）都在 Codex 的本地数据里，必须一起扫
        let mut out = list_at(&root()?, opts)?;
        let archived = archived_root()?;
        if archived.is_dir() {
            out.extend(list_at(&archived, opts)?);
        }
        out.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms).then(a.key.cmp(&b.key)));
        out.dedup_by(|a, b| a.key == b.key);
        Ok(out)
    }

    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String> {
        let f = std::fs::File::open(&raw.path).map_err(|e| format!("打开 {} 失败：{e}", raw.path))?;
        let id = Path::new(&raw.path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "rollout".to_string());
        let s = parse_reader(BufReader::new(f), &id, &raw.path, opts.max_lines);
        if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
            return Err("项目不匹配（已跳过）".to_string());
        }
        Ok(s)
    }
}

fn is_noise(s: &str) -> bool {
    let t = s.trim_start();
    t.starts_with("<environment_context>")
        || t.starts_with("<user_instructions>")
        || t.starts_with("<system-reminder>")
        || t.starts_with("<command-name>")
        || t.starts_with("<local-command")
        || t.starts_with("Caveat:")
        || t.starts_with("# AGENTS.md")
        || t.starts_with("<turn_aborted>")
}

/// Codex 的 VS Code 扩展会在用户消息前包一段 IDE 上下文：只保留 "## My request for Codex:" 之后的正文，
/// 否则 ~200 字的上下文前缀会把 prompt 撑长，直接影响 is_rework 的字数阈值与抽样去重。
fn strip_ide_context(s: &str) -> &str {
    const MARK: &str = "## My request for Codex:";
    if s.trim_start().starts_with("# Context from my IDE setup:") {
        if let Some(pos) = s.find(MARK) {
            let rest = &s[pos + MARK.len()..];
            if !rest.trim().is_empty() {
                return rest.trim_start();
            }
        }
    }
    s
}

/// 提取 message.content / item.content 中的文本（兼容字符串与块数组）
fn content_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    let arr = content.as_array()?;
    let texts: Vec<String> = arr
        .iter()
        .filter_map(|c| {
            if let Some(s) = c.as_str() {
                Some(s.to_string())
            } else if let Some(t) = c["text"].as_str() {
                // input_text / output_text / text
                Some(t.to_string())
            } else {
                None
            }
        })
        .collect();
    if texts.is_empty() {
        None
    } else {
        Some(texts.join("\n"))
    }
}

fn output_text(output: &Value) -> Option<String> {
    if let Some(s) = output.as_str() {
        return Some(s.to_string());
    }
    let arr = output.as_array()?;
    let texts: Vec<String> = arr
        .iter()
        .filter_map(|c| c.as_str().map(String::from).or_else(|| c["text"].as_str().map(String::from)))
        .collect();
    if texts.is_empty() {
        None
    } else {
        Some(texts.join("\n"))
    }
}

fn usage_from_codex(v: Option<&Value>) -> Usage {
    let v = match v {
        Some(v) if v.is_object() => v,
        _ => return Usage::default(),
    };
    let input_total = v["input_tokens"].as_u64().unwrap_or(0);
    let cached = v["cached_input_tokens"].as_u64().unwrap_or(0);
    Usage {
        // OpenAI 口径 input_tokens 含 cached_input_tokens，这里换算成与 Claude 一致的「非缓存输入」
        input: input_total.saturating_sub(cached),
        output: v["output_tokens"].as_u64().unwrap_or(0),
        cache_read: cached,
        cache_write: v["cache_write_input_tokens"].as_u64().unwrap_or(0),
    }
}

fn item_status(status: Option<&str>, exit_code: Option<i64>) -> ToolStatus {
    match status.unwrap_or("").to_lowercase().as_str() {
        "failed" | "error" | "errored" => ToolStatus::Error,
        "declined" | "cancelled" | "canceled" | "interrupted" | "aborted" => ToolStatus::Cancelled,
        "completed" | "success" | "succeeded" | "ok" => {
            if exit_code.map(|c| c != 0).unwrap_or(false) {
                ToolStatus::Error
            } else {
                ToolStatus::Success
            }
        }
        _ => match exit_code {
            Some(0) => ToolStatus::Success,
            Some(_) => ToolStatus::Error,
            None => ToolStatus::Unknown,
        },
    }
}

/// 从工具输出文本里识别显式退出码；无法识别时按成功处理（有显式 status 时以 status 为准）
fn status_from_output(output: &str) -> (ToolStatus, Option<String>) {
    for marker in ["Process exited with code ", "Exit code: ", "exit code: "] {
        if let Some(pos) = output.find(marker) {
            let rest = &output[pos + marker.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(code) = digits.parse::<i32>() {
                if code != 0 {
                    return (ToolStatus::Error, Some(text::truncate(output.trim(), 200)));
                }
                return (ToolStatus::Success, None);
            }
        }
    }
    (ToolStatus::Success, None)
}

enum FallbackKind {
    User(String),
    Assistant(String),
    Tool { name: String, status: ToolStatus, detail: Option<String>, duration_ms: Option<u64>, call_id: Option<String> },
}

struct FallbackEvent {
    ts: Option<i64>,
    kind: FallbackKind,
}

struct Parser {
    session: Session,
    call_index: HashMap<String, (usize, usize, i64)>,
    fallback: Vec<FallbackEvent>,
    /// 最近一个 item_completed 工具项的状态，供紧随其后的 *_output 消费
    recent: Option<(ToolStatus, Option<String>)>,
    saw_response_msg: bool,
    saw_response_tools: bool,
    bad: usize,
    skipped: usize,
    truncated: bool,
}

impl Parser {
    fn new(id: &str, path: &str) -> Self {
        Parser {
            session: Session::new("codex", id, path),
            call_index: HashMap::new(),
            fallback: Vec::new(),
            recent: None,
            saw_response_msg: false,
            saw_response_tools: false,
            bad: 0,
            skipped: 0,
            truncated: false,
        }
    }

    fn touch_time(&mut self, ts: Option<i64>) {
        if let Some(t) = ts {
            if self.session.started_at.is_none() {
                self.session.started_at = Some(t);
            }
            self.session.ended_at = Some(match self.session.ended_at {
                Some(e) => e.max(t),
                None => t,
            });
        }
    }

    fn project_from_cwd(&mut self, cwd: &str) {
        if self.session.project.is_none() && !cwd.trim().is_empty() {
            self.session.project = Some(text::basename(cwd));
        }
    }

    fn current_turn_index(&mut self) -> usize {
        if self.session.turns.is_empty() {
            self.session.turns.push(Turn::new(0));
        }
        self.session.turns.len() - 1
    }

    fn add_user(&mut self, text: &str, ts: Option<i64>) {
        let text = strip_ide_context(text);
        let joined = text.trim();
        if joined.is_empty() || is_noise(joined) {
            return;
        }
        let mut turn = Turn::new(self.session.turns.len());
        turn.user_prompt = joined.to_string();
        turn.started_at = ts;
        self.session.turns.push(turn);
    }

    fn add_assistant(&mut self, text: &str, ts: Option<i64>) {
        if text.trim().is_empty() {
            return;
        }
        let ti = self.current_turn_index();
        self.session.turns[ti].append_assistant(text);
        if let Some(t) = ts {
            let turn = &mut self.session.turns[ti];
            turn.ended_at = Some(match turn.ended_at {
                Some(e) => e.max(t),
                None => t,
            });
        }
    }

    fn add_tool_call(&mut self, call_id: Option<&str>, name: &str, ts: Option<i64>, status: ToolStatus) -> Option<(usize, usize)> {
        let ti = self.current_turn_index();
        let ci = self.session.turns[ti].tool_calls.len();
        let mut call = ToolCall::new(if name.trim().is_empty() { "?".to_string() } else { name.to_string() });
        call.status = status;
        self.session.turns[ti].tool_calls.push(call);
        if let Some(id) = call_id.filter(|s| !s.is_empty()) {
            self.call_index.insert(id.to_string(), (ti, ci, ts.unwrap_or(0)));
        }
        Some((ti, ci))
    }

    fn resolve_tool(&mut self, call_id: &str, status: ToolStatus, detail: Option<String>, ts: Option<i64>) {
        let Some((ti, ci, ct)) = self.call_index.get(call_id).copied() else { return };
        if let Some(turn) = self.session.turns.get_mut(ti) {
            if let Some(call) = turn.tool_calls.get_mut(ci) {
                call.status = status;
                if status == ToolStatus::Error {
                    call.error_detail = detail;
                }
                if let Some(rt) = ts {
                    if rt >= ct {
                        call.duration_ms = Some((rt - ct) as u64);
                    }
                }
            }
        }
    }

    fn add_turn_usage(&mut self, u: &Usage) {
        if u.total() == 0 {
            return;
        }
        let ti = self.current_turn_index();
        self.session.turns[ti].usage.add(u);
    }

    fn set_last_outcome(&mut self, outcome: Outcome) {
        if let Some(t) = self.session.turns.last_mut() {
            t.outcome = outcome;
        }
    }

    fn handle_line(&mut self, line: &str) {
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                self.bad += 1;
                return;
            }
        };
        if !v.is_object() {
            self.bad += 1;
            return;
        }
        let Some(kind) = v["type"].as_str() else {
            self.skipped += 1;
            return;
        };
        let ts = v["timestamp"].as_str().and_then(text::iso_to_ms).or_else(|| v["time"].as_i64());
        self.touch_time(ts);
        let p = &v["payload"];
        match kind {
            "session_meta" => {
                if p.is_object() {
                    if let Some(cwd) = p["cwd"].as_str() {
                        self.project_from_cwd(cwd);
                    }
                    if ts.is_none() {
                        if let Some(t) = p["timestamp"].as_str().and_then(text::iso_to_ms) {
                            self.touch_time(Some(t));
                        }
                    }
                }
            }
            "turn_context" => {
                if p.is_object() {
                    if let Some(cwd) = p["cwd"].as_str() {
                        self.project_from_cwd(cwd);
                    }
                    if self.session.model.is_none() {
                        if let Some(m) = p["model"].as_str().or_else(|| p["model"]["name"].as_str()) {
                            if !m.trim().is_empty() {
                                self.session.model = Some(m.to_string());
                            }
                        }
                    }
                }
            }
            "response_item" => {
                if !p.is_object() {
                    self.skipped += 1;
                    return;
                }
                self.handle_response_item(p, ts);
            }
            "event_msg" => {
                if !p.is_object() {
                    self.skipped += 1;
                    return;
                }
                self.handle_event_msg(p, ts);
            }
            // token_usage_record / world_state / thread_settings 等忽略
            _ => {}
        }
    }

    fn handle_response_item(&mut self, p: &Value, ts: Option<i64>) {
        let Some(pt) = p["type"].as_str() else {
            self.skipped += 1;
            return;
        };
        match pt {
            "message" => {
                let Some(role) = p["role"].as_str() else {
                    self.skipped += 1;
                    return;
                };
                match role {
                    "user" => {
                        self.saw_response_msg = true;
                        match content_text(&p["content"]) {
                            Some(t) => self.add_user(&t, ts),
                            None => self.skipped += 1,
                        }
                    }
                    "assistant" => {
                        self.saw_response_msg = true;
                        match content_text(&p["content"]) {
                            Some(t) => self.add_assistant(&t, ts),
                            None => self.skipped += 1,
                        }
                    }
                    // developer / system 为注入上下文，不计入用户输入
                    _ => {}
                }
            }
            "function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call" => {
                self.saw_response_tools = true;
                let name = p["name"].as_str().unwrap_or(match pt {
                    "local_shell_call" => "local_shell",
                    "web_search_call" => "web_search",
                    "custom_tool_call" => "custom_tool",
                    _ => "tool",
                });
                let call_id = p["call_id"].as_str().or_else(|| p["id"].as_str());
                let initial = item_status(p["status"].as_str(), None);
                let initial = if initial == ToolStatus::Success { ToolStatus::Unknown } else { initial };
                self.add_tool_call(call_id, name, ts, initial);
            }
            "function_call_output" | "custom_tool_call_output" | "local_shell_call_output" | "web_search_call_output" => {
                let Some(call_id) = p["call_id"].as_str() else {
                    self.skipped += 1;
                    return;
                };
                let out_text = output_text(&p["output"]).unwrap_or_default();
                let (status, detail) = match self.recent.take() {
                    Some((st, d)) if st != ToolStatus::Unknown => {
                        let detail = if st == ToolStatus::Error {
                            d.or_else(|| if out_text.trim().is_empty() { None } else { Some(text::truncate(out_text.trim(), 200)) })
                        } else {
                            None
                        };
                        (st, detail)
                    }
                    _ => status_from_output(&out_text),
                };
                self.resolve_tool(call_id, status, detail, ts);
            }
            // reasoning / additional_tools / configuration_update 等忽略
            _ => {}
        }
    }

    fn handle_event_msg(&mut self, p: &Value, ts: Option<i64>) {
        let Some(pt) = p["type"].as_str() else {
            self.skipped += 1;
            return;
        };
        match pt {
            "task_started" => {}
            "task_complete" => {
                self.set_last_outcome(Outcome::Done);
            }
            "turn_aborted" => {
                let reason = p["reason"].as_str().unwrap_or("").to_lowercase();
                let outcome = if reason.contains("error") || reason.contains("fail") {
                    Outcome::Error
                } else {
                    Outcome::Abandoned
                };
                self.set_last_outcome(outcome);
            }
            "token_count" => {
                let Some(info) = p.get("info").filter(|i| i.is_object()) else {
                    // 仅有 rate_limits 的 token_count 行：不是坏数据
                    return;
                };
                let last = usage_from_codex(info.get("last_token_usage"));
                let total = usage_from_codex(info.get("total_token_usage"));
                if last.total() > 0 {
                    self.add_turn_usage(&last);
                } else if total.total() > self.session.usage.total() {
                    let delta = Usage {
                        input: total.input.saturating_sub(self.session.usage.input),
                        output: total.output.saturating_sub(self.session.usage.output),
                        cache_read: total.cache_read.saturating_sub(self.session.usage.cache_read),
                        cache_write: total.cache_write.saturating_sub(self.session.usage.cache_write),
                    };
                    self.add_turn_usage(&delta);
                }
                if total.total() > 0 {
                    self.session.usage = total;
                } else if last.total() > 0 && self.session.usage.total() == 0 {
                    // 没有累计值时，会话级用量由 finalize 汇总轮次
                }
            }
            "item_completed" => {
                let item = &p["item"];
                if !item.is_object() {
                    self.skipped += 1;
                    return;
                }
                let itype = item["type"].as_str().unwrap_or("");
                match itype {
                    "UserMessage" => {
                        if let Some(t) = content_text(&item["content"]) {
                            self.fallback.push(FallbackEvent { ts, kind: FallbackKind::User(t) });
                        }
                    }
                    "AgentMessage" => {
                        if let Some(t) = content_text(&item["content"]) {
                            self.fallback.push(FallbackEvent { ts, kind: FallbackKind::Assistant(t) });
                        }
                    }
                    "CommandExecution" => {
                        let status = item_status(item["status"].as_str(), item["exit_code"].as_i64());
                        let raw_detail = item["aggregated_output"].as_str().filter(|s| !s.trim().is_empty()).or_else(|| item["stderr"].as_str().filter(|s| !s.trim().is_empty()));
                        let detail = raw_detail.map(|s| text::truncate(s.trim(), 200));
                        let dur_ms = item["duration"].as_object().and_then(|d| {
                            let secs = d.get("secs").and_then(|v| v.as_u64()).unwrap_or(0);
                            let nanos = d.get("nanos").and_then(|v| v.as_u64()).unwrap_or(0);
                            let ms = secs.saturating_mul(1000).saturating_add(nanos / 1_000_000);
                            if ms > 0 { Some(ms) } else { None }
                        });
                        self.recent = Some((status, detail.clone()));
                        self.fallback.push(FallbackEvent {
                            ts,
                            kind: FallbackKind::Tool { name: "shell".to_string(), status, detail, duration_ms: dur_ms, call_id: None },
                        });
                    }
                    "FileChange" => {
                        let status = item_status(item["status"].as_str(), None);
                        let raw_detail = item["stderr"].as_str().filter(|s| !s.trim().is_empty());
                        let detail = raw_detail.map(|s| text::truncate(s.trim(), 200));
                        self.recent = Some((status, detail.clone()));
                        self.fallback.push(FallbackEvent {
                            ts,
                            kind: FallbackKind::Tool { name: "apply_patch".to_string(), status, detail, duration_ms: None, call_id: None },
                        });
                    }
                    "Extension" => {
                        let name = item["kind"].as_str().unwrap_or("extension").to_string();
                        self.fallback.push(FallbackEvent {
                            ts,
                            kind: FallbackKind::Tool { name, status: ToolStatus::Success, detail: None, duration_ms: None, call_id: None },
                        });
                    }
                    // Reasoning / ImageView 等不计入对话轮次
                    _ => {}
                }
            }
            // 旧版 Codex 事件：消息与工具结果
            "user_message" => {
                if let Some(t) = p["message"].as_str().or_else(|| p["text"].as_str()) {
                    self.fallback.push(FallbackEvent { ts, kind: FallbackKind::User(t.to_string()) });
                } else {
                    self.skipped += 1;
                }
            }
            "agent_message" => {
                if let Some(t) = p["message"].as_str().or_else(|| p["text"].as_str()) {
                    self.fallback.push(FallbackEvent { ts, kind: FallbackKind::Assistant(t.to_string()) });
                } else {
                    self.skipped += 1;
                }
            }
            "exec_command_end" | "patch_apply_end" | "mcp_tool_call_end" => {
                let call_id = p["call_id"].as_str().or_else(|| p["callId"].as_str());
                let exit = p["exit_code"].as_i64();
                let status = item_status(p["status"].as_str(), exit);
                let out = p["aggregated_output"].as_str().or_else(|| p["output"].as_str()).or_else(|| p["stderr"].as_str());
                let detail = if status == ToolStatus::Error { out.map(|s| text::truncate(s.trim(), 200)) } else { None };
                let name = match pt {
                    "patch_apply_end" => "apply_patch",
                    "mcp_tool_call_end" => p["tool_name"].as_str().unwrap_or("mcp_tool"),
                    _ => "shell",
                };
                if let Some(cid) = call_id {
                    if self.call_index.contains_key(cid) {
                        self.resolve_tool(cid, status, detail, ts);
                    } else {
                        self.add_tool_call(Some(cid), name, ts, status);
                        if status == ToolStatus::Error {
                            if let Some((ti, ci, _)) = self.call_index.get(cid).copied() {
                                if let Some(turn) = self.session.turns.get_mut(ti) {
                                    if let Some(call) = turn.tool_calls.get_mut(ci) {
                                        call.error_detail = detail;
                                    }
                                }
                            }
                        }
                    }
                } else {
                    self.add_tool_call(None, name, ts, status);
                }
            }
            // thread_settings_applied 等忽略
            _ => {}
        }
    }

    fn replay_fallback_if_needed(&mut self) {
        if self.saw_response_msg || self.fallback.is_empty() {
            return;
        }
        let events = std::mem::take(&mut self.fallback);
        let mut replayed = false;
        for ev in events {
            match ev.kind {
                FallbackKind::User(t) => {
                    self.add_user(&t, ev.ts);
                    replayed = true;
                }
                FallbackKind::Assistant(t) => {
                    self.add_assistant(&t, ev.ts);
                    replayed = true;
                }
                FallbackKind::Tool { name, status, detail, duration_ms, call_id } => {
                    if self.saw_response_tools {
                        continue;
                    }
                    let idx = self.add_tool_call(call_id.as_deref(), &name, ev.ts, status);
                    if let Some((ti, ci)) = idx {
                        if status == ToolStatus::Error {
                            if let Some(call) = self.session.turns[ti].tool_calls.get_mut(ci) {
                                call.error_detail = detail;
                            }
                        }
                        if let Some(d) = duration_ms {
                            if let Some(call) = self.session.turns[ti].tool_calls.get_mut(ci) {
                                call.duration_ms = Some(d);
                            }
                        }
                    }
                    replayed = true;
                }
            }
        }
        if replayed {
            self.session.push_warn("response_item 缺失，已从 event_msg 事件回退解析".to_string());
        }
    }

    fn finish(mut self) -> Session {
        self.replay_fallback_if_needed();
        if self.bad > 0 {
            self.session.push_warn(format!("{} 行无法解析", self.bad));
        }
        if self.skipped > 0 {
            self.session.push_warn(format!("{} 行缺少字段已跳过", self.skipped));
        }
        if self.truncated {
            self.session.push_warn("超过 max_lines 行，已截断".to_string());
        }
        for turn in self.session.turns.iter_mut() {
            if turn.outcome == Outcome::Unknown
                && (!turn.assistant_text.is_empty() || !turn.tool_calls.is_empty())
                && turn.tool_calls.iter().all(|c| c.status != ToolStatus::Unknown)
            {
                turn.outcome = Outcome::Done;
            }
        }
        self.session.finalize();
        self.session
    }
}

/// 流式解析 Codex rollout jsonl
pub fn parse_reader(reader: impl BufRead, id: &str, path: &str, max_lines: usize) -> Session {
    let mut parser = Parser::new(id, path);
    let mut lines = 0usize;
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                parser.session.push_warn(format!("读取中断：{e}"));
                break;
            }
        };
        lines += 1;
        if lines > max_lines {
            parser.truncated = true;
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        parser.handle_line(&line);
    }
    parser.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn sample_lines() -> Vec<String> {
        vec![
            r#"{"timestamp":"2026-01-01T00:00:00.000Z","type":"session_meta","payload":{"id":"sess-demo","timestamp":"2026-01-01T00:00:00.000Z","cwd":"/Users/demo/demo-project"}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:01.000Z","type":"event_msg","payload":{"type":"task_started","turn_id":"t1"}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:01.200Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>/Users/demo/demo-project</cwd>\n</environment_context>"}]}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:02.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"fix greeting in src/lib.rs"}]}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:03.000Z","type":"turn_context","payload":{"turn_id":"t1","cwd":"/Users/demo/demo-project","model":"demo-model"}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:04.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"looking"}]}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:05.000Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"call_1","name":"exec","input":"ls","status":"completed"}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:05.500Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"CommandExecution","id":"exec-1","status":"failed","exit_code":2,"aggregated_output":"boom"}}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:05.600Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call_1","output":[{"type":"input_text","text":"boom"}]}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:06.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1200,"cached_input_tokens":200,"cache_write_input_tokens":0,"output_tokens":100,"reasoning_output_tokens":10,"total_tokens":1300},"last_token_usage":{"input_tokens":1200,"cached_input_tokens":200,"cache_write_input_tokens":0,"output_tokens":100,"reasoning_output_tokens":10,"total_tokens":1300}}}}"#.to_string(),
            r#"{"timestamp":"2026-01-01T00:00:07.000Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"t1"}}"#.to_string(),
        ]
    }

    #[test]
    fn parses_rollout_lines() {
        let input = sample_lines().join("\n");
        let s = parse_reader(input.as_bytes(), "rollout-demo.jsonl", "/tmp/rollout-demo.jsonl", 1000);
        assert_eq!(s.source, "codex");
        assert_eq!(s.id, "rollout-demo.jsonl");
        assert_eq!(s.project.as_deref(), Some("demo-project"));
        assert_eq!(s.model.as_deref(), Some("demo-model"));
        assert_eq!(s.turns.len(), 1);
        let t = &s.turns[0];
        assert_eq!(t.user_prompt, "fix greeting in src/lib.rs");
        assert_eq!(t.assistant_text, "looking");
        assert_eq!(t.tool_calls.len(), 1);
        assert_eq!(t.tool_calls[0].name, "exec");
        assert_eq!(t.tool_calls[0].status, ToolStatus::Error);
        assert_eq!(t.tool_calls[0].error_detail.as_deref(), Some("boom"));
        assert_eq!(t.tool_calls[0].duration_ms, Some(600));
        assert_eq!(t.usage.input, 1000);
        assert_eq!(t.usage.cache_read, 200);
        assert_eq!(t.usage.output, 100);
        assert_eq!(t.outcome, Outcome::Done);
        assert_eq!(s.usage.input, 1000);
        assert!(s.warnings.is_empty(), "warnings: {:?}", s.warnings);
    }

    #[test]
    fn tolerates_bad_and_missing_lines() {
        let mut lines = sample_lines();
        lines.insert(2, "not json at all".to_string());
        lines.insert(3, "{}".to_string());
        lines.insert(4, r#"{"type":"response_item"}"#.to_string());
        lines.insert(5, r#"{"timestamp":"2026-01-01T00:00:01.500Z","type":"response_item","payload":{"type":"message","role":"user"}}"#.to_string());
        let input = lines.join("\n");
        let s = parse_reader(input.as_bytes(), "rollout-bad.jsonl", "/tmp/rollout-bad.jsonl", 1000);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "fix greeting in src/lib.rs");
        assert!(s.warnings.iter().any(|w| w.contains("行无法解析")), "{:?}", s.warnings);
        assert!(s.warnings.iter().any(|w| w.contains("缺少字段")), "{:?}", s.warnings);
    }

    #[test]
    fn truncates_at_max_lines() {
        let input = sample_lines().join("\n");
        let s = parse_reader(input.as_bytes(), "rollout-cut.jsonl", "/tmp/rollout-cut.jsonl", 3);
        assert!(s.warnings.iter().any(|w| w.contains("截断")), "{:?}", s.warnings);
        assert!(s.turns.is_empty());
        assert_eq!(s.project.as_deref(), Some("demo-project"));
    }

    #[test]
    fn event_msg_only_fallback() {
        let input = concat!(
            r#"{"timestamp":"2026-01-01T00:00:00.000Z","type":"session_meta","payload":{"cwd":"/Users/demo/demo-project"}}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:01.000Z","type":"event_msg","payload":{"type":"task_started"}}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:02.000Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"run the tests"}]}}}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:03.000Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"CommandExecution","id":"exec-1","status":"completed","exit_code":0,"duration":{"secs":1,"nanos":500000000}}}}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:04.000Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","content":[{"type":"text","text":"done"}]}}}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:05.000Z","type":"event_msg","payload":{"type":"task_complete"}}"#, "\n",
        );
        let s = parse_reader(input.as_bytes(), "rollout-ev.jsonl", "/tmp/rollout-ev.jsonl", 1000);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "run the tests");
        assert_eq!(s.turns[0].assistant_text, "done");
        assert_eq!(s.turns[0].tool_calls.len(), 1);
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Success);
        assert_eq!(s.turns[0].tool_calls[0].duration_ms, Some(1500));
        assert_eq!(s.turns[0].outcome, Outcome::Done);
        assert!(s.warnings.iter().any(|w| w.contains("回退")), "{:?}", s.warnings);
    }

    #[test]
    fn turn_aborted_maps_outcome() {
        let input = concat!(
            r#"{"timestamp":"2026-01-01T00:00:02.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"do something"}]}}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:03.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"working"}]}}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:04.000Z","type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}"#, "\n",
        );
        let s = parse_reader(input.as_bytes(), "rollout-abort.jsonl", "/tmp/rollout-abort.jsonl", 1000);
        assert_eq!(s.turns[0].outcome, Outcome::Abandoned);
    }

    #[test]
    fn detect_and_list_use_temp_root() {
        let td = TempDir::new("codex");
        let root = td.join("sessions");
        let content = sample_lines().join("\n");
        td.write("sessions/2026/01/01/rollout-2026-01-01T00-00-00-demo.jsonl", &content);
        td.write("sessions/2026/01/02/other.jsonl", "{}");
        td.write("sessions/2026/01/02/rollout-2026-01-02T00-00-00-second.jsonl", &content);

        let det = detect_at(&root);
        assert!(det.installed);
        assert_eq!(det.roots.len(), 1);
        assert!(det.note.unwrap_or_default().contains("2"));

        let opts = ScanOptions { max_lines: 1000, ..Default::default() };
        let raws = list_at(&root, &opts).unwrap();
        assert_eq!(raws.len(), 2);
        assert!(raws[0].path.ends_with("rollout-2026-01-01T00-00-00-demo.jsonl"));

        let filtered = list_at(&root, &ScanOptions { project_filter: Some("second".to_string()), ..Default::default() }).unwrap();
        assert_eq!(filtered.len(), 1);
        let future = list_at(&root, &ScanOptions { since_ms: Some(i64::MAX), ..Default::default() }).unwrap();
        assert!(future.is_empty());

        // Adapter::parse 走 raw.path，不依赖 HOME
        let adapter = CodexAdapter;
        let s = adapter.parse(&raws[0], &opts).unwrap();
        assert_eq!(s.id, "rollout-2026-01-01T00-00-00-demo.jsonl");
        assert_eq!(s.turns.len(), 1);

        let missing = detect_at(&td.join("does-not-exist"));
        assert!(!missing.installed);
    }

    #[test]
    fn parses_example_snapshot() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/codex/rollout-2026-01-01T00-00-00-demo.jsonl");
        let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let s = parse_reader(content.as_bytes(), "rollout-2026-01-01T00-00-00-demo.jsonl", &path.display().to_string(), 1000);
        assert_eq!(s.source, "codex");
        assert_eq!(s.id, "rollout-2026-01-01T00-00-00-demo.jsonl");
        assert_eq!(s.project.as_deref(), Some("demo-project"));
        assert_eq!(s.model.as_deref(), Some("demo-model"));
        assert_eq!(s.turns.len(), 2);

        let t0 = &s.turns[0];
        assert!(t0.user_prompt.contains("DEMO: fix the greeting typo"));
        assert_eq!(t0.assistant_text, "DEMO: I will inspect src/lib.rs.\nDEMO: typo fixed in src/lib.rs.");
        assert_eq!(t0.tool_calls.len(), 1);
        assert_eq!(t0.tool_calls[0].name, "exec");
        assert_eq!(t0.tool_calls[0].status, ToolStatus::Success);
        assert_eq!(t0.tool_calls[0].duration_ms, Some(600));
        assert_eq!(t0.usage.input, 1000);
        assert_eq!(t0.usage.cache_read, 200);
        assert_eq!(t0.usage.output, 100);
        assert_eq!(t0.outcome, Outcome::Done);

        let t1 = &s.turns[1];
        assert!(t1.user_prompt.contains("DEMO: run the tests"));
        assert_eq!(t1.tool_calls.len(), 1);
        assert_eq!(t1.tool_calls[0].status, ToolStatus::Error);
        assert!(t1.tool_calls[0].error_detail.as_deref().unwrap_or("").contains("DEMO: test failed"));
        assert_eq!(t1.usage.input, 700);
        assert_eq!(t1.usage.cache_read, 100);
        assert_eq!(t1.usage.output, 50);
        assert_eq!(t1.outcome, Outcome::Done);

        assert_eq!(s.usage.input, 1700);
        assert_eq!(s.usage.cache_read, 300);
        assert_eq!(s.usage.output, 150);
        assert!(s.warnings.is_empty(), "warnings: {:?}", s.warnings);
    }

    #[test]
    fn strips_ide_context_wrapper_and_turn_aborted_noise() {
        assert_eq!(
            strip_ide_context("# Context from my IDE setup:\n\n## Active file: a\n## My request for Codex: 运行一次 lint"),
            "运行一次 lint"
        );
        assert_eq!(strip_ide_context("普通请求"), "普通请求");
        assert!(is_noise("<turn_aborted> The user interrupted the previous turn on purpose."));
    }

}
