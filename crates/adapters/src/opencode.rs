//! OpenCode 适配器：~/.local/share/opencode/opencode.db（SQLite，只读）
//!
//! 本机核对到的是新 schema：`session_v2` / `session_message` / `session_part`。
//! 用户消息 `type=user` 直接带 `text`；助手文本与工具调用在 `session_part`（type=text|reasoning|tool）；
//! `idle` 消息带本轮 outcome。库中还有 account/credential 等表，本适配器只查询会话相关表。

use prompt_lens_core::adapter::{Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct OpencodeAdapter;

/// OpenCode v2 遵循 XDG_DATA_HOME（data = <XDG_DATA_HOME>/opencode）；未设置时用 $HOME/.local/share/opencode。
fn db_path_from(xdg_data_home: Option<&str>, home: Option<&str>) -> Result<PathBuf, String> {
    if let Some(xdg) = xdg_data_home {
        if !xdg.trim().is_empty() {
            return Ok(PathBuf::from(xdg).join("opencode/opencode.db"));
        }
    }
    let home = home.ok_or_else(|| "HOME 未设置".to_string())?;
    Ok(PathBuf::from(home).join(".local/share/opencode/opencode.db"))
}

fn db_path() -> Result<PathBuf, String> {
    let xdg = std::env::var("XDG_DATA_HOME").ok();
    let home = text::home_dir().map(|p| p.to_string_lossy().into_owned());
    db_path_from(xdg.as_deref(), home.as_deref())
}

/// 只读打开；若 WAL/shm 不可用则复制一份再读，避免影响正在运行的 OpenCode
fn open_ro(path: &Path) -> Result<Connection, String> {
    match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(c) => Ok(c),
        Err(e) => {
            let tmp = std::env::temp_dir().join(format!("prompt-lens-{}.db", std::process::id()));
            std::fs::copy(path, &tmp).map_err(|e2| format!("打开 {} 失败：{e}；复制副本也失败：{e2}", path.display()))?;
            for ext in ["-wal", "-shm"] {
                let src = PathBuf::from(format!("{}{ext}", path.display()));
                if src.exists() {
                    let _ = std::fs::copy(&src, PathBuf::from(format!("{}{ext}", tmp.display())));
                }
            }
            Connection::open_with_flags(&tmp, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e2| format!("打开副本失败：{e2}"))
        }
    }
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1", [name], |r| r.get::<_, i64>(0))
        .map(|n| n > 0)
        .unwrap_or(false)
}

impl Adapter for OpencodeAdapter {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn detect(&self) -> Result<DetectResult, String> {
        let p = db_path()?;
        let installed = p.is_file();
        let note = if installed {
            match open_ro(&p) {
                Ok(c) => format!("{} 个会话", count_sessions(&c).unwrap_or(0)),
                Err(e) => format!("无法打开：{e}"),
            }
        } else {
            "未找到数据库".to_string()
        };
        Ok(DetectResult { installed, roots: vec![p.display().to_string()], note: Some(note) })
    }

    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
        let p = db_path()?;
        if !p.is_file() {
            return Ok(Vec::new());
        }
        let conn = open_ro(&p)?;
        if !table_exists(&conn, "session_v2") {
            return Err("opencode.db 里没有 session_v2 表，当前 schema 不受支持（请反馈以便适配）".to_string());
        }
        let since = opts.since_ms.unwrap_or(0);
        let mut stmt = conn
            .prepare("SELECT id, directory, time_updated FROM session_v2 WHERE time_updated >= ?1 ORDER BY time_updated DESC")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            let (id, dir, updated) = row;
            let project = text::basename(&dir);
            if !prompt_lens_core::adapter::matches_project(Some(&project), opts.project_filter.as_deref()) {
                continue;
            }
            out.push(RawSession { path: p.display().to_string(), key: id, mtime_ms: Some(updated), size_bytes: 0 });
        }
        Ok(out)
    }

    fn parse(&self, raw: &RawSession, _opts: &ScanOptions) -> Result<Session, String> {
        parse_session(Path::new(&raw.path), &raw.key)
    }
}

fn count_sessions(conn: &Connection) -> Result<usize, String> {
    if !table_exists(conn, "session_v2") {
        return Ok(0);
    }
    conn.query_row("SELECT count(*) FROM session_v2", [], |r| r.get::<_, i64>(0))
        .map(|n| n as usize)
        .map_err(|e| e.to_string())
}

fn json(s: String) -> Value {
    serde_json::from_str(&s).unwrap_or(Value::Null)
}

pub fn parse_session(db: &Path, session_id: &str) -> Result<Session, String> {
    let conn = open_ro(db)?;
    let meta = conn
        .query_row(
            "SELECT directory, time_created, time_updated, tokens_input, tokens_output, tokens_cache_read, tokens_cache_write, model FROM session_v2 WHERE id=?1",
            [session_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            },
        )
        .map_err(|e| format!("读取会话 {session_id} 失败：{e}"))?;
    let mut session = Session::new("opencode", session_id, db.display().to_string());
    session.project = Some(text::basename(&meta.0));
    session.started_at = Some(meta.1);
    session.ended_at = Some(meta.2);
    let model = meta.7.as_deref().map(|s| json(s.to_string())).unwrap_or(Value::Null);
    session.model = model["id"].as_str().map(String::from).or_else(|| meta.7.clone().filter(|s| !s.is_empty() && !s.starts_with('{')));

    let mut stmt = conn
        .prepare("SELECT id, type, time_created, data FROM session_message WHERE session_id=?1 ORDER BY seq")
        .map_err(|e| e.to_string())?;
    let messages: Vec<(String, String, i64, Value)> = stmt
        .query_map([session_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|(id, t, ts, d)| (id, t, ts, json(d)))
        .collect();

    let mut parts: HashMap<String, Vec<(String, Value)>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT message_id, type, data FROM session_part WHERE session_id=?1 ORDER BY message_id, ordinal")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([session_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .map_err(|e| e.to_string())?;
        for row in rows.flatten() {
            parts.entry(row.0).or_default().push((row.1, json(row.2)));
        }
    }

    for (mid, mtype, ts, data) in &messages {
        match mtype.as_str() {
            "user" => {
                let mut turn = Turn::new(session.turns.len());
                turn.user_prompt = data["text"].as_str().unwrap_or("").to_string();
                turn.started_at = Some(*ts);
                session.turns.push(turn);
            }
            "assistant" => {
                if session.turns.is_empty() {
                    session.turns.push(Turn::new(0));
                }
                let ti = session.turns.len() - 1;
                session.turns[ti].ended_at = Some(*ts);
                let tokens = &data["tokens"];
                session.turns[ti].usage.add(&Usage {
                    input: tokens["input"].as_u64().unwrap_or(0),
                    output: tokens["output"].as_u64().unwrap_or(0),
                    cache_read: tokens["cache"]["read"].as_u64().unwrap_or(0),
                    cache_write: tokens["cache"]["write"].as_u64().unwrap_or(0),
                });
                if let Some(list) = parts.get(mid) {
                    for (ptype, pd) in list {
                        match ptype.as_str() {
                            "text" => {
                                if let Some(s) = pd["text"].as_str() {
                                    session.turns[ti].append_assistant(s);
                                }
                            }
                            "tool" => {
                                let mut call = ToolCall::new(pd["name"].as_str().unwrap_or("?"));
                                call.status = match pd["state"]["status"].as_str().unwrap_or("") {
                                    "completed" => ToolStatus::Success,
                                    "error" => ToolStatus::Error,
                                    "cancelled" => ToolStatus::Cancelled,
                                    _ => ToolStatus::Unknown,
                                };
                                if call.status == ToolStatus::Error {
                                    let detail = pd["state"]["content"]
                                        .as_array()
                                        .and_then(|a| a.iter().find_map(|c| c["text"].as_str()))
                                        .map(|s| text::truncate(s, 200));
                                    call.error_detail = detail;
                                }
                                let start = pd["state"]["time"]["start"].as_i64();
                                let end = pd["state"]["time"]["end"].as_i64();
                                if let (Some(a), Some(b)) = (start, end) {
                                    if b >= a {
                                        call.duration_ms = Some((b - a) as u64);
                                    }
                                }
                                session.turns[ti].tool_calls.push(call);
                            }
                            _ => {}
                        }
                    }
                }
                // 没有 part 表数据时退回到 message.content
                if session.turns[ti].assistant_text.is_empty() && session.turns[ti].tool_calls.is_empty() {
                    if let Some(items) = data["content"].as_array() {
                        for item in items {
                            if item["type"] == "text" {
                                if let Some(s) = item["text"].as_str() {
                                    session.turns[ti].append_assistant(s);
                                }
                            }
                        }
                    }
                }
            }
            "idle" => {
                if let Some(turn) = session.turns.last_mut() {
                    turn.outcome = match data["outcome"].as_str().unwrap_or("") {
                        "succeeded" => Outcome::Done,
                        "failed" => Outcome::Error,
                        "interrupted" => Outcome::Abandoned,
                        _ => Outcome::Unknown,
                    };
                }
            }
            _ => {}
        }
    }
    if (meta.3, meta.4, meta.5) != (0, 0, 0) {
        session.usage = Usage { input: meta.3 as u64, output: meta.4 as u64, cache_read: meta.5 as u64, cache_write: meta.6 as u64 };
    }
    session.finalize();
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_path_respects_xdg_data_home_and_home_fallback() {
        assert_eq!(
            db_path_from(Some("/x/data"), Some("/h")).unwrap(),
            PathBuf::from("/x/data/opencode/opencode.db")
        );
        assert_eq!(
            db_path_from(Some(""), Some("/h")).unwrap(),
            PathBuf::from("/h/.local/share/opencode/opencode.db")
        );
        assert_eq!(
            db_path_from(None, Some("/h")).unwrap(),
            PathBuf::from("/h/.local/share/opencode/opencode.db")
        );
        assert!(db_path_from(None, None).is_err());
    }

    #[test]
    fn parses_v2_schema() {
        let tmp = std::env::temp_dir().join(format!("pl-oc-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let c = Connection::open(&tmp).unwrap();
        c.execute_batch(
            "CREATE TABLE session_v2 (id text primary key, project_id text, directory text, model text, time_created integer, time_updated integer, tokens_input integer default 0, tokens_output integer default 0, tokens_cache_read integer default 0, tokens_cache_write integer default 0);
             CREATE TABLE session_message (id text primary key, session_id text, type text, seq integer, time_created integer, time_updated integer, data text);
             CREATE TABLE session_part (message_id text, session_id text, ordinal integer, type text, call_id text, time_created integer, time_updated integer, data text);
             INSERT INTO session_v2 VALUES ('s1','p1','/Users/x/Workspace/demo','{\"id\":\"m1\"}',1000,5000,100,50,30,0);
             INSERT INTO session_message VALUES ('m1','s1','user',1,1000,1000,'{\"text\":\"加个按钮\"}');
             INSERT INTO session_message VALUES ('m2','s1','assistant',2,2000,3000,'{\"tokens\":{\"input\":10,\"output\":5,\"cache\":{\"read\":3,\"write\":0}},\"content\":[]}');
             INSERT INTO session_part VALUES ('m2','s1',0,'text',NULL,2000,2000,'{\"type\":\"text\",\"text\":\"好的\"}');
             INSERT INTO session_part VALUES ('m2','s1',1,'tool','c1',2100,2500,'{\"type\":\"tool\",\"id\":\"c1\",\"name\":\"edit\",\"state\":{\"status\":\"error\",\"content\":[{\"type\":\"text\",\"text\":\"file not found\"}],\"time\":{\"start\":2100,\"end\":2500}}}');
             INSERT INTO session_message VALUES ('m3','s1','idle',3,3000,3000,'{\"outcome\":\"failed\"}');",
        )
        .unwrap();
        drop(c);
        let s = parse_session(&tmp, "s1").unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(s.project.as_deref(), Some("demo"));
        assert_eq!(s.model.as_deref(), Some("m1"));
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Error);
        assert_eq!(s.turns[0].tool_calls[0].duration_ms, Some(400));
        assert_eq!(s.turns[0].outcome, Outcome::Error);
        assert_eq!(s.usage.input, 100);
    }
}
