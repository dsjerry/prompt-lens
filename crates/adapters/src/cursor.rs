//! Cursor 适配器（best-effort 静态解析）。
//!
//! Cursor 是闭源 IDE，本机未安装，会话存储格式未经真实数据完全核对。按已知的常见位置做最佳努力：
//! - `~/.cursor/chats/**`（JSON / JSONL 候选）
//! - macOS：`~/Library/Application Support/Cursor/User/{workspaceStorage/*/state.vscdb,globalStorage/state.vscdb}`
//! - Linux：`~/.config/Cursor/User/{workspaceStorage/*/state.vscdb,globalStorage/state.vscdb}`
//!
//! `state.vscdb` 是 VS Code 风格的 SQLite（`ItemTable(key, value)`），只能只读打开并猜测其中的
//! JSON 聊天数据；无法识别的结构只记录 warning，不 panic，也不臆造字段。

use crate::util::{find_best_message_array, is_injected, text_of, tool_status_str, ts_ms};
use prompt_lens_core::adapter::{file_mtime_ms, file_size, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct CursorAdapter;

fn home_dir() -> Result<PathBuf, String> {
    std::env::var("HOME").map(PathBuf::from).map_err(|_| "HOME 未设置".to_string())
}

/// 所有候选根目录（无论是否存在）
pub fn roots_from_home(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".cursor"),
        home.join("Library").join("Application Support").join("Cursor").join("User"),
        home.join(".config").join("Cursor").join("User"),
    ]
}

fn walk_json(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" || name == ".git" {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            walk_json(&p, depth + 1, out);
        } else if ft.is_file() {
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
            if ext == "json" || ext == "jsonl" {
                out.push(p);
            }
        }
    }
}

/// 列出候选会话文件（JSON/JSONL 与 state.vscdb）
pub fn list_candidates(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in roots_from_home(home) {
        if !root.is_dir() {
            continue;
        }
        let is_user_dir = root.join("workspaceStorage").is_dir() || root.join("globalStorage").is_dir();
        if is_user_dir {
            let ws = root.join("workspaceStorage");
            if let Ok(entries) = std::fs::read_dir(&ws) {
                for e in entries.flatten() {
                    let db = e.path().join("state.vscdb");
                    if db.is_file() {
                        out.push(db);
                    }
                }
            }
            let global = root.join("globalStorage").join("state.vscdb");
            if global.is_file() {
                out.push(global);
            }
            continue;
        }
        // ~/.cursor：优先 chats 子目录，其次根目录浅层
        let chats = root.join("chats");
        if chats.is_dir() {
            walk_json(&chats, 0, &mut out);
        } else {
            walk_json(&root, 0, &mut out);
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn detect_from_home(home: &Path) -> DetectResult {
    let existing: Vec<PathBuf> = roots_from_home(home).into_iter().filter(|p| p.is_dir()).collect();
    let installed = !existing.is_empty();
    let files = if installed { list_candidates(home) } else { Vec::new() };
    let roots = if existing.is_empty() {
        roots_from_home(home).into_iter().take(1).map(|p| p.display().to_string()).collect()
    } else {
        existing.iter().map(|p| p.display().to_string()).collect()
    };
    let note = if !files.is_empty() {
        format!("{} 个候选文件/存储（best-effort，格式未完全确认）", files.len())
    } else if installed {
        "找到 Cursor 目录，但未发现可读的会话文件/state.vscdb（best-effort）".to_string()
    } else {
        "未找到 Cursor 数据目录".to_string()
    };
    DetectResult { installed, roots, note: Some(note) }
}

pub fn list_from_home(home: &Path, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
    let mut out = Vec::new();
    for path in list_candidates(home) {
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

impl Adapter for CursorAdapter {
    fn id(&self) -> &'static str {
        "cursor"
    }

    fn detect(&self) -> Result<DetectResult, String> {
        let home = home_dir()?;
        Ok(detect_from_home(&home))
    }

    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
        let home = home_dir()?;
        list_from_home(&home, opts)
    }

    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String> {
        let path = Path::new(&raw.path);
        let s = if is_sqlite_candidate(path) {
            parse_sqlite(path, opts.max_lines)?
        } else {
            parse_json_file(path, opts.max_lines)?
        };
        if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
            return Err("项目不匹配（已跳过）".to_string());
        }
        Ok(s)
    }
}

fn is_sqlite_candidate(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    name == "state.vscdb" || name.ends_with(".vscdb") || name.ends_with(".db")
}

fn base_session(path: &Path) -> Session {
    let mut id = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "cursor".to_string());
    let mut project = None;
    if path.file_name().map(|n| n == "state.vscdb").unwrap_or(false) {
        if let Some(parent) = path.parent() {
            if let Some(dir_name) = parent.file_name().map(|s| s.to_string_lossy().to_string()) {
                id = format!("cursor-{dir_name}");
            }
            // workspaceStorage/<hash>/workspace.json 里有 "folder": "file:///..."
            if let Ok(txt) = std::fs::read_to_string(parent.join("workspace.json")) {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if let Some(f) = v["folder"].as_str() {
                        let cleaned = f.strip_prefix("file://").unwrap_or(f).replace("%20", " ");
                        if !cleaned.trim().is_empty() {
                            project = Some(text::basename(&cleaned));
                        }
                    }
                }
            }
        }
    }
    let mut s = Session::new("cursor", id, path.display().to_string());
    s.project = project;
    s
}

fn role_of(v: &Value) -> Option<String> {
    if let Some(s) = v["role"].as_str().or_else(|| v["type"].as_str()).or_else(|| v["sender"].as_str()).or_else(|| v["author"].as_str()) {
        let l = s.trim().to_lowercase();
        return Some(match l.as_str() {
            "user" | "human" | "1" => "user".to_string(),
            "assistant" | "ai" | "bot" | "model" | "gemini" | "cursor" | "2" => "assistant".to_string(),
            "tool" | "function" | "tool_result" => "tool".to_string(),
            "error" => "error".to_string(),
            _ => l,
        });
    }
    // Cursor 旧 chatdata 用数字 type：1 用户，2 助手
    if let Some(n) = v["type"].as_i64() {
        return Some(match n {
            1 => "user".to_string(),
            2 => "assistant".to_string(),
            3 => "error".to_string(),
            _ => format!("type-{n}"),
        });
    }
    None
}

fn usage_of(v: &Value) -> Usage {
    let u = match v.get("usage").or_else(|| v.get("tokens")).or_else(|| v.get("usageMetadata")) {
        Some(u) if u.is_object() => u,
        _ => return Usage::default(),
    };
    let cache = u["cacheRead"]
        .as_u64()
        .or_else(|| u["cache_read"].as_u64())
        .or_else(|| u["cached"].as_u64())
        .or_else(|| u["cached_input_tokens"].as_u64())
        .or_else(|| u["cache_read_input_tokens"].as_u64())
        .unwrap_or(0);
    Usage {
        input: u["input"].as_u64().or_else(|| u["input_tokens"].as_u64()).or_else(|| u["prompt_tokens"].as_u64()).unwrap_or(0),
        output: u["output"].as_u64().or_else(|| u["output_tokens"].as_u64()).or_else(|| u["completion_tokens"].as_u64()).unwrap_or(0),
        cache_read: cache,
        cache_write: u["cacheWrite"].as_u64().or_else(|| u["cache_write"].as_u64()).unwrap_or(0),
    }
}

struct EntryParser {
    session: Session,
    call_index: HashMap<String, (usize, usize, i64)>,
    skipped: usize,
    truncated: bool,
}

impl EntryParser {
    fn new(session: Session) -> Self {
        EntryParser { session, call_index: HashMap::new(), skipped: 0, truncated: false }
    }

    fn touch(&mut self, ts: Option<i64>) {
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

    fn current_turn(&mut self) -> usize {
        if self.session.turns.is_empty() {
            self.session.turns.push(Turn::new(0));
        }
        self.session.turns.len() - 1
    }

    fn handle_entry(&mut self, v: &Value) {
        if !v.is_object() {
            self.skipped += 1;
            return;
        }
        let ts = ts_ms(&v["timestamp"])
            .or_else(|| ts_ms(&v["createdAt"]))
            .or_else(|| ts_ms(&v["created_at"]))
            .or_else(|| ts_ms(&v["time"]));
        self.touch(ts);
        let Some(role) = role_of(v) else {
            self.skipped += 1;
            return;
        };
        let body = v
            .get("text")
            .or_else(|| v.get("content"))
            .or_else(|| v.get("message"))
            .or_else(|| v.get("value"))
            .or_else(|| v.get("richText"))
            .and_then(text_of);
        match role.as_str() {
            "user" => {
                let Some(t) = body else {
                    self.skipped += 1;
                    return;
                };
                let trimmed = t.trim();
                if trimmed.is_empty() || is_injected(trimmed) {
                    return;
                }
                let mut turn = Turn::new(self.session.turns.len());
                turn.user_prompt = trimmed.to_string();
                turn.started_at = ts;
                self.session.turns.push(turn);
            }
            "assistant" => {
                let ti = self.current_turn();
                if let Some(m) = v["model"].as_str() {
                    if !m.trim().is_empty() && self.session.model.is_none() {
                        self.session.model = Some(m.to_string());
                    }
                }
                if let Some(b) = body {
                    self.session.turns[ti].append_assistant(&b);
                }
                if let Some(t) = ts {
                    let turn = &mut self.session.turns[ti];
                    turn.ended_at = Some(match turn.ended_at {
                        Some(e) => e.max(t),
                        None => t,
                    });
                }
                let u = usage_of(v);
                self.session.turns[ti].usage.add(&u);
                let calls = v.get("toolCalls").or_else(|| v.get("tool_calls")).or_else(|| v.get("toolInfo"));
                if let Some(calls) = calls {
                    if let Some(arr) = calls.as_array() {
                        for tc in arr {
                            self.add_tool_call(ti, tc, ts);
                        }
                    } else if calls.is_object() {
                        self.add_tool_call(ti, calls, ts);
                    }
                }
            }
            "tool" => {
                let id = v["callId"].as_str().or_else(|| v["call_id"].as_str()).or_else(|| v["tool_use_id"].as_str()).or_else(|| v["id"].as_str());
                let status = tool_status_str(v["status"].as_str())
                    .or_else(|| if v.get("error").map(|e| !e.is_null()).unwrap_or(false) { Some(ToolStatus::Error) } else { None })
                    .unwrap_or(if v.get("result").is_some() || v.get("output").is_some() { ToolStatus::Success } else { ToolStatus::Unknown });
                let detail = if status == ToolStatus::Error {
                    v.get("error").and_then(text_of).or_else(|| v.get("result").and_then(text_of)).or_else(|| v.get("output").and_then(text_of))
                } else {
                    None
                }
                .map(|s| text::truncate(s.trim(), 200));
                if let Some(id) = id {
                    if let Some((ti, ci, ct)) = self.call_index.get(id).copied() {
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
                        return;
                    }
                }
                let ti = self.current_turn();
                let mut call = ToolCall::new(v["name"].as_str().unwrap_or("tool"));
                call.status = status;
                if status == ToolStatus::Error {
                    call.error_detail = detail;
                }
                self.session.turns[ti].tool_calls.push(call);
            }
            "error" => {
                if let Some(turn) = self.session.turns.last_mut() {
                    turn.outcome = Outcome::Error;
                }
            }
            _ => {}
        }
    }

    fn add_tool_call(&mut self, ti: usize, tc: &Value, ts: Option<i64>) {
        if !tc.is_object() {
            return;
        }
        let name = tc["name"]
            .as_str()
            .or_else(|| tc["tool"].as_str())
            .or_else(|| tc["command"].as_str())
            .or_else(|| tc["title"].as_str())
            .unwrap_or("tool")
            .to_string();
        let id = tc["id"].as_str().or_else(|| tc["callId"].as_str()).or_else(|| tc["call_id"].as_str());
        let mut call = ToolCall::new(name);
        if let Some(st) = tool_status_str(tc["status"].as_str()) {
            call.status = st;
        } else if tc.get("error").map(|e| !e.is_null()).unwrap_or(false) {
            call.status = ToolStatus::Error;
        } else if tc.get("result").map(|r| !r.is_null()).unwrap_or(false) || tc.get("output").map(|r| !r.is_null()).unwrap_or(false) {
            call.status = ToolStatus::Success;
        }
        if call.status == ToolStatus::Error {
            let d = tc.get("error").and_then(text_of).or_else(|| tc.get("result").and_then(text_of)).or_else(|| tc.get("output").and_then(text_of));
            call.error_detail = d.map(|s| text::truncate(s.trim(), 200));
        }
        if let Some(ms) = tc["durationMs"].as_u64().or_else(|| tc["duration_ms"].as_u64()) {
            call.duration_ms = Some(ms);
        }
        let ci = self.session.turns[ti].tool_calls.len();
        self.session.turns[ti].tool_calls.push(call);
        if let Some(cid) = id.filter(|s| !s.is_empty()) {
            self.call_index.insert(cid.to_string(), (ti, ci, ts.unwrap_or(0)));
        }
    }

    fn finish(mut self, bad: usize) -> Session {
        if bad > 0 {
            self.session.push_warn(format!("{bad} 条无法解析"));
        }
        if self.skipped > 0 {
            self.session.push_warn(format!("{} 条缺少字段已跳过", self.skipped));
        }
        if self.truncated {
            self.session.push_warn("超过 max_lines，已截断".to_string());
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

fn apply_project_from_fields(session: &mut Session, v: &Value) {
    if session.project.is_some() {
        return;
    }
    for key in ["cwd", "workspace", "projectRoot", "project_root", "workspaceFolder", "folder"] {
        if let Some(s) = v[key].as_str() {
            let cleaned = s.strip_prefix("file://").unwrap_or(s).replace("%20", " ");
            if !cleaned.trim().is_empty() {
                session.project = Some(text::basename(&cleaned));
                return;
            }
        }
    }
}

fn parse_json_file(path: &Path, max_lines: usize) -> Result<Session, String> {
    let content = std::fs::read_to_string(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    let session = base_session(path);
    let trimmed = content.trim();
    if trimmed.is_empty() {
        let mut s = session;
        s.push_warn("空会话文件".to_string());
        return Ok(s);
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(parse_value(v, session, max_lines));
    }
    // JSONL 逐行
    let mut parser = EntryParser::new(session);
    let mut bad = 0usize;
    let mut lines = 0usize;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        lines += 1;
        if lines > max_lines {
            parser.truncated = true;
            break;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(v) => {
                if let Some(arr) = v.as_array() {
                    for item in arr {
                        parser.handle_entry(item);
                    }
                } else if role_of(&v).is_some() {
                    parser.handle_entry(&v);
                } else if let Some(entries) = find_best_message_array(&v) {
                    for item in entries {
                        parser.handle_entry(item);
                    }
                } else if v.is_object() {
                    parser.handle_entry(&v);
                }
            }
            Err(_) => bad += 1,
        }
    }
    Ok(parser.finish(bad))
}

fn parse_value(v: Value, mut session: Session, max_lines: usize) -> Session {
    apply_project_from_fields(&mut session, &v);
    if let Some(sid) = v["sessionId"]
        .as_str()
        .or_else(|| v["chatId"].as_str())
        .or_else(|| v["composerId"].as_str())
        .or_else(|| v["id"].as_str())
    {
        if !sid.trim().is_empty() {
            session.id = sid.to_string();
        }
    }
    let start = ts_ms(&v["createdAt"]).or_else(|| ts_ms(&v["startTime"])).or_else(|| ts_ms(&v["created_at"]));
    let end = ts_ms(&v["updatedAt"]).or_else(|| ts_ms(&v["lastUpdated"])).or_else(|| ts_ms(&v["updated_at"]));
    if let Some(t) = start {
        session.started_at = Some(t);
    }
    if let Some(t) = end {
        session.ended_at = Some(t);
    }
    let entries: Vec<Value> = if let Some(arr) = v.as_array() {
        arr.clone()
    } else if let Some(arr) = find_best_message_array(&v) {
        arr.into_iter().cloned().collect()
    } else if role_of(&v).is_some() {
        vec![v]
    } else {
        session.push_warn("未识别的 Cursor 会话结构（best-effort）".to_string());
        return session;
    };
    let mut parser = EntryParser::new(session);
    if entries.len() > max_lines {
        parser.truncated = true;
    }
    for item in entries.iter().take(max_lines) {
        parser.handle_entry(item);
    }
    parser.finish(0)
}

fn parse_sqlite(path: &Path, max_lines: usize) -> Result<Session, String> {
    let mut session = base_session(path);
    let conn = match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) {
        Ok(c) => c,
        Err(e) => {
            session.push_warn(format!("打开 state.vscdb 失败：{e}"));
            return Ok(session);
        }
    };
    let mut stmt = match conn.prepare("SELECT key, value FROM ItemTable") {
        Ok(s) => s,
        Err(e) => {
            session.push_warn(format!("不支持的 Cursor SQLite 结构（best-effort）：{e}"));
            return Ok(session);
        }
    };
    let mut best: Option<(usize, String, String, Vec<Value>)> = None;
    let rows = stmt.query_map([], |row| {
        let key: String = row.get(0).unwrap_or_default();
        let value = match row.get_ref(1) {
            Ok(ValueRef::Text(b)) | Ok(ValueRef::Blob(b)) => String::from_utf8_lossy(b).to_string(),
            _ => String::new(),
        };
        Ok((key, value))
    });
    let mut scanned = 0usize;
    if let Ok(iter) = rows {
        for row in iter.flatten() {
            scanned += 1;
            if scanned > 5000 {
                break;
            }
            let (key, value) = row;
            let t = value.trim();
            if !(t.starts_with('{') || t.starts_with('[')) {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(t) else { continue };
            if let Some(arr) = find_best_message_array(&v) {
                let owned: Vec<Value> = arr.into_iter().cloned().collect();
                let take = match &best {
                    Some((n, _, _, _)) => owned.len() > *n,
                    None => true,
                };
                if take && !owned.is_empty() {
                    let chat_id = v["sessionId"]
                        .as_str()
                        .or_else(|| v["chatId"].as_str())
                        .or_else(|| v["composerId"].as_str())
                        .or_else(|| v["id"].as_str())
                        .unwrap_or("")
                        .to_string();
                    let project = session.project.clone().unwrap_or_default();
                    best = Some((owned.len(), key.clone(), format!("{chat_id}|{project}"), owned));
                }
            }
        }
    }
    let Some((_, key, meta, entries)) = best else {
        session.push_warn("未在 state.vscdb 中找到可识别的聊天记录（best-effort）".to_string());
        return Ok(session);
    };
    let (chat_id, project) = meta.split_once('|').unwrap_or(("", ""));
    if !chat_id.trim().is_empty() {
        session.id = chat_id.to_string();
    } else if key.len() <= 80 && !key.trim().is_empty() {
        session.id = format!("{}:{}", session.id, key.trim());
    }
    if session.project.is_none() && !project.trim().is_empty() {
        session.project = Some(project.to_string());
    }
    let mut parser = EntryParser::new(session);
    if entries.len() > max_lines {
        parser.truncated = true;
    }
    for item in entries.iter().take(max_lines) {
        parser.handle_entry(item);
    }
    Ok(parser.finish(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn sample_json() -> &'static str {
        r#"{
  "id": "demo-cursor-chat",
  "cwd": "/Users/demo/demo-project",
  "createdAt": "2026-01-01T00:00:00.000Z",
  "updatedAt": "2026-01-01T00:00:09.000Z",
  "bubbles": [
    {"type": 1, "timestamp": "2026-01-01T00:00:01.000Z", "text": "DEMO: explain the failing test"},
    {"type": 2, "timestamp": "2026-01-01T00:00:03.000Z", "text": "DEMO: I will inspect the test.", "model": "demo-cursor-model", "usage": {"input": 300, "output": 20, "cacheRead": 50}, "toolCalls": [{"id": "t1", "name": "read_file", "status": "success"}]},
    {"type": 2, "timestamp": "2026-01-01T00:00:05.000Z", "text": "DEMO: the test expects DEMO output.", "usage": {"input": 150, "output": 15}},
    {"type": 1, "timestamp": "2026-01-01T00:00:06.000Z", "text": "DEMO: fix it"},
    {"type": 2, "timestamp": "2026-01-01T00:00:08.000Z", "text": "DEMO: fixed.", "usage": {"input": 80, "output": 10}, "toolCalls": [{"id": "t2", "name": "run_terminal_cmd", "status": "error", "error": "DEMO: command failed"}]}
  ]
}"#
    }

    #[test]
    fn parses_cursor_bubbles_json() {
        let td = TempDir::new("cursor-json");
        let p = td.write(".cursor/chats/demo/chat.json", sample_json());
        let s = parse_json_file(&p, 1000).unwrap();
        assert_eq!(s.source, "cursor");
        assert_eq!(s.id, "demo-cursor-chat");
        assert_eq!(s.project.as_deref(), Some("demo-project"));
        assert_eq!(s.model.as_deref(), Some("demo-cursor-model"));
        assert_eq!(s.turns.len(), 2);
        let t0 = &s.turns[0];
        assert_eq!(t0.user_prompt, "DEMO: explain the failing test");
        assert_eq!(t0.assistant_text, "DEMO: I will inspect the test.\nDEMO: the test expects DEMO output.");
        assert_eq!(t0.tool_calls.len(), 1);
        assert_eq!(t0.tool_calls[0].status, ToolStatus::Success);
        assert_eq!(t0.usage.input, 450);
        assert_eq!(t0.usage.output, 35);
        assert_eq!(t0.usage.cache_read, 50);
        assert_eq!(t0.outcome, Outcome::Done);
        let t1 = &s.turns[1];
        assert_eq!(t1.user_prompt, "DEMO: fix it");
        assert_eq!(t1.tool_calls.len(), 1);
        assert_eq!(t1.tool_calls[0].status, ToolStatus::Error);
        assert!(t1.tool_calls[0].error_detail.as_deref().unwrap_or("").contains("DEMO: command failed"));
        assert_eq!(t1.outcome, Outcome::Done);
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    }

    #[test]
    fn tolerates_bad_lines_and_missing_fields() {
        let td = TempDir::new("cursor-bad");
        let content = concat!(
            r#"{"type":"user","text":"first prompt","timestamp":"2026-01-01T00:00:01.000Z"}"#, "\n",
            "not json", "\n",
            r#"{"foo":"bar"}"#, "\n",
            r#"{"type":"assistant","text":"reply","timestamp":"2026-01-01T00:00:02.000Z"}"#, "\n",
        );
        let p = td.write(".cursor/chats/demo/chat.jsonl", content);
        let s = parse_json_file(&p, 1000).unwrap();
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "first prompt");
        assert_eq!(s.turns[0].assistant_text, "reply");
        assert!(s.warnings.iter().any(|w| w.contains("无法解析")), "{:?}", s.warnings);
        assert!(s.warnings.iter().any(|w| w.contains("缺少字段")), "{:?}", s.warnings);
    }

    #[test]
    fn truncates_at_max_lines() {
        let td = TempDir::new("cursor-cut");
        let p = td.write(".cursor/chats/demo/chat.json", sample_json());
        let s = parse_json_file(&p, 2).unwrap();
        assert!(s.warnings.iter().any(|w| w.contains("截断")), "{:?}", s.warnings);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "DEMO: explain the failing test");
        // max_lines 截掉的第二条助手回复不应出现
        assert!(!s.turns[0].assistant_text.contains("expects DEMO output"));
    }

    #[test]
    fn parses_state_vscdb_best_effort() {
        let td = TempDir::new("cursor-db");
        td.write(".config/Cursor/User/workspaceStorage/abc123/workspace.json", r#"{"folder":"file:///Users/demo/demo-project"}"#);
        let db_path = td.join(".config/Cursor/User/workspaceStorage/abc123/state.vscdb");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute("CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value BLOB)", []).unwrap();
            let value = format!("{{\"composerId\":\"demo-composer\",\"messages\":{}}}", sample_json().split_once("\"bubbles\":").unwrap().1.trim_end_matches('}'));
            conn.execute("INSERT INTO ItemTable (key, value) VALUES (?1, ?2)", rusqlite::params!["workbench.panel.aichat.view.aichat.chatdata", value]).unwrap();
        }
        let s = parse_sqlite(&db_path, 1000).unwrap();
        assert_eq!(s.source, "cursor");
        assert_eq!(s.id, "demo-composer");
        assert_eq!(s.project.as_deref(), Some("demo-project"));
        assert_eq!(s.turns.len(), 2);
        assert_eq!(s.turns[0].tool_calls.len(), 1);

        // 非 Cursor schema 的 SQLite 不 panic，只记 warning
        let other = td.write(".config/Cursor/User/globalStorage/state.vscdb", "");
        let _ = std::fs::remove_file(&other);
        let conn = Connection::open(&other).unwrap();
        conn.execute("CREATE TABLE Other (x TEXT)", []).unwrap();
        drop(conn);
        let s2 = parse_sqlite(&other, 1000).unwrap();
        assert!(s2.turns.is_empty());
        assert!(!s2.warnings.is_empty());
    }

    #[test]
    fn detect_and_list_from_temp_home() {
        let td = TempDir::new("cursor-home");
        assert!(!detect_from_home(td.path()).installed);
        td.write(".cursor/chats/demo/chat.json", sample_json());
        td.write(".config/Cursor/User/workspaceStorage/abc123/state.vscdb", "not really a db");
        let det = detect_from_home(td.path());
        assert!(det.installed);
        assert!(det.note.unwrap_or_default().contains("2"), "note");
        let raws = list_from_home(td.path(), &ScanOptions { max_lines: 100, ..Default::default() }).unwrap();
        assert_eq!(raws.len(), 2);
        let filtered = list_from_home(td.path(), &ScanOptions { project_filter: Some("abc123".to_string()), ..Default::default() }).unwrap();
        assert_eq!(filtered.len(), 1);
        let adapter = CursorAdapter;
        let chat_file = raws.iter().find(|r| r.path.ends_with("chat.json")).expect("chat.json in list");
        let s = adapter.parse(chat_file, &ScanOptions { max_lines: 100, ..Default::default() }).unwrap();
        assert_eq!(s.source, "cursor");
        assert_eq!(s.turns.len(), 2);
        // 损坏的 state.vscdb 不 panic（返回 Ok + warning 或 Err 均可，但不能崩溃）
        let db_file = raws.iter().find(|r| r.path.ends_with("state.vscdb")).expect("state.vscdb in list");
        let _ = adapter.parse(db_file, &ScanOptions { max_lines: 100, ..Default::default() });
    }

    #[test]
    fn parses_example_snapshot() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/cursor/chat-2026-01-01-demo.json");
        let s = parse_json_file(&p, 1000).unwrap();
        assert_eq!(s.source, "cursor");
        assert_eq!(s.id, "demo-cursor-chat");
        assert_eq!(s.project.as_deref(), Some("demo-project"));
        assert_eq!(s.model.as_deref(), Some("demo-cursor-model"));
        assert_eq!(s.turns.len(), 2);
        assert_eq!(s.turns[0].assistant_text, "DEMO: I will inspect the test.\nDEMO: the test expects DEMO output.");
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Success);
        assert_eq!(s.turns[0].usage.cache_read, 50);
        assert_eq!(s.turns[1].tool_calls[0].status, ToolStatus::Error);
        assert_eq!(s.turns[1].outcome, Outcome::Done);
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    }
}
