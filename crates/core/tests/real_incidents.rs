//! 第二批真实返工案例的 golden 用例（Claude Code / Codex）。
//!
//! 来源：`fixtures/claude_agent_meter_deck.json`、`fixtures/codex_gowherer_web.json`
//! （路径已脱敏、文本截断）。期望标签来自人工阅读 + LLM 预标注；规则改动后应保持通过。

use prompt_lens_core::metrics;
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn};
use serde_json::Value;

const CLAUDE_FIXTURE: &str = include_str!("fixtures/claude_agent_meter_deck.json");
const CODEX_FIXTURE: &str = include_str!("fixtures/codex_gowherer_web.json");

fn tool_status(s: &str) -> ToolStatus {
    match s {
        "success" => ToolStatus::Success,
        "error" => ToolStatus::Error,
        "cancelled" => ToolStatus::Cancelled,
        _ => ToolStatus::Unknown,
    }
}

fn outcome(s: &str) -> Outcome {
    match s {
        "done" => Outcome::Done,
        "abandoned" => Outcome::Abandoned,
        "error" => Outcome::Error,
        _ => Outcome::Unknown,
    }
}

fn build_session(text: &str) -> (Session, Value) {
    let v: Value = serde_json::from_str(text).expect("fixture 应为合法 JSON");
    let mut s = Session::new("generic", v["origin"]["session_id"].as_str().unwrap_or("case"), "tests/fixtures");
    s.project = v["origin"]["project"].as_str().map(String::from);
    for (i, t) in v["turns"].as_array().expect("fixture.turns").iter().enumerate() {
        let mut turn = Turn::new(i);
        turn.user_prompt = t["user_prompt"].as_str().unwrap_or_default().to_string();
        turn.assistant_text = t["assistant_text"].as_str().unwrap_or_default().to_string();
        turn.outcome = outcome(t["outcome"].as_str().unwrap_or("unknown"));
        if let Some(calls) = t["tool_calls"].as_array() {
            for c in calls {
                let mut tc = ToolCall::new(c["name"].as_str().unwrap_or("tool"));
                tc.status = tool_status(c["status"].as_str().unwrap_or("unknown"));
                turn.tool_calls.push(tc);
            }
        }
        s.turns.push(turn);
    }
    (s, v)
}

fn assert_expected(text: &str, name: &str) {
    let (session, v) = build_session(text);
    let mut sessions = vec![session];
    let ms = metrics::analyze(&mut sessions);
    let m = &ms[0];
    let mut failures = Vec::new();
    for exp in v["expected"].as_array().expect("expected") {
        let idx = exp["turn_index"].as_u64().unwrap() as usize;
        let want_rw = exp["is_rework"].as_bool().unwrap();
        let want_attr = exp["attribution"].as_str().unwrap_or("");
        let Some(tm) = m.turns.get(idx) else {
            failures.push(format!("turn #{idx}: 没有这一轮（只有 {} 轮）", m.turns.len()));
            continue;
        };
        let got_attr = tm.attribution.as_ref().map(|a| a.kind.key()).unwrap_or("");
        if tm.is_rework != want_rw || (want_rw && !want_attr.is_empty() && got_attr != want_attr) {
            failures.push(format!(
                "turn #{idx}: 期望 rework={want_rw} attr={want_attr}，实际 rework={} attr={got_attr}",
                tm.is_rework
            ));
        }
    }
    assert!(failures.is_empty(), "{name} golden 未通过：\n{}", failures.join("\n"));
}

#[test]
fn fixtures_are_redacted_and_shaped() {
    for (text, n_turns) in [(CLAUDE_FIXTURE, 7), (CODEX_FIXTURE, 11)] {
        assert!(!text.contains("/Users/"), "fixture 不应含未脱敏绝对路径");
        let (s, _) = build_session(text);
        assert_eq!(s.turns.len(), n_turns);
    }
}

#[test]
fn claude_code_stats_bug_report_is_rework() {
    assert_expected(CLAUDE_FIXTURE, "claude_agent_meter_deck");
}

#[test]
fn codex_mojibake_complaint_is_rework() {
    assert_expected(CODEX_FIXTURE, "codex_gowherer_web");
}
