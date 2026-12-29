//! ZCode CLI 适配器：`~/.zcode/cli/db/db.sqlite`（SQLite，只读）
//!
//! 本机核对到的 schema：`session` / `message` / `part` / `turn_usage` / `tool_usage`。
//! - `session`：`directory`（项目路径）、`parent_id`（subagent 子会话有值，默认跳过）
//! - `message.data` JSON：`role=user|assistant`；user 消息里 `semantics.kind=user_prompt`
//!   （`origin=real_user`）才是真人输入，`todo_reminder` / `background_notification` /
//!   `system_reminder` 是运行时注入，必须跳过
//! - `part.data` JSON：`type=text|reasoning|tool`；tool 带 `state.status/input/output/error/time`
//! - `turn_usage`：每个用户轮的状态（completed/error/cancelled）、tokens、耗时
//!
//! 注意：`turn_usage.tool_error_count` 在本机库里恒为 0，不可信；工具失败只从 `part`/`tool_usage` 统计。

use prompt_lens_core::adapter::{matches_project, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct ZcodeAdapter;

/// `~/.zcode/cli/db/db.sqlite`（macOS / Linux / Windows 均以 home 下的 `.zcode` 为根）
pub fn db_path_from(home: Option<&str>) -> Result<PathBuf, String> {
    let home = home.ok_or_else(|| "HOME 未设置".to_string())?;
    Ok(PathBuf::from(home).join(".zcode").join("cli").join("db").join("db.sqlite"))
}

fn db_path() -> Result<PathBuf, String> {
    let home = text::home_dir().map(|p| p.to_string_lossy().into_owned());
    db_path_from(home.as_deref())
}

/// 只读打开；若 WAL/shm 不可用则复制一份再读，避免影响正在运行的 ZCode
fn open_ro(path: &Path) -> Result<Connection, String> {
    match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(c) => Ok(c),
        Err(e) => {
            let tmp = std::env::temp_dir().join(format!("prompt-lens-zcode-{}.db", std::process::id()));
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

fn json(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or(Value::Null)
}

/// Windows 路径下 `Path::file_name` 不认反斜杠，这里同时按 `/` 与 `\` 切
fn dir_basename(dir: &str) -> String {
    let t = dir.trim_end_matches(['/', '\\']);
    t.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(t).to_string()
}

fn count_sessions(conn: &Connection) -> Result<usize, String> {
    if !table_exists(conn, "session") {
        return Ok(0);
    }
    conn.query_row("SELECT count(*) FROM session WHERE parent_id IS NULL", [], |r| r.get::<_, i64>(0))
        .map(|n| n as usize)
        .map_err(|e| e.to_string())
}

impl Adapter for ZcodeAdapter {
    fn id(&self) -> &'static str {
        "zcode"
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
        if !table_exists(&conn, "session") || !table_exists(&conn, "message") {
            return Err("zcode db.sqlite 缺少 session/message 表，当前 schema 不受支持（请反馈以便适配）".to_string());
        }
        let since = opts.since_ms.unwrap_or(0);
        let mut stmt = conn
            .prepare("SELECT id, directory, COALESCE(time_updated, time_created) FROM session WHERE parent_id IS NULL AND COALESCE(time_updated, time_created) >= ?1 ORDER BY time_updated DESC")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, i64>(2)?)))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            let (id, dir, updated) = row;
            let dir = dir.unwrap_or_default();
            let project = dir_basename(&dir);
            if !matches_project(Some(&project), opts.project_filter.as_deref()) && !matches_project(Some(&dir), opts.project_filter.as_deref()) {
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

struct TurnUsageRow {
    status: String,
    duration_ms: Option<i64>,
    started_at: Option<i64>,
    completed_at: Option<i64>,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
}

fn outcome_from_status(status: &str) -> Outcome {
    match status {
        "completed" => Outcome::Done,
        "error" => Outcome::Error,
        "cancelled" => Outcome::Abandoned,
        _ => Outcome::Unknown,
    }
}

fn tool_status(s: &str) -> ToolStatus {
    match s {
        "completed" => ToolStatus::Success,
        "error" => ToolStatus::Error,
        "cancelled" => ToolStatus::Cancelled,
        _ => ToolStatus::Unknown,
    }
}

pub fn parse_session(db: &Path, session_id: &str) -> Result<Session, String> {
    let conn = open_ro(db)?;
    let meta = conn
        .query_row(
            "SELECT directory, title, time_created, time_updated FROM session WHERE id=?1",
            [session_id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .map_err(|e| format!("读取会话 {session_id} 失败：{e}"))?;
    let mut session = Session::new("zcode", session_id, db.display().to_string());
    let dir = meta.0.unwrap_or_default();
    session.project = if dir.trim().is_empty() { None } else { Some(dir.clone()) };
    session.started_at = meta.2;
    session.ended_at = meta.3;
    let _ = meta.1; // title 不入模型

    // 消息（按 sequence 排序）
    let mut stmt = conn
        .prepare("SELECT id, data, time_created FROM message WHERE session_id=?1 ORDER BY sequence, time_created, id")
        .map_err(|e| e.to_string())?;
    let messages: Vec<(String, Value, Option<i64>)> = stmt
        .query_map([session_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<i64>>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|(id, data, ts)| (id, json(&data), ts))
        .collect();

    // part 按 message 归组
    let mut parts: HashMap<String, Vec<Value>> = HashMap::new();
    if table_exists(&conn, "part") {
        let mut stmt = conn
            .prepare("SELECT message_id, data FROM part WHERE session_id=?1 ORDER BY message_id, sequence, time_created")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([session_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))
            .map_err(|e| e.to_string())?;
        for (mid, data) in rows.flatten() {
            parts.entry(mid).or_default().push(json(&data));
        }
    }

    // turn_usage（按 user_message_id 对齐轮次结果与真实 token）
    let mut usage_rows: HashMap<String, TurnUsageRow> = HashMap::new();
    if table_exists(&conn, "turn_usage") {
        let mut stmt = conn
            .prepare("SELECT user_message_id, status, duration_ms, started_at, completed_at, input_tokens, output_tokens, cache_read_input_tokens, cache_creation_input_tokens FROM turn_usage WHERE session_id=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([session_id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    TurnUsageRow {
                        status: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        duration_ms: r.get::<_, Option<i64>>(2)?,
                        started_at: r.get::<_, Option<i64>>(3)?,
                        completed_at: r.get::<_, Option<i64>>(4)?,
                        input: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                        output: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                        cache_read: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                        cache_write: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    },
                ))
            })
            .map_err(|e| e.to_string())?;
        for (mid, u) in rows.flatten() {
            if !mid.is_empty() {
                usage_rows.insert(mid, u);
            }
        }
    }

    // 每轮标记：是否已用 turn_usage 的 token（避免再叠加 message token）
    let mut usage_from_turn: Vec<bool> = Vec::new();

    for (mid, data, ts) in &messages {
        let role = data["role"].as_str().unwrap_or("");
        match role {
            "user" => {
                // 只认真人输入：todo_reminder / background_notification / system_reminder 等运行时注入跳过
                let kind = data["semantics"]["kind"].as_str().unwrap_or("");
                let origin = data["semantics"]["origin"].as_str().unwrap_or("");
                if kind != "user_prompt" || (!origin.is_empty() && origin != "real_user") {
                    continue;
                }
                let mut texts: Vec<String> = Vec::new();
                if let Some(list) = parts.get(mid) {
                    for pd in list {
                        if pd["type"].as_str() == Some("text") {
                            if let Some(s) = pd["text"].as_str() {
                                texts.push(s.to_string());
                            }
                        }
                    }
                }
                let joined = texts.join("\n");
                if joined.trim().is_empty() {
                    continue;
                }
                let mut turn = Turn::new(session.turns.len());
                turn.user_prompt = joined.trim().to_string();
                turn.started_at = *ts;
                let tu = usage_rows.get(mid);
                if let Some(u) = tu {
                    turn.outcome = outcome_from_status(&u.status);
                    if u.started_at.is_some() {
                        turn.started_at = u.started_at;
                    }
                    if u.completed_at.is_some() {
                        turn.ended_at = u.completed_at;
                    }
                    turn.usage.add(&Usage {
                        input: u.input.max(0) as u64,
                        output: u.output.max(0) as u64,
                        cache_read: u.cache_read.max(0) as u64,
                        cache_write: u.cache_write.max(0) as u64,
                    });
                    usage_from_turn.push(true);
                } else {
                    usage_from_turn.push(false);
                }
                let _ = tu.map(|u| u.duration_ms);
                session.turns.push(turn);
            }
            "assistant" => {
                if session.turns.is_empty() {
                    session.turns.push(Turn::new(0));
                    usage_from_turn.push(false);
                }
                let ti = session.turns.len() - 1;
                if session.model.is_none() {
                    if let Some(m) = data["modelID"].as_str().or_else(|| data["model"]["modelID"].as_str()) {
                        if !m.trim().is_empty() {
                            session.model = Some(m.to_string());
                        }
                    }
                }
                if let Some(completed) = data["time"]["completed"].as_i64() {
                    session.turns[ti].ended_at = Some(match session.turns[ti].ended_at {
                        Some(e) => e.max(completed),
                        None => completed,
                    });
                } else if let Some(t) = ts {
                    session.turns[ti].ended_at = Some(*t);
                }
                if !usage_from_turn.get(ti).copied().unwrap_or(false) {
                    let tokens = &data["tokens"];
                    let u = Usage {
                        input: tokens["input"].as_u64().unwrap_or(0),
                        output: tokens["output"].as_u64().unwrap_or(0),
                        cache_read: tokens["cache"]["read"].as_u64().unwrap_or(0),
                        cache_write: tokens["cache"]["write"].as_u64().unwrap_or(0),
                    };
                    session.turns[ti].usage.add(&u);
                }
                if let Some(list) = parts.get(mid) {
                    for pd in list {
                        match pd["type"].as_str().unwrap_or("") {
                            "text" => {
                                if let Some(s) = pd["text"].as_str() {
                                    session.turns[ti].append_assistant(s);
                                }
                            }
                            "tool" => {
                                let st = &pd["state"];
                                let mut call = ToolCall::new(pd["tool"].as_str().unwrap_or("?"));
                                call.status = tool_status(st["status"].as_str().unwrap_or(""));
                                if call.status == ToolStatus::Error {
                                    let detail = st["error"]
                                        .as_str()
                                        .map(|s| s.to_string())
                                        .or_else(|| st["output"].as_str().map(|s| s.to_string()))
                                        .map(|s| text::truncate(s.trim(), 200))
                                        .filter(|s| !s.is_empty());
                                    call.error_detail = detail;
                                }
                                let start = st["time"]["start"].as_i64();
                                let end = st["time"]["end"].as_i64();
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
            }
            _ => {}
        }
    }

    // 会话总 token：turn_usage 有值的轮次已计入，其余来自 message token，直接累加 turn usage
    let mut total = Usage::default();
    for t in &session.turns {
        total.add(&t.usage);
    }
    session.usage = total;
    session.finalize();
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_path_from_home() {
        assert_eq!(
            db_path_from(Some("/h")).unwrap(),
            PathBuf::from("/h/.zcode/cli/db/db.sqlite")
        );
        assert!(db_path_from(None).is_err());
    }

    #[test]
    fn parses_zcode_schema_and_filters_injections() {
        let tmp = std::env::temp_dir().join(format!("pl-zc-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let c = Connection::open(&tmp).unwrap();
        c.execute_batch(
            "CREATE TABLE session (id text primary key, parent_id text, directory text, title text, time_created integer, time_updated integer);
             CREATE TABLE message (id text primary key, session_id text, time_created integer, data text, sequence integer);
             CREATE TABLE part (id text primary key, message_id text, session_id text, time_created integer, data text, sequence integer);
             CREATE TABLE turn_usage (session_id text, turn_id text, user_message_id text, status text, started_at integer, completed_at integer, duration_ms integer, input_tokens integer, output_tokens integer, cache_read_input_tokens integer, cache_creation_input_tokens integer);
             INSERT INTO session VALUES ('s1', NULL, 'D:\\Dev\\demo', 't', 1000, 9000);
             INSERT INTO session VALUES ('s2', 's1', 'D:\\Dev\\demo', 'sub', 1000, 2000);
             INSERT INTO message VALUES ('m1','s1',1000,'{\"role\":\"user\",\"semantics\":{\"kind\":\"user_prompt\",\"origin\":\"real_user\"}}',0);
             INSERT INTO message VALUES ('m1b','s1',1100,'{\"role\":\"user\",\"semantics\":{\"kind\":\"todo_reminder\",\"origin\":\"agent_runtime\"}}',1);
             INSERT INTO message VALUES ('m2','s1',2000,'{\"role\":\"assistant\",\"modelID\":\"GLM-5\",\"tokens\":{\"input\":10,\"output\":5,\"cache\":{\"read\":3,\"write\":0}},\"time\":{\"completed\":3000}}',2);
             INSERT INTO part VALUES ('p1','m1','s1',1000,'{\"type\":\"text\",\"text\":\"加个导出按钮\"}',0);
             INSERT INTO part VALUES ('p2','m2','s1',2000,'{\"type\":\"text\",\"text\":\"好的\"}',0);
             INSERT INTO part VALUES ('p3','m2','s1',2100,'{\"type\":\"tool\",\"callID\":\"c1\",\"tool\":\"Edit\",\"state\":{\"status\":\"error\",\"error\":\"file not found\",\"time\":{\"start\":2100,\"end\":2500}}}',1);
             INSERT INTO turn_usage VALUES ('s1','t1','m1','completed',1000,3000,2000,100,50,10,0);",
        )
        .unwrap();
        drop(c);
        let s = parse_session(&tmp, "s1").unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(s.project.as_deref(), Some("D:\\Dev\\demo"));
        assert_eq!(s.model.as_deref(), Some("GLM-5"));
        assert_eq!(s.turns.len(), 1);
        let t = &s.turns[0];
        assert_eq!(t.user_prompt, "加个导出按钮");
        assert!(t.assistant_text.contains("好的"));
        assert_eq!(t.outcome, Outcome::Done);
        assert_eq!(t.tool_calls.len(), 1);
        assert_eq!(t.tool_calls[0].name, "Edit");
        assert_eq!(t.tool_calls[0].status, ToolStatus::Error);
        assert_eq!(t.tool_calls[0].duration_ms, Some(400));
        assert_eq!(t.usage.input, 100);
        assert_eq!(t.usage.output, 50);
    }

    #[test]
    fn list_skips_subagent_sessions() {
        let tmp = std::env::temp_dir().join(format!("pl-zc-list-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let c = Connection::open(&tmp).unwrap();
        c.execute_batch(
            "CREATE TABLE session (id text primary key, parent_id text, directory text, title text, time_created integer, time_updated integer);
             CREATE TABLE message (id text primary key, session_id text, time_created integer, data text, sequence integer);
             INSERT INTO session VALUES ('s1', NULL, 'D:\\Dev\\demo', 't', 1000, 5000);
             INSERT INTO session VALUES ('s2', 's1', 'D:\\Dev\\demo', 'sub', 1000, 9000);",
        )
        .unwrap();
        drop(c);
        let conn = open_ro(&tmp).unwrap();
        assert_eq!(count_sessions(&conn).unwrap(), 1);
        let _ = std::fs::remove_file(&tmp);
    }
}
