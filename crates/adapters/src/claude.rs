//! Claude Code 风格 jsonl 解析器（也被 generic adapter 复用）。
//!
//! 每行一个事件：`{type:"user"|"assistant", message:{content, usage}, sessionId, cwd, timestamp}`。
//! `message.content` 为字符串或块数组（text / tool_use / tool_result）。
//! 同时兼容简化的 `{role, content}` 行。

use prompt_lens_core::adapter::{file_mtime_ms, file_size, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct ClaudeAdapter;

fn root() -> Result<PathBuf, String> {
    std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".claude").join("projects"))
        .map_err(|_| "HOME 未设置".to_string())
}

pub fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(root) else { return out };
    for d in dirs.flatten() {
        let p = d.path();
        if !p.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&p) else { continue };
        for f in files.flatten() {
            let fp = f.path();
            if fp.extension().map(|e| e == "jsonl").unwrap_or(false) {
                out.push(fp);
            }
        }
    }
    out.sort();
    out
}

impl Adapter for ClaudeAdapter {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn detect(&self) -> Result<DetectResult, String> {
        let r = root()?;
        let installed = r.is_dir();
        let count = if installed { list_files(&r).len() } else { 0 };
        Ok(DetectResult { installed, roots: vec![r.display().to_string()], note: Some(format!("{count} 个会话文件")) })
    }

    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
        let r = root()?;
        let mut out = Vec::new();
        for path in list_files(&r) {
            let mtime = file_mtime_ms(&path);
            if let (Some(since), Some(m)) = (opts.since_ms, mtime) {
                if m < since {
                    continue;
                }
            }
            if let Some(f) = &opts.project_filter {
                let key = path.display().to_string().to_lowercase();
                if !key.contains(&f.to_lowercase()) {
                    continue;
                }
            }
            let key = path.display().to_string();
            out.push(RawSession { path: key.clone(), key, mtime_ms: mtime, size_bytes: file_size(&path) });
        }
        Ok(out)
    }

    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String> {
        let f = std::fs::File::open(&raw.path).map_err(|e| format!("打开 {} 失败：{e}", raw.path))?;
        let id = Path::new(&raw.path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "claude".to_string());
        let s = parse_jsonl(BufReader::new(f), "claude-code", &id, &raw.path, opts.max_lines);
        if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
            return Err("项目不匹配（已跳过）".to_string());
        }
        Ok(s)
    }
}

fn is_noise(s: &str) -> bool {
    let t = s.trim_start();
    t.starts_with("<command-name>") || t.starts_with("<local-command") || t.starts_with("<system-reminder>") || t.starts_with("Caveat:")
}

fn text_of(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    content
        .as_array()
        .map(|a| a.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
}

/// 解析 Claude Code 风格的 jsonl 流
pub fn parse_jsonl(reader: impl BufRead, source: &str, id: &str, path: &str, max_lines: usize) -> Session {
    let mut session = Session::new(source, id, path);
    let mut call_index: HashMap<String, (usize, usize, i64)> = HashMap::new();
    let (mut lines, mut bad, mut truncated) = (0usize, 0usize, false);
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                session.push_warn(format!("读取中断：{e}"));
                break;
            }
        };
        lines += 1;
        if lines > max_lines {
            truncated = true;
            break;
        }
        let v: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                bad += 1;
                continue;
            }
        };
        if let Some(cwd) = v["cwd"].as_str() {
            session.project = Some(text::basename(cwd));
        }
        if let Some(sid) = v["sessionId"].as_str() {
            session.id = sid.to_string();
        }
        let ts = v["timestamp"].as_str().and_then(text::iso_to_ms);
        if let Some(t) = ts {
            if session.started_at.is_none() {
                session.started_at = Some(t);
            }
            session.ended_at = Some(t);
        }
        let role = v["type"].as_str().or_else(|| v["role"].as_str()).unwrap_or("");
        let msg = &v["message"];
        let content = if msg.is_object() { &msg["content"] } else { &v["content"] };
        match role {
            "user" => {
                if v["isMeta"].as_bool().unwrap_or(false) {
                    continue;
                }
                let mut texts = Vec::new();
                if let Some(items) = content.as_array() {
                    for item in items {
                        match item["type"].as_str().unwrap_or("") {
                            "text" => {
                                if let Some(s) = item["text"].as_str() {
                                    texts.push(s.to_string());
                                }
                            }
                            "tool_result" => {
                                let id = item["tool_use_id"].as_str().unwrap_or("");
                                let is_err = item["is_error"].as_bool().unwrap_or(false);
                                let detail = text_of(&item["content"]).map(|s| text::truncate(&s, 200));
                                if let Some((ti, ci, ct)) = call_index.get(id).copied() {
                                    if let Some(turn) = session.turns.get_mut(ti) {
                                        if let Some(call) = turn.tool_calls.get_mut(ci) {
                                            call.status = if is_err { ToolStatus::Error } else { ToolStatus::Success };
                                            if is_err {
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
                            }
                            _ => {}
                        }
                    }
                } else if let Some(s) = content.as_str() {
                    texts.push(s.to_string());
                }
                let joined = texts.join("\n");
                if !joined.trim().is_empty() && !is_noise(&joined) {
                    let mut turn = Turn::new(session.turns.len());
                    turn.user_prompt = joined;
                    turn.started_at = ts;
                    session.turns.push(turn);
                }
            }
            "assistant" => {
                if session.turns.is_empty() {
                    session.turns.push(Turn::new(0));
                }
                let ti = session.turns.len() - 1;
                if let Some(m) = msg["model"].as_str() {
                    if session.model.is_none() {
                        session.model = Some(m.to_string());
                    }
                }
                if let Some(u) = msg.get("usage") {
                    session.turns[ti].usage.add(&Usage {
                        input: u["input_tokens"].as_u64().unwrap_or(0),
                        output: u["output_tokens"].as_u64().unwrap_or(0),
                        cache_read: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                        cache_write: u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                    });
                }
                if let Some(t) = ts {
                    session.turns[ti].ended_at = Some(t);
                }
                if let Some(s) = content.as_str() {
                    session.turns[ti].append_assistant(s);
                } else if let Some(items) = content.as_array() {
                    for item in items {
                        match item["type"].as_str().unwrap_or("") {
                            "text" => {
                                if let Some(s) = item["text"].as_str() {
                                    session.turns[ti].append_assistant(s);
                                }
                            }
                            "tool_use" => {
                                let name = item["name"].as_str().unwrap_or("?").to_string();
                                let id = item["id"].as_str().unwrap_or("").to_string();
                                let ci = session.turns[ti].tool_calls.len();
                                session.turns[ti].tool_calls.push(ToolCall::new(name));
                                if !id.is_empty() {
                                    call_index.insert(id, (ti, ci, ts.unwrap_or(0)));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // 没有 turn/end 事件：助手回复后没有挂起工具调用即视为完成
                if session.turns[ti].tool_calls.iter().all(|c| c.status != ToolStatus::Unknown) {
                    session.turns[ti].outcome = prompt_lens_core::schema::Outcome::Done;
                }
            }
            _ => {}
        }
    }
    if bad > 0 {
        session.push_warn(format!("{bad} 行无法解析"));
    }
    if truncated {
        session.push_warn(format!("超过 {max_lines} 行，已截断"));
    }
    // Claude 没有显式 turn/end：工具调用都已返回、或助手回复后无挂起调用，视为本轮完成
    for turn in session.turns.iter_mut() {
        if turn.outcome == prompt_lens_core::schema::Outcome::Unknown
            && (!turn.assistant_text.is_empty() || !turn.tool_calls.is_empty())
            && turn.tool_calls.iter().all(|c| c.status != ToolStatus::Unknown)
        {
            turn.outcome = prompt_lens_core::schema::Outcome::Done;
        }
    }
    session.finalize();
    session
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_lines() {
        let input = concat!(
            r#"{"type":"user","sessionId":"s1","cwd":"/Users/x/Workspace/demo","timestamp":"2026-12-21T10:00:00Z","message":{"role":"user","content":"改 lib.rs"}}"#, "\n",
            r#"{"type":"assistant","sessionId":"s1","timestamp":"2026-12-21T10:00:05Z","message":{"role":"assistant","model":"m1","content":[{"type":"text","text":"好的"},{"type":"tool_use","id":"t1","name":"Edit","input":{}}],"usage":{"input_tokens":100,"output_tokens":20,"cache_read_input_tokens":300,"cache_creation_input_tokens":10}}}"#, "\n",
            r#"{"type":"user","sessionId":"s1","timestamp":"2026-12-21T10:00:09Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#, "\n"
        );
        let s = parse_jsonl(input.as_bytes(), "claude-code", "s1", "x.jsonl", 1000);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Success);
        assert_eq!(s.turns[0].usage.cache_read, 300);
        assert_eq!(s.turns[0].outcome, prompt_lens_core::schema::Outcome::Done);
    }
}
