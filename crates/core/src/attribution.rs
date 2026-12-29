//! 返工归因（规则版）：零成本、可解释。LLM 评审可在此基础上修正。

use crate::metrics::TurnMetrics;
use crate::schema::{AttrKind, Attribution, Outcome, Turn};
use crate::text;

/// 对疑似返工轮做归因。非返工轮返回 None。
pub fn attribute(turn: &Turn, prev: Option<&Turn>, tm: &TurnMetrics, prev_tm: Option<&TurnMetrics>) -> Option<Attribution> {
    if !tm.is_rework {
        return None;
    }
    let corrections = text::correction_words(&turn.user_prompt);
    let changes = text::change_words(&turn.user_prompt);
    let pushback = text::pushback_phrases(&turn.user_prompt);
    let prior_refs = text::prior_ref_words(&turn.user_prompt);
    let prior_strong = text::prior_ref_strong(&turn.user_prompt);
    // 合并「纠正词 + 质疑/抱怨」作为返工信号（去重）
    let mut signal: Vec<String> = Vec::new();
    for w in corrections.iter().chain(pushback.iter()) {
        if !signal.contains(w) {
            signal.push(w.clone());
        }
    }

    // 1. 用户在改需求：有变更词、且没有纠正/质疑信号
    if !changes.is_empty() && signal.is_empty() {
        return Some(Attribution {
            kind: AttrKind::ScopeChange,
            confidence: 0.8,
            evidence: vec![format!("本轮含变更词：{}，未含纠正/质疑信号", changes.join("、"))],
        });
    }

    // 2. 上一轮工具半数失败 / 上一轮以 error 结束
    if let Some(p) = prev_tm {
        if p.tool_calls > 0 && p.tool_errors * 2 >= p.tool_calls {
            return Some(Attribution {
                kind: AttrKind::ToolFailure,
                confidence: 0.7,
                evidence: vec![format!("上一轮 {} 次工具调用中 {} 次失败", p.tool_calls, p.tool_errors)],
            });
        }
    }
    if let Some(p) = prev {
        if p.outcome == Outcome::Error {
            return Some(Attribution {
                kind: AttrKind::ToolFailure,
                confidence: 0.6,
                evidence: vec!["上一轮以 error 结束".to_string()],
            });
        }
    }

    // 3. 用户明确指向「此前给过的要求」→ 更可能是模型理解/执行偏差
    if !prior_refs.is_empty() && (!prior_strong.is_empty() || !signal.is_empty()) && prev.is_some() {
        return Some(Attribution {
            kind: AttrKind::ModelMisread,
            confidence: 0.65,
            evidence: vec![format!("用户指出此前已给过要求：{}", prior_refs.join("、"))],
        });
    }

    // 4. 上一轮产出被指出明显坏了/缺了 → 更可能是模型理解偏差（而不是用户没说清）
    let defects = text::defect_phrases(&turn.user_prompt);
    if !defects.is_empty() && prev.is_some() {
        return Some(Attribution {
            kind: AttrKind::ModelMisread,
            confidence: 0.55,
            evidence: vec![format!("上一轮产出被指出缺陷：{}", defects.join("、"))],
        });
    }

    // 5. 上一轮已经给了路径与验收条件，仍被纠正/质疑 → 更可能是模型理解偏差
    if let Some(p) = prev_tm {
        if !signal.is_empty() && p.has_acceptance && (p.has_path || p.has_code) {
            return Some(Attribution {
                kind: AttrKind::ModelMisread,
                confidence: 0.6,
                evidence: vec![format!("上一轮已含验收词与路径/代码，本轮仍有返工信号：{}", signal.join("、"))],
            });
        }
    }

    // 6. 上一轮指令很短或缺验收/路径 → 需求不清
    if let Some(p) = prev_tm {
        if p.prompt_chars < 50 || (!p.has_acceptance && !p.has_path) {
            let mut ev = vec![format!("上一轮指令 {} 字，验收词={}，路径={}", p.prompt_chars, p.has_acceptance, p.has_path)];
            if let Some(c) = signal.first() {
                ev.push(format!("本轮返工信号：{c}"));
            }
            return Some(Attribution { kind: AttrKind::UnclearPrompt, confidence: 0.6, evidence: ev });
        }
    }

    // 7. 兜底
    let kind = if signal.is_empty() {
        AttrKind::None
    } else if prev_tm.map(|p| p.has_acceptance).unwrap_or(false) {
        AttrKind::ModelMisread
    } else {
        AttrKind::UnclearPrompt
    };
    let confidence = if kind == AttrKind::None { 0.3 } else { 0.4 };
    let mut ev = Vec::new();
    if !signal.is_empty() {
        ev.push(format!("返工信号：{}", signal.join("、")));
    }
    if ev.is_empty() {
        ev.push("仅凭上一轮状态判定为疑似返工，证据不足".to_string());
    }
    Some(Attribution { kind, confidence, evidence: ev })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_change() {
        let prev = Turn::new(0);
        let mut cur = Turn::new(1);
        cur.user_prompt = "另外再加一个导出按钮".to_string();
        let tm = TurnMetrics {
            turn_index: 1,
            is_rework: true,
            rework_evidence: vec![],
            prompt_chars: 10,
            has_path: false,
            has_code: false,
            has_acceptance: false,
            is_large_task: false,
            assistant_chars: 0,
            tool_calls: 0,
            tool_errors: 0,
            tool_retries: 0,
            self_corrections: 0,
            asked_clarification: false,
            outcome: Outcome::Unknown,
            usage: Default::default(),
            duration_ms: None,
            attribution: None,
        };
        let a = attribute(&cur, Some(&prev), &tm, None).unwrap();
        assert_eq!(a.kind, AttrKind::ScopeChange);
    }
}
