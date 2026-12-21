//! Gemini CLI 适配器（best-effort 静态解析）。
//!
//! 已知默认位置（Gemini CLI 自身格式）：
//! - `~/.gemini/tmp/<project-hash>/chats/session-*.json`：会话记录，顶层
//!   `{sessionId, projectHash, startTime, lastUpdated, messages[]}`；`messages[]` 元素
//!   `{id, timestamp, type: "user"|"gemini"|"info"|"error", content, model?, tokens?, toolCalls?}`。
//! - `<project-hash>/` 下的 `.project_root` 文本文件记录真实项目路径。
//! - 兼容 JSONL 行式变体，以及 `logs.json` 风格的 `{sessionId, type, message, timestamp}` 数组。
//!
//! 本机未安装官方 Gemini CLI（只有 Antigravity 数据），字段可能随版本变化，因此解析保持容错：
//! 缺字段/坏行计数并写入 warnings，不 panic。

use crate::util::{is_injected, text_of, tool_status_str, ts_ms};
use prompt_lens_core::adapter::{file_mtime_ms, file_size, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct GeminiAdapter;

fn root() -> Result<PathBuf, String> {
    std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".gemini"))
        .map_err(|_| "HOME 未设置".to_string())
}

fn candidate_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for name in ["tmp", "history"] {
        let p = root.join(name);
        if p.is_dir() {
            dirs.push(p);
        }
    }
    dirs
}

/// 递归列候选会话文件（json / jsonl，跳过隐藏文件与 node_modules）
pub fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in candidate_dirs(root) {
        walk(&dir, 0, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            walk(&p, depth + 1, out);
        } else if ft.is_file() {
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
            if ext == "json" || ext == "jsonl" {
                out.push(p);
            }
        }
    }
}

pub fn detect_at(root: &Path) -> DetectResult {
    let installed = root.is_dir();
    let dirs = candidate_dirs(root);
    let files = if installed { list_files(root) } else { Vec::new() };
    let roots = if dirs.is_empty() {
        vec![root.display().to_string()]
    } else {
        dirs.iter().map(|p| p.display().to_string()).collect()
    };
    let note = if !files.is_empty() {
        format!("{} 个候选会话文件（best-effort，格式随版本可能变化）", files.len())
    } else if installed {
        "未找到 Gemini CLI 会话文件（~/.gemini/tmp/<project-hash>/chats/session-*.json）".to_string()
    } else {
        "未找到 ~/.gemini".to_string()
    };
    DetectResult { installed, roots, note: Some(note) }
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

impl Adapter for GeminiAdapter {
    fn id(&self) -> &'static str {
        "gemini-cli"
    }

    fn detect(&self) -> Result<DetectResult, String> {
        let r = root()?;
        Ok(detect_at(&r))
    }

    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
        let r = root()?;
        list_at(&r, opts)
    }

    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String> {
        let s = parse_file(Path::new(&raw.path), opts.max_lines)?;
        if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
            return Err("项目不匹配（已跳过）".to_string());
        }
        Ok(s)
    }
}

/// 从 `.project_root` 或同级目录猜测项目名
fn project_from_disk(path: &Path) -> Option<String> {
    let mut dirs = Vec::new();
    if let Some(parent) = path.parent() {
        dirs.push(parent.to_path_buf());
        if parent.file_name().map(|n| n == "chats").unwrap_or(false) {
            if let Some(p) = parent.parent() {
                dirs.push(p.to_path_buf());
            }
        }
        if let Some(gp) = parent.parent() {
            dirs.push(gp.to_path_buf());
        }
    }
    for d in dirs {
        let pr = d.join(".project_root");
        if let Ok(s) = std::fs::read_to_string(&pr) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(text::basename(t));
            }
        }
    }
    None
}

fn usage_from_tokens(tokens: &Value) -> Usage {
    if !tokens.is_object() {
        return Usage::default();
    }
    Usage {
        input: tokens["input"].as_u64().or_else(|| tokens["input_tokens"].as_u64()).or_else(|| tokens["prompt"].as_u64()).unwrap_or(0),
        output: tokens["output"].as_u64().or_else(|| tokens["output_tokens"].as_u64()).or_else(|| tokens["candidates"].as_u64()).unwrap_or(0),
        cache_read: tokens["cached"].as_u64().or_else(|| tokens["cache_read"].as_u64()).or_else(|| tokens["cache_read_input_tokens"].as_u64()).unwrap_or(0),
        cache_write: tokens["cache_write"].as_u64().or_else(|| tokens["cache_creation_input_tokens"].as_u64()).unwrap_or(0),
    }
}

fn role_of(v: &Value) -> Option<&str> {
    v["type"].as_str().or_else(|| v["role"].as_str()).or_else(|| v["sender"].as_str())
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
        let Some(role_raw) = role_of(v) else {
            self.skipped += 1;
            return;
        };
        let role = role_raw.trim().to_lowercase();
        let text_val = v.get("content").or_else(|| v.get("message")).or_else(|| v.get("text"));
        let body = text_val.and_then(text_of);
        match role.as_str() {
            "user" | "human" => {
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
            "gemini" | "assistant" | "model" | "ai" => {
                if body.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) && v["toolCalls"].is_null() && v["tool_calls"].is_null() {
                    // 可能只有 thoughts 或空消息
                    return;
                }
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
                let u = v
                    .get("tokens")
                    .map(usage_from_tokens)
                    .unwrap_or_default();
                let u2 = v.get("usage").map(usage_from_tokens).unwrap_or_default();
                self.session.turns[ti].usage.add(&u);
                self.session.turns[ti].usage.add(&u2);
                let calls = v
                    .get("toolCalls")
                    .or_else(|| v.get("tool_calls"))
                    .or_else(|| v.get("functionCalls"));
                if let Some(calls) = calls {
                    if let Some(arr) = calls.as_array() {
                        for tc in arr {
                            self.add_tool_call_from_entry(ti, tc, ts);
                        }
                    }
                }
            }
            "tool" | "function" | "tool_result" | "function_response" => {
                self.add_tool_result(v, ts);
            }
            "error" => {
                if let Some(turn) = self.session.turns.last_mut() {
                    turn.outcome = Outcome::Error;
                }
            }
            // info / system 等忽略
            _ => {}
        }
    }

    fn add_tool_call_from_entry(&mut self, ti: usize, tc: &Value, ts: Option<i64>) {
        let name = tc["name"]
            .as_str()
            .or_else(|| tc["function"]["name"].as_str())
            .or_else(|| tc["functionCall"]["name"].as_str())
            .unwrap_or("tool")
            .to_string();
        let id = tc["id"].as_str().or_else(|| tc["callId"].as_str()).or_else(|| tc["call_id"].as_str());
        let mut call = ToolCall::new(name);
        if let Some(st) = tool_status_str(tc["status"].as_str()) {
            call.status = st;
        } else if tc.get("error").map(|e| !e.is_null()).unwrap_or(false) {
            call.status = ToolStatus::Error;
        } else if tc.get("result").map(|r| !r.is_null()).unwrap_or(false)
            || tc.get("response").map(|r| !r.is_null()).unwrap_or(false)
        {
            call.status = ToolStatus::Success;
        }
        if call.status == ToolStatus::Error {
            let d = tc.get("error").and_then(text_of).or_else(|| tc.get("result").and_then(text_of));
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

    fn add_tool_result(&mut self, v: &Value, ts: Option<i64>) {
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
        let name = v["name"].as_str().unwrap_or("tool").to_string();
        let mut call = ToolCall::new(name);
        call.status = status;
        if status == ToolStatus::Error {
            call.error_detail = detail;
        }
        self.session.turns[ti].tool_calls.push(call);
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

fn base_session(path: &Path) -> Session {
    let id = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "gemini".to_string());
    let mut s = Session::new("gemini-cli", id, path.display().to_string());
    if let Some(p) = project_from_disk(path) {
        s.project = Some(p);
    }
    s
}

pub fn parse_file(path: &Path, max_lines: usize) -> Result<Session, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("打开 {} 失败：{e}", path.display()))?;
    let mut reader = std::io::BufReader::new(f);
    let mut content = String::new();
    reader.read_to_string(&mut content).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    drop(reader);
    let mut session = base_session(path);
    let trimmed = content.trim();
    if trimmed.is_empty() {
        session.push_warn("空会话文件".to_string());
        return Ok(session);
    }
    // 先尝试整文件 JSON（Gemini CLI 的 session-*.json / logs.json）
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return parse_json_value(v, session, path, max_lines);
    }
    // 退回 JSONL 逐行解析
    let mut parser = EntryParser::new(session);
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if !ext.eq_ignore_ascii_case("jsonl") {
            parser.session.push_warn("JSON 解析失败，已按 jsonl 逐行尝试（best-effort）".to_string());
        }
    }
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
                } else {
                    parser.handle_entry(&v);
                }
            }
            Err(_) => bad += 1,
        }
    }
    Ok(parser.finish(bad))
}

fn parse_json_value(v: Value, mut session: Session, path: &Path, max_lines: usize) -> Result<Session, String> {
    let mut bad = 0usize;
    // logs.json 风格：顶层即消息数组
    if let Some(arr) = v.as_array() {
        let mut parser = EntryParser::new(session);
        if arr.len() > max_lines {
            parser.truncated = true;
        }
        for item in arr.iter().take(max_lines) {
            parser.handle_entry(item);
        }
        return Ok(parser.finish(bad));
    }
    let obj = match v.as_object() {
        Some(o) => o,
        None => {
            session.push_warn("未识别的 Gemini 会话结构（best-effort）".to_string());
            return Ok(session);
        }
    };
    let _ = obj;
    if let Some(sid) = v["sessionId"].as_str().or_else(|| v["session_id"].as_str()) {
        if !sid.trim().is_empty() {
            session.id = sid.to_string();
        }
    }
    if session.project.is_none() {
        if let Some(cwd) = v["cwd"].as_str().or_else(|| v["projectRoot"].as_str()).or_else(|| v["project_root"].as_str()) {
            session.project = Some(text::basename(cwd));
        }
    }
    let start = v["startTime"].as_str().and_then(text::iso_to_ms).or_else(|| ts_ms(&v["startTime"])).or_else(|| ts_ms(&v["createdAt"]));
    let end = v["lastUpdated"].as_str().and_then(text::iso_to_ms).or_else(|| ts_ms(&v["lastUpdated"])).or_else(|| ts_ms(&v["updatedAt"]));
    if let Some(t) = start {
        session.started_at = Some(t);
    }
    if let Some(t) = end {
        session.ended_at = Some(t);
    }
    let messages = v
        .get("messages")
        .and_then(|m| m.as_array())
        .or_else(|| v.get("history").and_then(|m| m.as_array()))
        .or_else(|| v.get("conversation").and_then(|m| m.as_array()));
    let entries: Vec<&Value> = match messages {
        Some(arr) => {
            if arr.len() > max_lines {
                // 标记截断
                bad += 0;
                let mut parser = EntryParser::new(session);
                parser.truncated = true;
                for item in arr.iter().take(max_lines) {
                    parser.handle_entry(item);
                }
                return Ok(parser.finish(bad));
            }
            arr.iter().collect()
        }
        None => {
            if role_of(&v).is_some() {
                vec![&v]
            } else {
                session.push_warn(format!("未识别的 Gemini 会话结构（{}，best-effort）", path.display()));
                return Ok(session);
            }
        }
    };
    let mut parser = EntryParser::new(session);
    for item in entries {
        parser.handle_entry(item);
    }
    Ok(parser.finish(bad))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn sample_json() -> &'static str {
        r#"{
  "sessionId": "demo-gemini-session",
  "projectHash": "demo-hash",
  "startTime": "2026-01-01T00:00:00.000Z",
  "lastUpdated": "2026-01-01T00:00:08.000Z",
  "messages": [
    {"id":"m1","timestamp":"2026-01-01T00:00:01.000Z","type":"user","content":"DEMO: summarize src/lib.rs"},
    {"id":"m2","timestamp":"2026-01-01T00:00:03.000Z","type":"gemini","content":"DEMO: reading file.","model":"demo-gemini-model","tokens":{"input":500,"output":40,"cached":100},"toolCalls":[{"id":"tc1","name":"read_file","status":"success","result":"DEMO file"}]},
    {"id":"m3","timestamp":"2026-01-01T00:00:05.000Z","type":"gemini","content":"DEMO: summary done.","tokens":{"input":200,"output":30,"cached":0}}
  ]
}"#
    }

    #[test]
    fn parses_gemini_json_session() {
        let td = TempDir::new("gemini");
        let p = td.write("tmp/demo-hash/chats/session-demo.json", sample_json());
        let s = parse_file(&p, 1000).unwrap();
        assert_eq!(s.source, "gemini-cli");
        assert_eq!(s.id, "demo-gemini-session");
        assert_eq!(s.model.as_deref(), Some("demo-gemini-model"));
        assert_eq!(s.turns.len(), 1);
        let t = &s.turns[0];
        assert_eq!(t.user_prompt, "DEMO: summarize src/lib.rs");
        assert_eq!(t.assistant_text, "DEMO: reading file.\nDEMO: summary done.");
        assert_eq!(t.tool_calls.len(), 1);
        assert_eq!(t.tool_calls[0].name, "read_file");
        assert_eq!(t.tool_calls[0].status, ToolStatus::Success);
        assert_eq!(t.usage.input, 700);
        assert_eq!(t.usage.output, 70);
        assert_eq!(t.usage.cache_read, 100);
        assert_eq!(t.outcome, Outcome::Done);
        assert_eq!(s.started_at, Some(1767225600000));
    }

    #[test]
    fn reads_project_root_file() {
        let td = TempDir::new("gemini-proj");
        td.write("tmp/demo-hash/.project_root", "/Users/demo/demo-project\n");
        let p = td.write("tmp/demo-hash/chats/session-demo.json", sample_json());
        let s = parse_file(&p, 1000).unwrap();
        assert_eq!(s.project.as_deref(), Some("demo-project"));
    }

    #[test]
    fn tolerates_bad_lines_and_missing_fields() {
        let td = TempDir::new("gemini-bad");
        let content = concat!(
            r#"{"timestamp":"2026-01-01T00:00:01.000Z","type":"user","content":"first prompt"}"#, "\n",
            "not json", "\n",
            r#"{"type":"gemini"}"#, "\n",
            r#"{"foo":"bar"}"#, "\n",
            r#"{"timestamp":"2026-01-01T00:00:02.000Z","type":"gemini","content":"reply"}"#, "\n",
        );
        let p = td.write("tmp/h/chats/session-bad.jsonl", content);
        let s = parse_file(&p, 1000).unwrap();
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "first prompt");
        assert_eq!(s.turns[0].assistant_text, "reply");
        assert!(s.warnings.iter().any(|w| w.contains("无法解析")), "{:?}", s.warnings);
        assert!(s.warnings.iter().any(|w| w.contains("缺少字段")), "{:?}", s.warnings);
    }

    #[test]
    fn truncates_at_max_lines() {
        let td = TempDir::new("gemini-cut");
        let p = td.write("tmp/h/chats/session-cut.json", sample_json());
        let s = parse_file(&p, 1).unwrap();
        assert!(s.warnings.iter().any(|w| w.contains("截断")), "{:?}", s.warnings);
        assert_eq!(s.turns.len(), 1);
        assert!(s.turns[0].assistant_text.is_empty());
        assert!(s.turns[0].tool_calls.is_empty());
    }

    #[test]
    fn detect_and_list_temp_root() {
        let td = TempDir::new("gemini-detect");
        let root = td.join(".gemini");
        assert!(!detect_at(&root).installed);
        td.write(".gemini/tmp/h1/chats/session-a.json", sample_json());
        td.write(".gemini/tmp/h1/chats/notes.txt", "ignored");
        td.write(".gemini/history/session-b.jsonl", "{\"type\":\"user\",\"content\":\"hi\"}\n");
        let det = detect_at(&root);
        assert!(det.installed);
        assert!(det.roots.iter().any(|r| r.ends_with("tmp")));
        assert!(det.note.unwrap_or_default().contains("2"));
        let raws = list_at(&root, &ScanOptions { max_lines: 100, ..Default::default() }).unwrap();
        assert_eq!(raws.len(), 2);
        let filtered = list_at(&root, &ScanOptions { project_filter: Some("h1".to_string()), ..Default::default() }).unwrap();
        assert_eq!(filtered.len(), 1);
        let adapter = GeminiAdapter;
        let s = adapter.parse(&raws[0], &ScanOptions { max_lines: 100, ..Default::default() }).unwrap();
        assert_eq!(s.turns.len(), 1);
    }

    #[test]
    fn parses_example_snapshot() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gemini-cli/tmp/demo-hash/chats/session-2026-01-01T00-00-00-demo.json");
        let s = parse_file(&base, 1000).unwrap();
        assert_eq!(s.source, "gemini-cli");
        assert_eq!(s.id, "demo-gemini-session");
        assert_eq!(s.project.as_deref(), Some("demo-project"));
        assert_eq!(s.model.as_deref(), Some("demo-gemini-model"));
        assert_eq!(s.turns.len(), 2);
        assert!(s.turns[0].user_prompt.contains("DEMO: summarize src/lib.rs"));
        assert_eq!(s.turns[0].assistant_text, "DEMO: I will read src/lib.rs.\nDEMO: summary done.");
        assert_eq!(s.turns[0].tool_calls.len(), 1);
        assert_eq!(s.turns[0].tool_calls[0].name, "read_file");
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Success);
        assert_eq!(s.turns[0].usage.input, 700);
        assert_eq!(s.turns[0].usage.output, 70);
        assert_eq!(s.turns[0].usage.cache_read, 100);
        assert_eq!(s.turns[0].outcome, Outcome::Done);
        assert!(s.turns[1].user_prompt.contains("DEMO: now run the tests"));
        assert_eq!(s.turns[1].tool_calls.len(), 1);
        assert_eq!(s.turns[1].tool_calls[0].status, ToolStatus::Error);
        assert!(s.turns[1].tool_calls[0].error_detail.as_deref().unwrap_or("").contains("DEMO: exit code 1"));
        assert_eq!(s.turns[1].outcome, Outcome::Done);
    }
}
