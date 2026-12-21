//! `prompt-lens suggest`：从 inbox 读最新事件，用规则快速给出 1–3 条可复制建议。

use crate::inbox::{self, InboxEvent};
use anyhow::Result;
use prompt_lens_core::review;
use prompt_lens_core::text;
use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SuggestOutput {
    pub session_id: String,
    pub source: String,
    pub project: String,
    pub ts: i64,
    pub suggestions: Vec<String>,
}

impl SuggestOutput {
    pub fn from_event(ev: &InboxEvent, suggestions: Vec<String>) -> Self {
        SuggestOutput {
            session_id: ev.session_id.clone(),
            source: ev.source.clone(),
            project: ev.project.clone(),
            ts: ev.ts,
            suggestions,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}

fn assistant_asks_question(assistant: &str) -> bool {
    let t = assistant.trim();
    if t.is_empty() {
        return false;
    }
    let last_line = t.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim_end();
    if last_line.ends_with('?') || last_line.ends_with('？') {
        return true;
    }
    t.contains("请确认")
        || t.contains("你是说")
        || t.contains("告诉我你")
        || t.contains("你指的是")
        || (t.contains("你想") && (t.contains("哪个") || t.contains("哪种")))
        || (t.contains("请问") && t.contains("还是"))
}

/// 纯函数：根据单条 inbox 事件生成 1–3 条简短建议。
pub fn build_suggestions(ev: &InboxEvent) -> Vec<String> {
    let prompt = ev.user_prompt.trim();
    let assistant = ev.assistant_text.trim();
    let prompt_chars = prompt.chars().count();
    let assistant_chars = assistant.chars().count();
    let corrections = text::correction_words(prompt);

    let mut out: Vec<String> = Vec::new();

    if !corrections.is_empty() {
        out.push(format!(
            "这轮像是在纠正上一轮（命中：{}）：把目标、约束和验收条件一次写清，例如“目标…；不要…；验收：运行 …”。",
            corrections.join("、")
        ));
    }

    if ev.tool_errors >= 2 || (ev.tool_calls >= 2 && ev.tool_errors.saturating_mul(2) >= ev.tool_calls) {
        out.push(format!(
            "工具失败 {} 次（共 {} 次调用）：先看报错原因，换更稳的工具或把步骤拆小再继续。",
            ev.tool_errors, ev.tool_calls
        ));
    }

    if assistant_asks_question(assistant) {
        out.push("模型在追问：直接补充范围、示例或优先级，能减少来回确认。".to_string());
    }

    if ev.tool_calls >= 10 {
        out.push(format!(
            "工具调用 {} 次，可能在绕圈：先让它复述假设和下一步，再分步执行。",
            ev.tool_calls
        ));
    }

    if assistant_chars >= 1200 || assistant.lines().count() >= 25 {
        out.push(format!(
            "回复偏长（约 {} 字）：下一轮要求先给结论/要点，再展开细节。",
            assistant_chars
        ));
    }

    if prompt_chars > 0
        && !text::has_acceptance(prompt)
        && (assistant_chars > 600 || !corrections.is_empty() || prompt_chars > 120)
    {
        out.push("指令缺少验收条件：补一句“完成后运行/验证…”，方便模型自检。".to_string());
    }

    if out.is_empty() {
        out.push("本轮未见明显问题；下一轮可顺手写明验收条件（如“完成后运行 cargo test”）。".to_string());
    }
    out.truncate(3);
    out
}

/// 默认文本输出：一屏内、无 markdown 表格或粗体。
pub fn format_text(out: &SuggestOutput, ev: &InboxEvent) -> String {
    let source = if out.source.is_empty() { "-" } else { out.source.as_str() };
    let project = if out.project.is_empty() { "(未知项目)".to_string() } else { text::redact_paths(&out.project) };
    let mut s = String::new();
    s.push_str(&format!("实时建议  {source}  {project}\n"));
    s.push_str(&format!(
        "会话 {}  轮 {}  工具 {}（失败 {}）\n",
        if out.session_id.is_empty() { "-" } else { out.session_id.as_str() },
        ev.turn,
        ev.tool_calls,
        ev.tool_errors
    ));
    for (i, sug) in out.suggestions.iter().enumerate() {
        s.push_str(&format!("{}. {}\n", i + 1, sug));
    }
    s
}

/// `--review` 可选路径：调用本机无头 agent；任何失败都退回规则建议。
fn model_suggestions(ev: &InboxEvent) -> Option<Vec<String>> {
    let kinds = review::detect_headless();
    let kind = *kinds.first()?;
    let prompt = format!(
        "你是 AI 编码协作顾问。根据本轮摘要给出 1-3 条简短、可立即执行的中文建议，每行一条，不要编号和 markdown。\n用户指令：{}\n模型回复：{}\n工具调用 {} 次，失败 {} 次。\n",
        text::truncate(&text::redact_paths(&ev.user_prompt), 600),
        text::truncate(&text::redact_paths(&ev.assistant_text), 600),
        ev.tool_calls,
        ev.tool_errors
    );
    let args = match kind {
        review::HeadlessKind::Claude => vec!["-p".to_string(), prompt],
        review::HeadlessKind::Codex => vec!["exec".to_string(), "--skip-git-repo-check".to_string(), prompt],
        review::HeadlessKind::Dsh => vec!["headless".to_string(), prompt],
    };
    let program = review::find_headless(kind).unwrap_or_else(|| std::path::PathBuf::from(kind.binary()));
    let raw = review::run_with_timeout(&program.to_string_lossy(), &args, 20).ok()?;
    let mut lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let t = line
            .trim()
            .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ')' || c == '-' || c == '•' || c == '*' || c.is_whitespace())
            .trim();
        if !t.is_empty() {
            lines.push(t.to_string());
            if lines.len() >= 3 {
                break;
            }
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

pub fn suggestions_for(ev: &InboxEvent, use_review: bool) -> Vec<String> {
    let rules = build_suggestions(ev);
    if !use_review {
        return rules;
    }
    model_suggestions(ev).unwrap_or(rules)
}

fn event_signature(ev: &InboxEvent) -> u64 {
    let mut h = DefaultHasher::new();
    ev.ts.hash(&mut h);
    ev.session_id.hash(&mut h);
    ev.source.hash(&mut h);
    ev.turn.hash(&mut h);
    ev.tool_calls.hash(&mut h);
    ev.tool_errors.hash(&mut h);
    ev.user_prompt.hash(&mut h);
    ev.assistant_text.hash(&mut h);
    h.finish()
}

fn emit(ev: &InboxEvent, json: bool, use_review: bool) {
    let suggestions = suggestions_for(ev, use_review);
    let out = SuggestOutput::from_event(ev, suggestions);
    if json {
        println!("{}", out.to_json());
    } else {
        print!("{}", format_text(&out, ev));
    }
    let _ = std::io::stdout().flush();
}

pub fn run_suggest(watch: bool, json: bool, use_review: bool) -> Result<()> {
    let dir = inbox::inbox_dir();
    if !watch {
        match inbox::latest_event(&dir) {
            Some(ev) => emit(&ev, json, use_review),
            None => eprintln!("inbox 里还没有事件（等 hook 写入 {} 后再运行）", dir.display()),
        }
        return Ok(());
    }

    // 轮询间隔 250ms（<= 500ms）；Ctrl-C 由系统默认处理结束
    let interval = Duration::from_millis(250);
    let mut last_sig: Option<u64> = None;
    loop {
        if let Some(ev) = inbox::latest_event(&dir) {
            let sig = event_signature(&ev);
            if last_sig != Some(sig) {
                emit(&ev, json, use_review);
                last_sig = Some(sig);
            }
        }
        std::thread::sleep(interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(prompt: &str, assistant: &str, tool_calls: u64, tool_errors: u64) -> InboxEvent {
        InboxEvent {
            ts: 123,
            session_id: "s1".to_string(),
            source: "claude-code".to_string(),
            project: "demo".to_string(),
            cwd: "~/demo".to_string(),
            turn: 2,
            user_prompt: prompt.to_string(),
            assistant_text: assistant.to_string(),
            tool_calls,
            tool_errors,
            duration_ms: Some(1000),
        }
    }

    #[test]
    fn correction_prompt_gets_acceptance_suggestion() {
        let e = ev("不对，我要的是保留旧字段", "抱歉，我改一下。", 1, 0);
        let s = build_suggestions(&e);
        assert!(!s.is_empty() && s.len() <= 3);
        assert!(s[0].contains("纠正"));
        assert!(s.iter().any(|x| x.contains("验收")));
    }

    #[test]
    fn tool_failures_and_loops_are_capped_at_three() {
        let e = ev("继续", "done", 12, 4);
        let s = build_suggestions(&e);
        assert!(s.len() <= 3 && s.len() >= 2);
        assert!(s.iter().any(|x| x.contains("工具失败 4 次")));
        assert!(s.iter().any(|x| x.contains("工具调用 12 次")));
    }

    #[test]
    fn clarification_and_long_reply() {
        let e = ev("改成 A", "你说的 A 是指哪一个？", 0, 0);
        let s = build_suggestions(&e);
        assert!(s.iter().any(|x| x.contains("模型在追问")));

        let long = "x".repeat(1300);
        let e2 = ev("请改一下", &long, 0, 0);
        let s2 = build_suggestions(&e2);
        assert!(s2.iter().any(|x| x.contains("回复偏长")));
        assert!(s2.len() <= 3);
    }

    #[test]
    fn fallback_always_gives_at_least_one_and_never_more_than_three() {
        let e = ev("hello", "hi", 0, 0);
        let s = build_suggestions(&e);
        assert_eq!(s.len(), 1);
        assert!(s[0].contains("验收"));

        let e2 = ev("不对，为什么还是不行", &format!("请确认？\n{}", "y".repeat(1300)), 12, 4);
        let s2 = build_suggestions(&e2);
        assert_eq!(s2.len(), 3);
    }

    #[test]
    fn output_json_has_stable_fields() {
        let e = ev("不对", "好的", 0, 0);
        let out = SuggestOutput::from_event(&e, build_suggestions(&e));
        let v: serde_json::Value = serde_json::from_str(&out.to_json()).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(|s| s.as_str()).collect();
        assert_eq!(keys, vec!["sessionId", "source", "project", "ts", "suggestions"]);
        assert_eq!(v["sessionId"], "s1");
        assert_eq!(v["source"], "claude-code");
        assert_eq!(v["project"], "demo");
        assert_eq!(v["ts"], 123);
        assert!(v["suggestions"].as_array().unwrap().len() >= 1);
    }

    #[test]
    fn text_output_is_plain_one_screen() {
        let e = ev("不对", "好的", 0, 0);
        let out = SuggestOutput::from_event(&e, build_suggestions(&e));
        let txt = format_text(&out, &e);
        assert!(txt.contains("实时建议"));
        assert!(txt.contains("1. "));
        assert!(!txt.contains("**"));
        assert!(!txt.contains("|---"));
    }
}
