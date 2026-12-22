//! hook 事件采集与 hooks 配置（init / uninstall）。

use crate::inbox::{append_event, data_root, InboxEvent};
use anyhow::{anyhow, Context, Result};
use prompt_lens_core::text;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// hook 事件读取
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookInput {
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub transcript_path: Option<String>,
    pub stop_hook_active: bool,
    pub project: Option<String>,
    pub user_prompt: Option<String>,
    pub assistant_text: Option<String>,
    pub tool_calls: Option<u64>,
    pub tool_errors: Option<u64>,
    pub duration_ms: Option<u64>,
    pub turn: Option<u64>,
}

fn opt_str(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        v.get(*k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

fn opt_u64(v: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| {
        let x = v.get(*k)?;
        match x {
            Value::Number(n) => n.as_u64().or_else(|| n.as_i64().map(|i| i.max(0) as u64)).or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        }
    })
}

/// 解析 hook stdin 的 JSON；坏 JSON / 非对象返回 None（由调用方安静退出）。
pub fn parse_hook_input(raw: &str) -> Option<HookInput> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if !v.is_object() {
        return None;
    }
    let stop_hook_active = v
        .get("stop_hook_active")
        .or_else(|| v.get("stopHookActive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(HookInput {
        session_id: opt_str(&v, &["session_id", "sessionId", "thread_id", "threadId", "conversation_id"]),
        cwd: opt_str(&v, &["cwd", "workspace"]),
        transcript_path: opt_str(&v, &["transcript_path", "transcriptPath"]),
        stop_hook_active,
        project: opt_str(&v, &["project", "project_name"]),
        user_prompt: opt_str(&v, &["userPrompt", "user_prompt", "prompt", "last_user_message"]),
        assistant_text: opt_str(&v, &["assistantText", "assistant_text", "last_assistant_message", "lastAssistantMessage"]),
        tool_calls: opt_u64(&v, &["toolCalls", "tool_calls"]),
        tool_errors: opt_u64(&v, &["toolErrors", "tool_errors"]),
        duration_ms: opt_u64(&v, &["durationMs", "duration_ms"]),
        turn: opt_u64(&v, &["turn", "turn_index", "turnIndex"]),
    })
}

fn source_and_events(source_arg: &str) -> Option<(&'static str, &'static [&'static str])> {
    match source_arg.trim().to_lowercase().as_str() {
        "claude" | "claude-code" | "claude_code" => Some(("claude-code", &["Stop", "StopFailure", "SessionEnd"])),
        "codex" => Some(("codex", &["Stop", "Interrupt", "SessionEnd"])),
        _ => None,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscriptTurn {
    pub user_prompt: String,
    pub assistant_text: String,
    pub tool_calls: u64,
    pub tool_errors: u64,
    pub duration_ms: Option<u64>,
    pub turn_count: u64,
}

#[derive(Default)]
struct TurnAcc {
    user: String,
    assistant: String,
    tool_calls: u64,
    tool_errors: u64,
    started: Option<i64>,
    ended: Option<i64>,
    explicit_duration: Option<u64>,
}

impl TurnAcc {
    fn has_content(&self) -> bool {
        !self.user.trim().is_empty()
            || !self.assistant.trim().is_empty()
            || self.tool_calls > 0
            || self.tool_errors > 0
    }
}

fn append_block(dst: &mut String, s: &str) {
    let t = s.trim();
    if t.is_empty() {
        return;
    }
    if !dst.is_empty() {
        dst.push('\n');
    }
    dst.push_str(t);
}

fn is_noise_prompt(s: &str) -> bool {
    let t = s.trim_start();
    t.is_empty()
        || t.starts_with("<environment_context>")
        || t.starts_with("<command-name>")
        || t.starts_with("<local-command")
        || t.starts_with("<system-reminder>")
        || t.starts_with("Caveat:")
}

fn value_timestamp(v: &Value) -> Option<i64> {
    match v.get("timestamp") {
        Some(Value::String(s)) => text::iso_to_ms(s),
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)),
        _ => None,
    }
}

fn content_text(content: Option<&Value>, text_types: &[&str]) -> String {
    let Some(content) = content else { return String::new() };
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    let Some(arr) = content.as_array() else { return String::new() };
    let mut parts: Vec<String> = Vec::new();
    for item in arr {
        let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
        if (text_types.contains(&ty) || (ty.is_empty() && item.get("text").map(|x| x.is_string()).unwrap_or(false)))
            && item.get("text").and_then(Value::as_str).is_some()
        {
            parts.push(item["text"].as_str().unwrap_or("").to_string());
        }
    }
    parts.join("\n")
}

fn is_tool_call_type(ptype: &str) -> bool {
    matches!(
        ptype,
        "function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call" | "computer_call" | "tool_call"
    ) || (ptype.ends_with("_call") && !ptype.ends_with("_output"))
}

fn is_tool_output_type(ptype: &str) -> bool {
    ptype.ends_with("_output") || ptype.ends_with("_call_output")
}

fn output_looks_error(output: &Value) -> bool {
    let s = if let Some(t) = output.as_str() {
        t.to_string()
    } else {
        content_text(Some(output), &["input_text", "output_text", "text"])
    };
    let lower = s.to_lowercase();
    lower.contains("error:") || lower.contains("failed with exit code") || lower.contains("exit code 1") || lower.trim_start().starts_with("error")
}

fn is_error_payload(p: &Map<String, Value>) -> bool {
    p.get("is_error").and_then(Value::as_bool) == Some(true)
        || p.get("status").and_then(Value::as_str) == Some("error")
        || p.get("error").map(|e| !e.is_null()).unwrap_or(false)
        || p.get("output").map(output_looks_error).unwrap_or(false)
}

/// 从 Claude Code jsonl 或 Codex rollout jsonl 文本中提取最后一轮。
pub fn parse_transcript(jsonl: &str) -> Option<TranscriptTurn> {
    let mut completed: Vec<TurnAcc> = Vec::new();
    let mut current: Option<TurnAcc> = None;

    fn start_new_turn(completed: &mut Vec<TurnAcc>, current: &mut Option<TurnAcc>) {
        if let Some(acc) = current.take() {
            if acc.has_content() {
                completed.push(acc);
            }
        }
    }

    for line in jsonl.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let ts = value_timestamp(&v);
        let vtype = v.get("type").and_then(Value::as_str).unwrap_or("");

        // Codex rollout: {type:"response_item"|"event_msg", payload:{...}}
        if vtype == "response_item" {
            let Some(p) = v.get("payload").and_then(Value::as_object) else { continue };
            let ptype = p.get("type").and_then(Value::as_str).unwrap_or("");
            let role = p.get("role").and_then(Value::as_str).unwrap_or("");
            if ptype == "message" {
                let txt = content_text(p.get("content"), &["input_text", "output_text", "text"]);
                if role == "user" {
                    if !is_noise_prompt(&txt) {
                        start_new_turn(&mut completed, &mut current);
                        let mut acc = TurnAcc::default();
                        acc.started = ts;
                        acc.ended = ts;
                        append_block(&mut acc.user, &txt);
                        current = Some(acc);
                    }
                } else if role == "assistant" {
                    let acc = current.get_or_insert_with(|| {
                        let mut a = TurnAcc::default();
                        a.started = ts;
                        a
                    });
                    append_block(&mut acc.assistant, &txt);
                    if ts.is_some() {
                        acc.ended = ts;
                    }
                }
            } else if is_tool_call_type(ptype) {
                let acc = current.get_or_insert_with(TurnAcc::default);
                acc.tool_calls += 1;
                if ts.is_some() {
                    acc.ended = ts;
                }
            } else if is_tool_output_type(ptype) {
                let acc = current.get_or_insert_with(TurnAcc::default);
                if is_error_payload(p) {
                    acc.tool_errors += 1;
                }
                if ts.is_some() {
                    acc.ended = ts;
                }
            }
            continue;
        }
        if vtype == "event_msg" {
            if let Some(p) = v.get("payload").and_then(Value::as_object) {
                let ptype = p.get("type").and_then(Value::as_str).unwrap_or("");
                if ptype == "task_complete" || ptype == "turn_aborted" {
                    if let Some(acc) = current.as_mut() {
                        if let Some(ms) = opt_u64(&Value::Object(p.clone()), &["duration_ms"]) {
                            acc.explicit_duration = Some(ms);
                        }
                        if ts.is_some() {
                            acc.ended = ts;
                        }
                    }
                }
            }
            continue;
        }
        if matches!(vtype, "session_meta" | "turn_context" | "world_state") {
            continue;
        }

        // Claude Code / generic: role 在 type 或 role 字段
        let role = match vtype {
            "user" | "assistant" => vtype,
            _ => v.get("role").and_then(Value::as_str).unwrap_or(""),
        };
        if role.is_empty() {
            continue;
        }
        if v.get("isMeta").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let content = v
            .get("message")
            .and_then(|m| m.get("content"))
            .or_else(|| v.get("content"))
            .unwrap_or(&Value::Null);
        if role == "user" {
            if let Some(arr) = content.as_array() {
                let mut texts: Vec<String> = Vec::new();
                for item in arr {
                    let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
                    match ty {
                        "tool_result" => {
                            if item.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
                                let acc = current.get_or_insert_with(TurnAcc::default);
                                acc.tool_errors += 1;
                                if ts.is_some() {
                                    acc.ended = ts;
                                }
                            }
                        }
                        "text" | "input_text" | "" => {
                            if let Some(s) = item.get("text").and_then(Value::as_str) {
                                texts.push(s.to_string());
                            }
                        }
                        _ => {}
                    }
                }
                let text = texts.join("\n");
                if !is_noise_prompt(&text) {
                    start_new_turn(&mut completed, &mut current);
                    let mut acc = TurnAcc::default();
                    acc.started = ts;
                    acc.ended = ts;
                    append_block(&mut acc.user, &text);
                    current = Some(acc);
                } else if let Some(acc) = current.as_mut() {
                    if ts.is_some() {
                        acc.ended = ts;
                    }
                }
            } else if let Some(s) = content.as_str() {
                if !is_noise_prompt(s) {
                    start_new_turn(&mut completed, &mut current);
                    let mut acc = TurnAcc::default();
                    acc.started = ts;
                    acc.ended = ts;
                    append_block(&mut acc.user, s);
                    current = Some(acc);
                }
            }
        } else if role == "assistant" {
            let acc = current.get_or_insert_with(|| {
                let mut a = TurnAcc::default();
                a.started = ts;
                a
            });
            if let Some(arr) = content.as_array() {
                let mut texts: Vec<String> = Vec::new();
                for item in arr {
                    let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
                    if ty == "text" || ty == "output_text" || ty == "input_text" {
                        if let Some(s) = item.get("text").and_then(Value::as_str) {
                            texts.push(s.to_string());
                        }
                    } else if ty == "tool_use" || ty == "function_call" || ty == "custom_tool_call" {
                        acc.tool_calls += 1;
                    }
                }
                let joined = texts.join("\n");
                append_block(&mut acc.assistant, &joined);
            } else if let Some(s) = content.as_str() {
                append_block(&mut acc.assistant, s);
            }
            if ts.is_some() {
                acc.ended = ts;
            }
        }
    }

    if let Some(acc) = current.take() {
        if acc.has_content() {
            completed.push(acc);
        }
    }
    let turn_count = completed.iter().filter(|a| !a.user.trim().is_empty()).count() as u64;
    let last = completed
        .into_iter()
        .rev()
        .find(|a| a.has_content())?;
    let duration_ms = last.explicit_duration.or_else(|| match (last.started, last.ended) {
        (Some(a), Some(b)) if b >= a => Some((b - a) as u64),
        _ => None,
    });
    Some(TranscriptTurn {
        user_prompt: last.user.trim().to_string(),
        assistant_text: last.assistant.trim().to_string(),
        tool_calls: last.tool_calls,
        tool_errors: last.tool_errors,
        duration_ms,
        turn_count,
    })
}

/// 纯函数：从事件 JSON 与可选 transcript 文本构造 InboxEvent；坏 JSON / 未知事件返回 None。
pub fn extract_event(
    source_arg: &str,
    event_name: &str,
    raw_input: &str,
    transcript: Option<&str>,
    now_ms: i64,
) -> Option<InboxEvent> {
    let (inbox_source, events) = source_and_events(source_arg)?;
    if !events.contains(&event_name) {
        return None;
    }
    let hi = parse_hook_input(raw_input)?;
    let _ = hi.stop_hook_active;
    let tt = transcript.and_then(parse_transcript);

    let session_id = hi
        .session_id
        .clone()
        .or_else(|| {
            hi.transcript_path.as_deref().and_then(|p| {
                Path::new(p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .filter(|s| !s.is_empty())
            })
        })
        .unwrap_or_else(|| "unknown".to_string());

    let cwd_raw = hi.cwd.clone().unwrap_or_default();
    let cwd = text::redact_paths(&cwd_raw);
    let project_raw = hi
        .project
        .clone()
        .unwrap_or_else(|| if cwd_raw.is_empty() { String::new() } else { text::basename(&cwd_raw) });
    let project = text::redact_paths(&project_raw);

    let user_prompt = hi
        .user_prompt
        .clone()
        .or_else(|| tt.as_ref().map(|t| t.user_prompt.clone()))
        .unwrap_or_default();
    let assistant_text = hi
        .assistant_text
        .clone()
        .or_else(|| tt.as_ref().map(|t| t.assistant_text.clone()))
        .unwrap_or_default();
    let tool_calls = hi.tool_calls.or_else(|| tt.as_ref().map(|t| t.tool_calls)).unwrap_or(0);
    let tool_errors = hi.tool_errors.or_else(|| tt.as_ref().map(|t| t.tool_errors)).unwrap_or(0);
    let duration_ms = hi.duration_ms.or_else(|| tt.as_ref().and_then(|t| t.duration_ms));
    let turn = hi
        .turn
        .or_else(|| tt.as_ref().map(|t| t.turn_count).filter(|n| *n > 0))
        .unwrap_or(0);

    Some(InboxEvent {
        ts: now_ms,
        session_id,
        source: inbox_source.to_string(),
        project,
        cwd,
        turn,
        user_prompt: text::redact_paths(&user_prompt),
        assistant_text: text::redact_paths(&assistant_text),
        tool_calls,
        tool_errors,
        duration_ms,
    })
}

/// Claude Code 在 Stop hook 期间才把本轮写入 transcript，实测文件会晚约 75ms 出现。
/// 有界等待 transcript 就绪，避免 Stop 事件丢失 userPrompt / turn / durationMs。
const TRANSCRIPT_WAIT_MS: u64 = 300;
const TRANSCRIPT_POLL_MS: u64 = 20;

fn read_transcript_when_ready(path: &str) -> Option<String> {
    let mut waited = 0u64;
    loop {
        if let Ok(s) = fs::read_to_string(path) {
            if !s.trim().is_empty() {
                return Some(s);
            }
        }
        if waited >= TRANSCRIPT_WAIT_MS {
            return fs::read_to_string(path).ok().filter(|s| !s.trim().is_empty());
        }
        let step = TRANSCRIPT_POLL_MS.min(TRANSCRIPT_WAIT_MS - waited);
        std::thread::sleep(std::time::Duration::from_millis(step));
        waited += step;
    }
}

/// 处理一个 hook 事件：成功写入返回 true；任何失败/未知事件都返回 false（不产生输出、不 panic）。
pub fn process_hook_with_root(source_arg: &str, event_name: &str, raw_input: &str, root: &Path) -> bool {
    let Some((_, events)) = source_and_events(source_arg) else {
        return false;
    };
    if !events.contains(&event_name) {
        return false;
    }
    let Some(hi) = parse_hook_input(raw_input) else {
        return false;
    };
    let transcript = hi.transcript_path.as_deref().and_then(read_transcript_when_ready);
    let Some(ev) = extract_event(source_arg, event_name, raw_input, transcript.as_deref(), text::now_ms()) else {
        return false;
    };
    append_event(&root.join("inbox"), &ev).is_ok()
}

/// CLI 入口：读 stdin，写 inbox；永远安静（失败也不影响宿主 CLI）。
pub fn run_hook_cli(source_arg: &str, event_name: &str) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let root = data_root();
    let _ = process_hook_with_root(source_arg, event_name, &input, &root);
}

// ---------------------------------------------------------------------------
// init / uninstall hooks 配置
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookSource {
    ClaudeCode,
    Codex,
}

impl HookSource {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "claude-code" | "claude_code" | "claude" => Some(HookSource::ClaudeCode),
            "codex" => Some(HookSource::Codex),
            _ => None,
        }
    }

    pub fn hook_arg(&self) -> &'static str {
        match self {
            HookSource::ClaudeCode => "claude",
            HookSource::Codex => "codex",
        }
    }

    pub fn default_config_path(&self, home: &Path) -> PathBuf {
        match self {
            HookSource::ClaudeCode => home.join(".claude").join("settings.json"),
            HookSource::Codex => home.join(".codex").join("hooks.json"),
        }
    }

    pub fn events(&self) -> &'static [&'static str] {
        match self {
            HookSource::ClaudeCode => &["Stop", "SessionEnd"],
            HookSource::Codex => &["Stop", "Interrupt"],
        }
    }
}

pub const COMMAND_MARKER: &str = "prompt-lens hook";

pub fn command_for(source: HookSource, event: &str) -> String {
    format!("{} {} {}", COMMAND_MARKER, source.hook_arg(), event)
}

pub fn build_hook_entry(source: HookSource, event: &str) -> Value {
    json!({
        "hooks": [
            {
                "type": "command",
                "command": command_for(source, event),
                "timeout": 10
            }
        ]
    })
}

fn contains_command(entries: &[Value], cmd: &str) -> bool {
    for entry in entries {
        if let Some(c) = entry.get("command").and_then(Value::as_str) {
            if c == cmd || c.contains(cmd) {
                return true;
            }
        }
        if let Some(hooks) = entry.get("hooks").and_then(Value::as_array) {
            for h in hooks {
                if let Some(c) = h.get("command").and_then(Value::as_str) {
                    if c == cmd || c.contains(cmd) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// 合并 prompt-lens 条目：保留其他 hooks / 顶层字段，按 command 去重。
pub fn init_config_value(doc: &mut Value, source: HookSource) -> Result<bool> {
    if !doc.is_object() {
        return Err(anyhow!("配置文件内容不是 JSON 对象"));
    }
    let obj = doc.as_object_mut().unwrap();
    let hooks_val = obj.entry("hooks".to_string()).or_insert_with(|| json!({}));
    let hooks = hooks_val
        .as_object_mut()
        .ok_or_else(|| anyhow!("配置文件里的 hooks 不是对象"))?;
    let mut changed = false;
    for event in source.events() {
        let cmd = command_for(source, event);
        let arr_val = hooks.entry((*event).to_string()).or_insert_with(|| json!([]));
        let arr = arr_val
            .as_array_mut()
            .ok_or_else(|| anyhow!("hooks.{event} 不是数组"))?;
        if contains_command(arr, &cmd) {
            continue;
        }
        arr.push(build_hook_entry(source, event));
        changed = true;
    }
    Ok(changed)
}

fn is_prompt_lens_hook(v: &Value) -> bool {
    v.get("command")
        .and_then(Value::as_str)
        .map(|c| c.contains(COMMAND_MARKER))
        .unwrap_or(false)
}

/// 只移除 command 含 `prompt-lens hook` 的条目，保留其他 hooks。
pub fn uninstall_config_value(doc: &mut Value, _source: HookSource) -> Result<bool> {
    let Some(obj) = doc.as_object_mut() else {
        return Ok(false);
    };
    let Some(hooks_val) = obj.get_mut("hooks") else {
        return Ok(false);
    };
    let Some(hooks) = hooks_val.as_object_mut() else {
        return Err(anyhow!("配置文件里的 hooks 不是对象"));
    };
    let mut changed = false;
    let mut empty_events: Vec<String> = Vec::new();
    for (event, entries_val) in hooks.iter_mut() {
        let Some(arr) = entries_val.as_array_mut() else { continue };
        let mut new_arr: Vec<Value> = Vec::new();
        let mut removed_here = false;
        for mut entry in arr.drain(..) {
            if is_prompt_lens_hook(&entry) {
                removed_here = true;
                continue;
            }
            if let Some(eobj) = entry.as_object_mut() {
                if let Some(entry_hooks) = eobj.get_mut("hooks").and_then(Value::as_array_mut) {
                    let before = entry_hooks.len();
                    entry_hooks.retain(|h| !is_prompt_lens_hook(h));
                    if entry_hooks.len() != before {
                        removed_here = true;
                    }
                    if entry_hooks.is_empty() {
                        // 这个 matcher/entry 只包含 prompt-lens 的 hook，整条移除
                        continue;
                    }
                }
            }
            new_arr.push(entry);
        }
        *arr = new_arr;
        if removed_here {
            changed = true;
            if arr.is_empty() {
                empty_events.push(event.clone());
            }
        }
    }
    for ev in empty_events {
        hooks.remove(&ev);
    }
    Ok(changed)
}

pub fn read_existing(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("读取 {} 失败", path.display())),
    }
}

fn parse_doc(old: Option<&str>, path: &Path) -> Result<Value> {
    match old {
        None => Ok(json!({})),
        Some(s) if s.trim().is_empty() => Ok(json!({})),
        Some(s) => serde_json::from_str(s).with_context(|| format!("{} 不是合法 JSON", path.display())),
    }
}

fn pretty(doc: &Value) -> Result<String> {
    let mut s = serde_json::to_string_pretty(doc)?;
    s.push('\n');
    Ok(s)
}

#[derive(Debug, Clone)]
pub struct ConfigChange {
    pub path: PathBuf,
    pub changed: bool,
    #[allow(dead_code)]
    pub old_existed: bool,
    pub diff: String,
    pub backup: Option<PathBuf>,
    pub dry_run: bool,
}

fn backup_path_for(path: &Path, stamp_ms: i64) -> PathBuf {
    let base = format!("{}.bak-{}", path.display(), stamp_ms);
    let mut cand = PathBuf::from(&base);
    let mut n = 1;
    while cand.exists() {
        cand = PathBuf::from(format!("{base}-{n}"));
        n += 1;
    }
    cand
}

fn apply_change(
    path: &Path,
    old: Option<String>,
    new_content: String,
    semantic_changed: bool,
    dry_run: bool,
    stamp_ms: i64,
) -> Result<ConfigChange> {
    let old_existed = old.is_some();
    if !semantic_changed {
        let _content = old.clone().unwrap_or(new_content);
        return Ok(ConfigChange {
            path: path.to_path_buf(),
            changed: false,
            old_existed,
            diff: String::new(),
            backup: None,
            dry_run,
        });
    }
    let old_str = old.clone().unwrap_or_default();
    let diff = unified_diff(&old_str, &new_content, &path.display().to_string());
    let mut backup = None;
    if !dry_run {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).with_context(|| format!("创建目录 {} 失败", parent.display()))?;
            }
        }
        if old_existed {
            let bp = backup_path_for(path, stamp_ms);
            fs::copy(path, &bp).with_context(|| format!("备份 {} 到 {} 失败", path.display(), bp.display()))?;
            backup = Some(bp);
        }
        fs::write(path, &new_content).with_context(|| format!("写入 {} 失败", path.display()))?;
    }
    Ok(ConfigChange {
        path: path.to_path_buf(),
        changed: true,
        old_existed,
        diff,
        backup,
        dry_run,
    })
}

pub fn init_file(path: &Path, source: HookSource, dry_run: bool) -> Result<ConfigChange> {
    init_file_at(path, source, dry_run, text::now_ms())
}

pub fn init_file_at(path: &Path, source: HookSource, dry_run: bool, stamp_ms: i64) -> Result<ConfigChange> {
    let old = read_existing(path)?;
    let mut doc = parse_doc(old.as_deref(), path)?;
    let semantic_changed = init_config_value(&mut doc, source)?;
    let new_content = if semantic_changed { pretty(&doc)? } else { old.clone().unwrap_or_default() };
    apply_change(path, old, new_content, semantic_changed, dry_run, stamp_ms)
}

pub fn uninstall_file(path: &Path, source: HookSource) -> Result<ConfigChange> {
    uninstall_file_at(path, source, text::now_ms())
}

pub fn uninstall_file_at(path: &Path, source: HookSource, stamp_ms: i64) -> Result<ConfigChange> {
    let old = read_existing(path)?;
    let Some(old_s) = old.clone() else {
        return Ok(ConfigChange {
            path: path.to_path_buf(),
            changed: false,
            old_existed: false,
            diff: String::new(),
            backup: None,
            dry_run: false,
        });
    };
    let mut doc = parse_doc(Some(&old_s), path)?;
    let semantic_changed = uninstall_config_value(&mut doc, source)?;
    if !semantic_changed {
        return Ok(ConfigChange {
            path: path.to_path_buf(),
            changed: false,
            old_existed: true,
            diff: String::new(),
            backup: None,
            dry_run: false,
        });
    }
    let new_content = pretty(&doc)?;
    apply_change(path, old, new_content, true, false, stamp_ms)
}

// ---------------------------------------------------------------------------
// 轻量 unified diff（不引入额外依赖）
// ---------------------------------------------------------------------------

fn split_lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut v: Vec<&str> = s.split('\n').collect();
    if s.ends_with('\n') {
        v.pop();
    }
    v
}

fn lcs_edits<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(char, &'a str)> {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return b.iter().map(|l| ('+', *l)).collect();
    }
    if m == 0 {
        return a.iter().map(|l| ('-', *l)).collect();
    }
    if n.saturating_mul(m) > 4_000_000 {
        let mut out: Vec<(char, &str)> = a.iter().map(|l| ('-', *l)).collect();
        out.extend(b.iter().map(|l| ('+', *l)));
        return out;
    }
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0usize, 0usize);
    let mut out = Vec::new();
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(('-', a[i]));
            i += 1;
        } else {
            out.push(('+', b[j]));
            j += 1;
        }
    }
    while i < n {
        out.push(('-', a[i]));
        i += 1;
    }
    while j < m {
        out.push(('+', b[j]));
        j += 1;
    }
    out
}

/// 生成带上下文的 unified diff。
pub fn unified_diff(old: &str, new: &str, path: &str) -> String {
    if old == new {
        return String::new();
    }
    let a = split_lines(old);
    let b = split_lines(new);
    // 先剥掉公共前后缀，减少 LCS 规模
    let mut pre = 0usize;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0usize;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let mut edits: Vec<(char, &str)> = Vec::new();
    for l in &a[..pre] {
        edits.push((' ', l));
    }
    let mid = lcs_edits(&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    edits.extend(mid);
    for l in &a[a.len() - suf..] {
        edits.push((' ', l));
    }

    let context = 3usize;
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for (idx, (tag, _)) in edits.iter().enumerate() {
        if *tag == ' ' {
            continue;
        }
        let start = idx.saturating_sub(context);
        let end = (idx + 1 + context).min(edits.len());
        if let Some(last) = hunks.last_mut() {
            if start <= last.1 {
                if end > last.1 {
                    last.1 = end;
                }
                continue;
            }
        }
        hunks.push((start, end));
    }

    let mut old_pos = Vec::with_capacity(edits.len() + 1);
    let mut new_pos = Vec::with_capacity(edits.len() + 1);
    let mut old_ln = 1usize;
    let mut new_ln = 1usize;
    for (tag, _) in &edits {
        old_pos.push(old_ln);
        new_pos.push(new_ln);
        match tag {
            ' ' => {
                old_ln += 1;
                new_ln += 1;
            }
            '-' => old_ln += 1,
            '+' => new_ln += 1,
            _ => {}
        }
    }
    old_pos.push(old_ln);
    new_pos.push(new_ln);

    let mut out = String::new();
    let label = path.trim_start_matches('/');
    if old.is_empty() {
        out.push_str("--- /dev/null\n");
    } else {
        out.push_str(&format!("--- a/{label}\n"));
    }
    out.push_str(&format!("+++ b/{label}\n"));
    for (s, e) in hunks {
        let old_count = old_pos[e] - old_pos[s];
        let new_count = new_pos[e] - new_pos[s];
        let old_start = if old_count == 0 { old_pos[s].saturating_sub(1) } else { old_pos[s] };
        let new_start = if new_count == 0 { new_pos[s].saturating_sub(1) } else { new_pos[s] };
        out.push_str(&format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"));
        for (tag, line) in &edits[s..e] {
            out.push(*tag);
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::{parse_event_line, read_events_file};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::UNIX_EPOCH;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "prompt-lens-hooks-{}-{}-{}-{}",
            tag,
            std::process::id(),
            n,
            std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn bad_json_and_unknown_event_are_ignored() {
        assert!(parse_hook_input("not json").is_none());
        assert!(parse_hook_input("[]").is_none());
        assert!(extract_event("claude", "Stop", "not json", None, 1).is_none());
        assert!(extract_event("claude", "UnknownEvent", r#"{"session_id":"s"}"#, None, 1).is_none());
        assert!(extract_event("codex", "Stop", r#"{"sessionId":"s"}"#, None, 1).is_some());
        assert!(extract_event("bogus", "Stop", r#"{"sessionId":"s"}"#, None, 1).is_none());
    }

    #[test]
    fn missing_fields_tolerated() {
        let hi = parse_hook_input(r#"{"session_id":"abc","stop_hook_active":true}"#).unwrap();
        assert_eq!(hi.session_id.as_deref(), Some("abc"));
        assert!(hi.stop_hook_active);
        assert_eq!(hi.cwd, None);
        let ev = extract_event("claude", "Stop", r#"{}"#, None, 42).unwrap();
        assert_eq!(ev.ts, 42);
        assert_eq!(ev.session_id, "unknown");
        assert_eq!(ev.source, "claude-code");
        assert_eq!(ev.tool_calls, 0);
        assert_eq!(ev.duration_ms, None);
    }

    #[test]
    fn claude_transcript_extracts_last_turn_and_redacts_paths() {
        let input = r#"{
            "session_id": "sess-1",
            "cwd": "/Users/alice/projects/demo",
            "transcript_path": "/Users/alice/.claude/projects/x/sess-1.jsonl",
            "stop_hook_active": false
        }"#;
        let transcript = r#"
{"type":"user","message":{"content":"first prompt"},"timestamp":"2026-12-21T10:00:00.000Z","cwd":"/Users/alice/projects/demo"}
{"type":"assistant","message":{"content":[{"type":"text","text":"first answer"}]},"timestamp":"2026-12-21T10:00:05.000Z"}
{"type":"user","message":{"content":"fix /Users/alice/x.rs 不对"},"timestamp":"2026-12-21T10:01:00.000Z"}
{"type":"assistant","message":{"content":[{"type":"text","text":"看一下 /Users/alice/x.rs"},{"type":"tool_use","id":"t1","name":"Read","input":{}}]},"timestamp":"2026-12-21T10:01:02.000Z"}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"boom"}]},"timestamp":"2026-12-21T10:01:03.000Z"}
{"type":"assistant","message":{"content":[{"type":"text","text":"已修复"}],"usage":{"input_tokens":1}},"timestamp":"2026-12-21T10:01:05.000Z"}
"#;
        let tt = parse_transcript(transcript).unwrap();
        assert_eq!(tt.user_prompt, "fix /Users/alice/x.rs 不对");
        assert_eq!(tt.assistant_text, "看一下 /Users/alice/x.rs\n已修复");
        assert_eq!(tt.tool_calls, 1);
        assert_eq!(tt.tool_errors, 1);
        assert_eq!(tt.turn_count, 2);
        assert_eq!(tt.duration_ms, Some(5000));

        let ev = extract_event("claude", "Stop", input, Some(transcript), 1000).unwrap();
        assert_eq!(ev.session_id, "sess-1");
        assert_eq!(ev.source, "claude-code");
        assert_eq!(ev.project, "demo");
        assert_eq!(ev.cwd, "~/projects/demo");
        assert_eq!(ev.turn, 2);
        assert_eq!(ev.tool_calls, 1);
        assert_eq!(ev.tool_errors, 1);
        assert!(ev.user_prompt.contains("~/x.rs"));
        assert!(!ev.user_prompt.contains("/Users/alice"));
        assert_eq!(ev.duration_ms, Some(5000));
        assert_eq!(ev.ts, 1000);
    }

    #[test]
    fn codex_rollout_transcript_and_direct_fields() {
        let transcript = r#"
{"timestamp":"2026-12-21T10:00:00.000Z","type":"session_meta","payload":{"cwd":"/Users/alice/work"}}
{"timestamp":"2026-12-21T10:00:01.000Z","type":"event_msg","payload":{"type":"task_started"}}
{"timestamp":"2026-12-21T10:00:02.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n<cwd>/Users/alice/work</cwd>\n</environment_context>"}]}}
{"timestamp":"2026-12-21T10:00:03.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"run the tests please"}]}}
{"timestamp":"2026-12-21T10:00:05.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Running tests now."}]}}
{"timestamp":"2026-12-21T10:00:06.000Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1"}}
{"timestamp":"2026-12-21T10:00:07.000Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":[{"type":"input_text","text":"Error: failed with exit code 1"}]}}
{"timestamp":"2026-12-21T10:00:09.000Z","type":"event_msg","payload":{"type":"task_complete","duration_ms":4200}}
"#;
        let ev = extract_event(
            "codex",
            "Stop",
            r#"{"session_id":"cx-1","cwd":"/Users/alice/work","transcript_path":"/tmp/cx-1.jsonl"}"#,
            Some(transcript),
            99,
        )
        .unwrap();
        assert_eq!(ev.session_id, "cx-1");
        assert_eq!(ev.source, "codex");
        assert_eq!(ev.project, "work");
        assert_eq!(ev.turn, 1);
        assert_eq!(ev.user_prompt, "run the tests please");
        assert_eq!(ev.assistant_text, "Running tests now.");
        assert_eq!(ev.tool_calls, 1);
        assert_eq!(ev.tool_errors, 1);
        assert_eq!(ev.duration_ms, Some(4200));

        // 事件里直接带的字段优先于 transcript
        let ev2 = extract_event(
            "claude",
            "SessionEnd",
            r#"{"sessionId":"s2","userPrompt":"hi","assistantText":"yo","toolCalls":3,"toolErrors":1,"durationMs":null}"#,
            Some(transcript),
            100,
        )
        .unwrap();
        assert_eq!(ev2.user_prompt, "hi");
        assert_eq!(ev2.assistant_text, "yo");
        assert_eq!(ev2.tool_calls, 3);
        assert_eq!(ev2.tool_errors, 1);
        assert_eq!(ev2.duration_ms, Some(4200));
    }

    #[test]
    fn process_hook_writes_silently_and_ignores_bad_input() {
        let dir = temp_dir("hook");
        // 坏 JSON 不写任何文件
        assert!(!process_hook_with_root("claude", "Stop", "{broken", &dir));
        assert!(!process_hook_with_root("claude", "Unknown", r#"{"session_id":"x"}"#, &dir));
        assert!(!dir.join("inbox").exists());

        let transcript_path = dir.join("transcript.jsonl");
        fs::write(
            &transcript_path,
            r#"{"type":"user","message":{"content":"do it"},"timestamp":"2026-12-21T10:00:00Z"}
{"type":"assistant","message":{"content":[{"type":"text","text":"done"}]},"timestamp":"2026-12-21T10:00:01Z"}
"#,
        )
        .unwrap();
        let input = format!(
            r#"{{"session_id":"a/b c","cwd":"/Users/alice/proj","transcript_path":{}}}"#,
            serde_json::to_string(&transcript_path.display().to_string()).unwrap()
        );
        assert!(process_hook_with_root("claude", "Stop", &input, &dir));
        let inbox = dir.join("inbox");
        let file = inbox.join("a_b_c.jsonl");
        assert!(file.exists());
        let ev = parse_event_line(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(ev.session_id, "a/b c");
        assert_eq!(ev.project, "proj");
        assert_eq!(ev.user_prompt, "do it");
        assert_eq!(ev.assistant_text, "done");
        // 再追加一条，保持只追加
        assert!(process_hook_with_root("claude", "Stop", &input, &dir));
        assert_eq!(read_events_file(&file).len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_event_waits_for_transcript_flush() {
        let dir = temp_dir("wait");
        let transcript_path = dir.join("late-transcript.jsonl");
        let input = format!(
            r#"{{"session_id":"late","cwd":"/Users/alice/proj","transcript_path":{},"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"done"}}"#,
            serde_json::to_string(&transcript_path.display().to_string()).unwrap()
        );
        let writer_path = transcript_path.clone();
        let handle = std::thread::spawn(move || {
            // 模拟 Claude Code：Stop hook 启动时 transcript 尚未落盘
            std::thread::sleep(std::time::Duration::from_millis(80));
            fs::write(
                &writer_path,
                r#"{"type":"user","message":{"role":"user","content":"do it"},"timestamp":"2026-12-21T10:00:00Z"}
{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"done"}]},"timestamp":"2026-12-21T10:00:00.040Z"}
"#,
            )
            .unwrap();
        });
        assert!(process_hook_with_root("claude", "Stop", &input, &dir));
        handle.join().unwrap();
        let file = dir.join("inbox").join("late.jsonl");
        let ev = parse_event_line(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(ev.session_id, "late");
        assert_eq!(ev.user_prompt, "do it");
        assert_eq!(ev.assistant_text, "done");
        assert_eq!(ev.turn, 1);
        assert_eq!(ev.duration_ms, Some(40));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_transcript_still_writes_direct_fields() {
        let dir = temp_dir("missing-tx");
        let input = format!(
            r#"{{"session_id":"no-tx","cwd":"/Users/alice/proj","transcript_path":{},"last_assistant_message":"OK"}}"#,
            serde_json::to_string(&dir.join("never.jsonl").display().to_string()).unwrap()
        );
        assert!(process_hook_with_root("claude", "Stop", &input, &dir));
        let file = dir.join("inbox").join("no-tx.jsonl");
        let ev = parse_event_line(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(ev.assistant_text, "OK");
        assert_eq!(ev.turn, 0);
        assert_eq!(ev.duration_ms, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_merges_preserves_backs_up_and_is_idempotent() {
        let dir = temp_dir("init");
        let cfg = dir.join("settings.json");
        let existing = json!({
            "theme": "custom",
            "hooks": {
                "Stop": [
                    {"hooks": [{"type": "command", "command": "orca-hook --stop", "timeout": 10}]}
                ],
                "UserPromptSubmit": [
                    {"hooks": [{"type": "command", "command": "orca-hook --prompt"}]}
                ]
            }
        });
        let old_text = format!("{}\n", serde_json::to_string_pretty(&existing).unwrap());
        fs::write(&cfg, &old_text).unwrap();

        let ch = init_file_at(&cfg, HookSource::ClaudeCode, false, 12345).unwrap();
        assert!(ch.changed);
        assert!(ch.old_existed);
        let backup = ch.backup.expect("backup should exist");
        assert!(backup.exists());
        assert!(backup.to_string_lossy().contains(".bak-12345"));
        assert_eq!(fs::read_to_string(&backup).unwrap(), old_text);
        assert!(ch.diff.contains("--- a/"));
        assert!(ch.diff.contains("+++ b/"));
        assert!(ch.diff.contains("+"));
        assert!(ch.diff.contains("prompt-lens hook claude Stop"));
        assert!(ch.diff.contains("prompt-lens hook claude SessionEnd"));

        let new_text = fs::read_to_string(&cfg).unwrap();
        let v: Value = serde_json::from_str(&new_text).unwrap();
        assert_eq!(v["theme"], "custom");
        assert_eq!(v["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"], "orca-hook --prompt");
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "orca-hook --stop");
        assert_eq!(stop[1]["hooks"][0]["command"], "prompt-lens hook claude Stop");
        let end = v["hooks"]["SessionEnd"].as_array().unwrap();
        assert_eq!(end.len(), 1);
        assert_eq!(end[0]["hooks"][0]["command"], "prompt-lens hook claude SessionEnd");
        assert_eq!(end[0]["hooks"][0]["type"], "command");

        // 幂等：第二次不产生变化、不新增备份
        let before = fs::read_to_string(&cfg).unwrap();
        let ch2 = init_file_at(&cfg, HookSource::ClaudeCode, false, 12346).unwrap();
        assert!(!ch2.changed);
        assert!(ch2.backup.is_none());
        assert!(ch2.diff.is_empty());
        assert_eq!(fs::read_to_string(&cfg).unwrap(), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_creates_missing_file_and_dry_run_does_not_write() {
        let dir = temp_dir("dry");
        let cfg = dir.join("nested").join("hooks.json");
        let ch = init_file_at(&cfg, HookSource::Codex, true, 777).unwrap();
        assert!(ch.changed);
        assert!(!ch.old_existed);
        assert!(ch.backup.is_none());
        assert!(!cfg.exists());
        assert!(ch.diff.starts_with("--- /dev/null\n+++ b/"));
        assert!(ch.diff.contains("prompt-lens hook codex Stop"));
        assert!(ch.diff.contains("prompt-lens hook codex Interrupt"));

        let ch2 = init_file_at(&cfg, HookSource::Codex, false, 778).unwrap();
        assert!(ch2.changed);
        assert!(ch2.backup.is_none());
        let v: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "prompt-lens hook codex Stop");
        assert_eq!(v["hooks"]["Interrupt"][0]["hooks"][0]["command"], "prompt-lens hook codex Interrupt");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_empty_file_and_invalid_json() {
        let dir = temp_dir("empty");
        let cfg = dir.join("settings.json");
        fs::write(&cfg, "  \n").unwrap();
        let ch = init_file_at(&cfg, HookSource::ClaudeCode, false, 10).unwrap();
        assert!(ch.changed);
        assert!(ch.backup.is_some());
        serde_json::from_str::<Value>(&fs::read_to_string(&cfg).unwrap()).unwrap();

        let bad = dir.join("bad.json");
        fs::write(&bad, "{not json").unwrap();
        assert!(init_file_at(&bad, HookSource::ClaudeCode, false, 11).is_err());
        assert_eq!(fs::read_to_string(&bad).unwrap(), "{not json");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_removes_only_prompt_lens_and_is_idempotent() {
        let dir = temp_dir("uninstall");
        let cfg = dir.join("hooks.json");
        let existing = json!({
            "hooks": {
                "Stop": [
                    {"hooks": [{"type": "command", "command": "orca-hook --stop"}]},
                    {"hooks": [
                        {"type": "command", "command": "prompt-lens hook codex Stop", "timeout": 10},
                        {"type": "command", "command": "keep-me"}
                    ]},
                    {"hooks": [{"type": "command", "command": "/usr/local/bin/prompt-lens hook codex Stop"}]}
                ],
                "SessionStart": [
                    {"hooks": [{"type": "command", "command": "orca-hook --start"}]}
                ],
                "Interrupt": [
                    {"hooks": [{"type": "command", "command": "prompt-lens hook codex Interrupt"}]}
                ]
            },
            "other": true
        });
        let old_text = format!("{}\n", serde_json::to_string_pretty(&existing).unwrap());
        fs::write(&cfg, &old_text).unwrap();

        let ch = uninstall_file_at(&cfg, HookSource::Codex, 555).unwrap();
        assert!(ch.changed);
        let backup = ch.backup.expect("backup");
        assert!(backup.exists());
        assert_eq!(fs::read_to_string(&backup).unwrap(), old_text);
        assert!(ch.diff.contains("-"));
        assert!(ch.diff.contains("prompt-lens hook codex Stop"));

        let v: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["other"], true);
        assert_eq!(v["hooks"]["SessionStart"][0]["hooks"][0]["command"], "orca-hook --start");
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "orca-hook --stop");
        assert_eq!(stop[1]["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(stop[1]["hooks"][0]["command"], "keep-me");
        assert!(v["hooks"].get("Interrupt").is_none());

        // 幂等
        let before = fs::read_to_string(&cfg).unwrap();
        let ch2 = uninstall_file_at(&cfg, HookSource::Codex, 556).unwrap();
        assert!(!ch2.changed);
        assert!(ch2.backup.is_none());
        assert_eq!(fs::read_to_string(&cfg).unwrap(), before);

        // 缺失文件不创建
        let missing = dir.join("missing.json");
        let ch3 = uninstall_file(&missing, HookSource::ClaudeCode).unwrap();
        assert!(!ch3.changed);
        assert!(!missing.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unified_diff_is_minimal_with_context() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nb\nc\nd\ne\nf\nG\nh\n";
        let d = unified_diff(old, new, "x.json");
        assert!(d.starts_with("--- a/x.json\n+++ b/x.json\n"));
        assert!(d.contains("@@ -4,5 +4,5 @@"));
        assert!(d.contains("-g\n"));
        assert!(d.contains("+G\n"));
        assert!(!d.contains("-a\n"));
        assert_eq!(unified_diff(old, old, "x.json"), "");
    }
}
