//! 实时 inbox：插件 / hook 与 suggest 之间的共享契约。
//!
//! 根目录：`PROMPT_LENS_HOME`（非空时）否则 `$HOME/.prompt-lens`；inbox 为 `<root>/inbox/`。
//! 每行一个 JSON 对象，文件名由 sessionId 安全化而来，只追加写入。

use serde::Serialize;
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InboxEvent {
    pub ts: i64,
    pub session_id: String,
    pub source: String,
    pub project: String,
    pub cwd: String,
    pub turn: u64,
    pub user_prompt: String,
    pub assistant_text: String,
    pub tool_calls: u64,
    pub tool_errors: u64,
    pub duration_ms: Option<u64>,
}

impl Default for InboxEvent {
    fn default() -> Self {
        InboxEvent {
            ts: 0,
            session_id: String::new(),
            source: String::new(),
            project: String::new(),
            cwd: String::new(),
            turn: 0,
            user_prompt: String::new(),
            assistant_text: String::new(),
            tool_calls: 0,
            tool_errors: 0,
            duration_ms: None,
        }
    }
}

/// 纯函数：根据环境变量值与 HOME 解析数据根目录，便于测试。
pub fn resolve_root(env_value: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(v) = env_value {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(home.unwrap_or(".")).join(".prompt-lens")
}

pub fn data_root() -> PathBuf {
    let env = std::env::var("PROMPT_LENS_HOME").ok();
    let home = prompt_lens_core::text::home_dir().map(|p| p.to_string_lossy().into_owned());
    resolve_root(env.as_deref(), home.as_deref())
}

pub fn inbox_dir() -> PathBuf {
    data_root().join("inbox")
}

/// 文件名安全化：只保留 `[A-Za-z0-9._-]`，其他字符替换为 `_`。
pub fn sanitize_session_id(id: &str) -> String {
    let mut out: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        out = "unknown".to_string();
    } else if out == "." || out == ".." {
        out = out.chars().map(|_| '_').collect();
    }
    out
}

fn value_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)).or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn value_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64().or_else(|| n.as_i64().map(|i| i.max(0) as u64)).or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn field_str(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

fn field_i64(v: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| v.get(*k).and_then(value_i64))
}

fn field_u64(v: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| v.get(*k).and_then(value_u64))
}

/// 缺字段容错：从一行 JSON 解析 InboxEvent；坏行 / 非对象返回 None。
pub fn parse_event_line(line: &str) -> Option<InboxEvent> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if !v.is_object() {
        return None;
    }
    Some(InboxEvent {
        ts: field_i64(&v, &["ts"]).unwrap_or(0),
        session_id: field_str(&v, &["sessionId", "session_id"]),
        source: field_str(&v, &["source"]),
        project: field_str(&v, &["project"]),
        cwd: field_str(&v, &["cwd"]),
        turn: field_u64(&v, &["turn"]).unwrap_or(0),
        user_prompt: field_str(&v, &["userPrompt", "user_prompt"]),
        assistant_text: field_str(&v, &["assistantText", "assistant_text"]),
        tool_calls: field_u64(&v, &["toolCalls", "tool_calls"]).unwrap_or(0),
        tool_errors: field_u64(&v, &["toolErrors", "tool_errors"]).unwrap_or(0),
        duration_ms: field_u64(&v, &["durationMs", "duration_ms"]),
    })
}

pub fn read_events_file(path: &Path) -> Vec<InboxEvent> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    content.lines().filter_map(parse_event_line).collect()
}

fn file_mtime_ms(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 读取 inbox 中最新一条事件：优先 ts，ts 相同按文件 mtime，再按行序取后出现者。
pub fn latest_event(inbox_dir: &Path) -> Option<InboxEvent> {
    let rd = fs::read_dir(inbox_dir).ok()?;
    let mut best: Option<(i64, i64, InboxEvent)> = None;
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let mtime = file_mtime_ms(&path);
        for ev in read_events_file(&path) {
            let ts = ev.ts;
            let replace = match &best {
                None => true,
                Some((bts, bmtime, _)) => (ts, mtime) >= (*bts, *bmtime),
            };
            if replace {
                best = Some((ts, mtime, ev));
            }
        }
    }
    best.map(|(_, _, ev)| ev)
}

/// 追加一行事件到 `<inbox_dir>/<safe sessionId>.jsonl`。
pub fn append_event(inbox_dir: &Path, ev: &InboxEvent) -> io::Result<PathBuf> {
    fs::create_dir_all(inbox_dir)?;
    let name = format!("{}.jsonl", sanitize_session_id(&ev.session_id));
    let path = inbox_dir.join(name);
    let mut line = serde_json::to_string(ev).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    line.push('\n');
    let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
    f.write_all(line.as_bytes())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "prompt-lens-inbox-{}-{}-{}-{}",
            tag,
            std::process::id(),
            n,
            std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_keeps_safe_chars() {
        assert_eq!(sanitize_session_id("abc_123-X.y"), "abc_123-X.y");
        assert_eq!(sanitize_session_id("a/b:c d\\e"), "a_b_c_d_e");
        assert_eq!(sanitize_session_id("中文 id"), "___id");
        assert_eq!(sanitize_session_id(""), "unknown");
        assert_eq!(sanitize_session_id(".."), "__");
    }

    #[test]
    fn resolve_root_rules() {
        assert_eq!(resolve_root(Some("/tmp/pl"), Some("/home/alice")), PathBuf::from("/tmp/pl"));
        assert_eq!(resolve_root(Some(""), Some("/home/alice")), PathBuf::from("/home/alice/.prompt-lens"));
        assert_eq!(resolve_root(None, Some("/home/alice")), PathBuf::from("/home/alice/.prompt-lens"));
    }

    #[test]
    fn env_home_root_is_used() {
        let dir = temp_dir("home-env");
        let old = std::env::var("PROMPT_LENS_HOME").ok();
        std::env::set_var("PROMPT_LENS_HOME", &dir);
        assert_eq!(data_root(), dir);
        assert_eq!(inbox_dir(), dir.join("inbox"));
        match old {
            Some(v) => std::env::set_var("PROMPT_LENS_HOME", v),
            None => std::env::remove_var("PROMPT_LENS_HOME"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_tolerates_missing_fields_and_skips_bad_lines() {
        let ev = parse_event_line(r#"{"ts": 12, "sessionId": "s1", "source": "dsh"}"#).unwrap();
        assert_eq!(ev.ts, 12);
        assert_eq!(ev.session_id, "s1");
        assert_eq!(ev.source, "dsh");
        assert_eq!(ev.user_prompt, "");
        assert_eq!(ev.duration_ms, None);
        assert!(parse_event_line("not json").is_none());
        assert!(parse_event_line("[1,2]").is_none());
        assert!(parse_event_line("").is_none());
    }

    #[test]
    fn append_and_latest_roundtrip() {
        let dir = temp_dir("rt");
        let inbox = dir.join("inbox");
        let mut a = InboxEvent::default();
        a.ts = 100;
        a.session_id = "sess/one".to_string();
        a.source = "claude-code".to_string();
        a.user_prompt = "fix bug".to_string();
        let p = append_event(&inbox, &a).unwrap();
        assert_eq!(p.file_name().unwrap().to_string_lossy(), "sess_one.jsonl");

        // 追加坏行 + 缺字段行
        {
            let mut f = OpenOptions::new().append(true).open(&p).unwrap();
            writeln!(f, "{{broken").unwrap();
            writeln!(f, r#"{{"ts": 150, "sessionId": "sess/one"}}"#).unwrap();
        }

        let mut b = InboxEvent::default();
        b.ts = 200;
        b.session_id = "sess-two".to_string();
        b.source = "dsh".to_string();
        append_event(&inbox, &b).unwrap();

        let latest = latest_event(&inbox).unwrap();
        assert_eq!(latest.ts, 200);
        assert_eq!(latest.session_id, "sess-two");
        assert_eq!(latest.source, "dsh");

        let events = read_events_file(&p);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].ts, 150);
        let _ = fs::remove_dir_all(&dir);
    }
}
