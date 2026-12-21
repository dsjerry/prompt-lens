//! DSH 适配器：~/.dsh/sessions/<项目>/<会话>/session.v4.jsonl.zstd
//!
//! 事件型 jsonl：首行 `{type:"session", cwd, createdAt, id, version}`，之后每行 `{type, seq, time, data}`。
//! 只有 `user/message.source.kind == "user"` 才是真实用户输入；其余为 time-context / skill-catalog 等注入。

use prompt_lens_core::adapter::{file_mtime_ms, file_size, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct DshAdapter;

fn root() -> Result<PathBuf, String> {
    std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".dsh").join("sessions"))
        .map_err(|_| "HOME 未设置".to_string())
}

pub fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(projects) = std::fs::read_dir(root) else { return out };
    for project in projects.flatten() {
        let p = project.path();
        if !p.is_dir() {
            continue;
        }
        let Ok(sessions) = std::fs::read_dir(&p) else { continue };
        for sess in sessions.flatten() {
            let s = sess.path();
            if !s.is_dir() {
                continue;
            }
            let Ok(files) = std::fs::read_dir(&s) else { continue };
            for f in files.flatten() {
                let fp = f.path();
                let name = fp.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if name.starts_with("session") && name.ends_with(".jsonl.zstd") {
                    out.push(fp);
                }
            }
        }
    }
    out.sort();
    out
}

impl Adapter for DshAdapter {
    fn id(&self) -> &'static str {
        "dsh"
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
            let key = path.display().to_string();
            if let Some(f) = &opts.project_filter {
                // 目录名是编码过的路径，先做一次粗过滤，精确过滤在 parse 后进行
                if !key.to_lowercase().contains(&f.to_lowercase()) {
                    continue;
                }
            }
            out.push(RawSession { path: key.clone(), key, mtime_ms: mtime, size_bytes: file_size(&path) });
        }
        Ok(out)
    }

    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String> {
        let s = parse_file(Path::new(&raw.path), opts.max_lines)?;
        if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
            return Err("项目不匹配（已跳过）".to_string());
        }
        Ok(s)
    }
}

fn usage_from(v: &Value) -> Usage {
    Usage {
        input: v["inputTokens"].as_u64().unwrap_or(0),
        output: v["outputTokens"].as_u64().unwrap_or(0),
        cache_read: v["cacheReadTokens"].as_u64().unwrap_or(0),
        cache_write: 0,
    }
}

fn texts_of(content: &Value) -> Vec<String> {
    content
        .as_array()
        .map(|a| a.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).map(String::from).collect())
        .unwrap_or_default()
}

pub fn parse_file(path: &Path, max_lines: usize) -> Result<Session, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("打开 {} 失败：{e}", path.display()))?;
    let dec = zstd::stream::read::Decoder::new(f).map_err(|e| format!("解压 {} 失败：{e}", path.display()))?;
    let reader = BufReader::new(dec);
    let sess_dir = path.parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "dsh".to_string());
    let mut session = Session::new("dsh", sess_dir, path.display().to_string());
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
        let t = v["type"].as_str().unwrap_or("");
        let time = v["time"].as_i64();
        let d = &v["data"];
        match t {
            "session" => {
                if let Some(cwd) = v["cwd"].as_str() {
                    session.project = Some(text::basename(cwd));
                }
                if let Some(c) = v["createdAt"].as_i64() {
                    session.started_at = Some(c);
                }
                if let Some(id) = v["id"].as_str() {
                    session.id = id.to_string();
                }
                if v["version"].as_i64() != Some(4) {
                    session.push_warn(format!("会话版本 {} 未经核对，解析可能不完整", v["version"]));
                }
            }
            "model/selection" => {
                if session.model.is_none() {
                    if let Some(m) = d["model"].as_str() {
                        session.model = Some(m.to_string());
                    }
                }
            }
            "turn/start" => {
                let mut turn = Turn::new(session.turns.len());
                turn.started_at = time;
                session.turns.push(turn);
            }
            "user/message" if d["source"]["kind"].as_str() == Some("user") => {
                if session.turns.is_empty() {
                    session.turns.push(Turn::new(0));
                }
                let joined = texts_of(&d["content"]).join("\n");
                if !joined.trim().is_empty() {
                    session.turns.last_mut().unwrap().append_prompt(&joined);
                }
            }
            "assistant/message" => {
                if session.turns.is_empty() {
                    session.turns.push(Turn::new(0));
                }
                let ti = session.turns.len() - 1;
                if let Some(u) = d.get("usage") {
                    let u = usage_from(u);
                    session.turns[ti].usage.add(&u);
                }
                if let Some(items) = d["message"]["content"].as_array() {
                    for item in items {
                        match item["type"].as_str().unwrap_or("") {
                            "text" => {
                                if let Some(s) = item["text"].as_str() {
                                    session.turns[ti].append_assistant(s);
                                }
                            }
                            "tool-call" => {
                                let name = item["name"].as_str().unwrap_or("?").to_string();
                                let id = item["id"].as_str().unwrap_or("").to_string();
                                let ci = session.turns[ti].tool_calls.len();
                                session.turns[ti].tool_calls.push(ToolCall::new(name));
                                if !id.is_empty() {
                                    call_index.insert(id, (ti, ci, time.unwrap_or(0)));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "tool/result" => {
                let id = d["message"]["toolCallId"].as_str().unwrap_or("");
                let is_err = d["message"]["isError"].as_bool().unwrap_or(false);
                let detail = texts_of(&d["message"]["content"]).first().map(|s| text::truncate(s, 200));
                if let Some((ti, ci, ct)) = call_index.get(id).copied() {
                    if let Some(turn) = session.turns.get_mut(ti) {
                        if let Some(call) = turn.tool_calls.get_mut(ci) {
                            call.status = if is_err { ToolStatus::Error } else { ToolStatus::Success };
                            if is_err {
                                call.error_detail = detail;
                            }
                            if let Some(rt) = time {
                                if rt >= ct {
                                    call.duration_ms = Some((rt - ct) as u64);
                                }
                            }
                        }
                    }
                }
            }
            "turn/end" => {
                if let Some(turn) = session.turns.last_mut() {
                    turn.ended_at = time;
                    turn.outcome = match d["reason"]["kind"].as_str().unwrap_or("") {
                        "completed" => Outcome::Done,
                        "aborted" => Outcome::Abandoned,
                        "error" => Outcome::Error,
                        _ => Outcome::Unknown,
                    };
                }
            }
            _ => {}
        }
        if let Some(tm) = time {
            session.ended_at = Some(tm);
        }
    }
    if bad > 0 {
        session.push_warn(format!("{bad} 行无法解析"));
    }
    if truncated {
        session.push_warn(format!("超过 {max_lines} 行，已截断"));
    }
    session.finalize();
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zstd_bytes(lines: &[&str]) -> Vec<u8> {
        let mut enc = zstd::stream::Encoder::new(Vec::new(), 1).unwrap();
        for l in lines {
            enc.write_all(l.as_bytes()).unwrap();
            enc.write_all(b"\n").unwrap();
        }
        enc.finish().unwrap()
    }

    #[test]
    fn parses_dsh_v4() {
        let tmp = std::env::temp_dir().join(format!("pl-dsh-test-{}.jsonl.zstd", std::process::id()));
        std::fs::write(&tmp, zstd_bytes(&[
            r#"{"type":"session","version":4,"id":"s1","cwd":"/Users/x/Workspace/demo","createdAt":1000}"#,
            r#"{"type":"turn/start","seq":1,"time":1000,"data":{"turn":1}}"#,
            r#"{"type":"user/message","seq":2,"time":1001,"data":{"role":"user","content":[{"type":"text","text":"跑测试"}],"source":{"kind":"user"}}}"#,
            r#"{"type":"user/message","seq":3,"time":1002,"data":{"role":"user","content":[{"type":"text","text":"当前时间 2026"}],"source":{"kind":"time-context"}}}"#,
            r#"{"type":"assistant/message","seq":4,"time":1003,"data":{"turn":1,"step":1,"message":{"content":[{"type":"text","text":"好的"},{"type":"tool-call","id":"c1","name":"bash","arguments":"{}"}]},"usage":{"inputTokens":10,"outputTokens":5,"cacheReadTokens":2,"totalTokens":17}}}"#,
            r#"{"type":"tool/result","seq":5,"time":1500,"data":{"turn":1,"step":1,"message":{"toolCallId":"c1","isError":true,"content":[{"type":"text","text":"exit 1"}]}}}"#,
            r#"{"type":"turn/end","seq":6,"time":1501,"data":{"turn":1,"reason":{"kind":"completed"}}}"#,
        ])).unwrap();
        let s = parse_file(&tmp, 1000).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(s.project.as_deref(), Some("demo"));
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "跑测试");
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Error);
        assert_eq!(s.turns[0].tool_calls[0].duration_ms, Some(497));
        assert_eq!(s.usage.input, 10);
        assert_eq!(s.turns[0].outcome, Outcome::Done);
    }
}
