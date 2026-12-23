//! 真实翻车案例的 golden 回归用例。
//!
//! 来源：`fixtures/wanli_woven_cloth.json`（2026-11-06 wanli-trail 会话，路径已脱敏、文本已截断）。
//! 期望是人工（LLM 预标注、待 Boss 复核）给出的标签；规则改动后应让对应测试从 `#[ignore]` 恢复并通过。

use prompt_lens_core::metrics;
use prompt_lens_core::schema::{Outcome, Session, ToolCall, ToolStatus, Turn};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/wanli_woven_cloth.json");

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

fn build_session() -> Session {
    let v: Value = serde_json::from_str(FIXTURE).expect("fixture 应为合法 JSON");
    let mut s = Session::new("generic", "wanli-woven-cloth-incident", "tests/fixtures/wanli_woven_cloth.json");
    s.project = Some("wanli-trail".to_string());
    let turns = v["turns"].as_array().expect("fixture.turns 应为数组");
    for (i, t) in turns.iter().enumerate() {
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
    s
}

#[test]
fn fixture_shape_is_well_formed() {
    let v: Value = serde_json::from_str(FIXTURE).unwrap();
    assert_eq!(v["turns"].as_array().unwrap().len(), 5);
    assert_eq!(v["expected"].as_array().unwrap().len(), 4);
    let s = build_session();
    assert_eq!(s.turns.len(), 5);
    // 路径必须是脱敏后的
    assert!(!FIXTURE.contains("/Users/"));
}

#[test]
#[ignore = "规则尚未覆盖这类真人反馈（当前检出 0/4）；改 is_rework / attribution 后取消 ignore"]
fn incident_turns_are_detected_and_attributed() {
    let mut sessions = vec![build_session()];
    let ms = metrics::analyze(&mut sessions);
    let m = &ms[0];
    let v: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut failures = Vec::new();
    for exp in v["expected"].as_array().unwrap() {
        let idx = exp["turn_index"].as_u64().unwrap() as usize;
        let want_rw = exp["is_rework"].as_bool().unwrap();
        let want_attr = exp["attribution"].as_str().unwrap_or("");
        let tm = &m.turns[idx];
        let got_attr = tm.attribution.as_ref().map(|a| a.kind.key()).unwrap_or("");
        let ok = tm.is_rework == want_rw && (!want_rw || got_attr == want_attr);
        if !ok {
            failures.push(format!(
                "turn #{idx}: 期望 rework={want_rw} attr={want_attr}，实际 rework={} attr={got_attr}",
                tm.is_rework
            ));
        }
    }
    assert!(failures.is_empty(), "golden 用例未通过：\n{}", failures.join("\n"));
}
