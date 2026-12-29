//! 确定性指标：纯函数，不依赖任何 adapter。

use crate::attribution;
use crate::schema::{AttrKind, Outcome, Session, ToolStatus, Turn, Usage};
use crate::text;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct TurnMetrics {
    pub turn_index: usize,
    pub is_rework: bool,
    pub rework_evidence: Vec<String>,
    pub prompt_chars: usize,
    pub has_path: bool,
    pub has_code: bool,
    pub has_acceptance: bool,
    pub is_large_task: bool,
    pub assistant_chars: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tool_retries: usize,
    pub self_corrections: usize,
    pub asked_clarification: bool,
    pub outcome: Outcome,
    pub usage: Usage,
    pub duration_ms: Option<u64>,
    pub attribution: Option<crate::schema::Attribution>,
}

#[derive(Debug, Clone)]
pub struct SessionMetrics {
    pub session_id: String,
    pub source: String,
    pub project: Option<String>,
    pub model: Option<String>,
    pub started_at: Option<i64>,
    pub duration_ms: Option<u64>,
    pub turns: Vec<TurnMetrics>,
    pub usage: Usage,
}

impl SessionMetrics {
    pub fn turn_count(&self) -> usize {
        self.turns.len()
    }
    pub fn rework_count(&self) -> usize {
        self.turns.iter().filter(|t| t.is_rework).count()
    }
    pub fn tool_calls(&self) -> usize {
        self.turns.iter().map(|t| t.tool_calls).sum()
    }
    pub fn tool_errors(&self) -> usize {
        self.turns.iter().map(|t| t.tool_errors).sum()
    }
    pub fn attr_count(&self, kind: AttrKind) -> usize {
        self.turns.iter().filter(|t| t.attribution.as_ref().map(|a| a.kind) == Some(kind)).count()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ToolStat {
    pub name: String,
    pub calls: usize,
    pub errors: usize,
}

#[derive(Debug, Clone)]
pub struct AttributionCount {
    pub kind: AttrKind,
    pub count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Aggregate {
    pub sessions: usize,
    pub turns: usize,
    pub rework: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tool_retries: usize,
    pub abandoned: usize,
    pub errored: usize,
    pub asked_clarification: usize,
    pub self_corrections: usize,
    pub usage: Usage,
    pub attribution: Vec<AttributionCount>,
    pub tools: Vec<ToolStat>,
}

impl Aggregate {
    pub fn rework_rate(&self) -> f64 {
        if self.turns == 0 { 0.0 } else { self.rework as f64 / self.turns as f64 }
    }
    pub fn tool_error_rate(&self) -> f64 {
        if self.tool_calls == 0 { 0.0 } else { self.tool_errors as f64 / self.tool_calls as f64 }
    }
    pub fn attr_count(&self, kind: AttrKind) -> usize {
        self.attribution.iter().find(|a| a.kind == kind).map(|a| a.count).unwrap_or(0)
    }
}

/// 疑似返工判定
pub fn is_rework(turn: &Turn, prev: Option<&Turn>) -> (bool, Vec<String>) {
    let mut evidence = Vec::new();
    let chars = turn.user_prompt.chars().count();
    let corrections = text::correction_words(&turn.user_prompt);
    let pushback = text::pushback_phrases(&turn.user_prompt);
    let prior_refs = text::prior_ref_words(&turn.user_prompt);
    let prior_strong = text::prior_ref_strong(&turn.user_prompt);
    let parity = text::parity_words(&turn.user_prompt);
    // 寒暄 / "继续" 不算返工
    if text::is_greeting(&turn.user_prompt) {
        return (false, evidence);
    }
    if prev.is_some() && chars < 200 && !corrections.is_empty() {
        evidence.push(format!("纠正词：{}", corrections.join("、")));
    }
    if prev.is_some() && !pushback.is_empty() {
        evidence.push(format!("返工信号：{}", pushback.join("、")));
    }
    // 强指向单独成立；弱指向（我之前/我刚才/我给你）必须配合纠正或抱怨信号，避免把普通长提案误判成返工
    if prev.is_some() && !prior_refs.is_empty() && (!prior_strong.is_empty() || !corrections.is_empty() || !pushback.is_empty()) {
        evidence.push(format!("指向此前要求：{}", prior_refs.join("、")));
    }
    if prev.is_some() && !parity.is_empty() {
        evidence.push(format!("对等性追加：{}", parity.join("、")));
    }
    if let Some(p) = prev {
        let calls = p.tool_calls.len();
        let errs = p.tool_errors();
        if p.outcome == Outcome::Error || (calls > 0 && errs * 2 >= calls) {
            // 上一轮出错后，用户要么重申任务，要么换说法；纯寒暄已在上面排除
            if !evidence.is_empty() || chars >= 10 || similar(&p.user_prompt, &turn.user_prompt) {
                evidence.push(format!("上一轮出错或工具半数失败（{errs}/{calls}），用户再次发起"));
            }
        }
        let prev_tm = turn_metrics(p, None);
        if prev_tm.asked_clarification && chars < 30 && !text::is_greeting(&p.user_prompt) {
            evidence.push("上一轮模型在追问，本轮用户只回了很短一句".to_string());
        }
    }
    (!evidence.is_empty(), evidence)
}

/// 两段文本是否在说同一件事：共享 2 个以上 4 字片段，或一方包含另一方
fn similar(a: &str, b: &str) -> bool {
    if a.trim().is_empty() || b.trim().is_empty() {
        return false;
    }
    if a.contains(b.trim()) || b.contains(a.trim()) {
        return true;
    }
    let grams = |s: &str| -> std::collections::HashSet<String> {
        let c: Vec<char> = s.chars().collect();
        c.windows(4).map(|w| w.iter().collect::<String>()).filter(|g| !g.trim().is_empty()).collect()
    };
    let (ga, gb) = (grams(a), grams(b));
    ga.intersection(&gb).count() >= 2
}

pub fn tool_retries(calls: &[crate::schema::ToolCall]) -> usize {
    let mut n = 0;
    for pair in calls.windows(2) {
        if pair[0].name == pair[1].name && pair[0].status == ToolStatus::Error {
            n += 1;
        }
    }
    n
}

pub fn turn_metrics(turn: &Turn, prev: Option<&Turn>) -> TurnMetrics {
    let (is_rework, rework_evidence) = is_rework(turn, prev);
    let prompt = &turn.user_prompt;
    TurnMetrics {
        turn_index: turn.index,
        is_rework,
        rework_evidence,
        prompt_chars: prompt.chars().count(),
        has_path: text::has_path_ref(prompt),
        has_code: text::has_code(prompt),
        has_acceptance: text::has_acceptance(prompt),
        is_large_task: text::is_large_task(prompt),
        assistant_chars: turn.assistant_text.chars().count(),
        tool_calls: turn.tool_calls.len(),
        tool_errors: turn.tool_errors(),
        tool_retries: tool_retries(&turn.tool_calls),
        self_corrections: text::self_corrections(&turn.assistant_text),
        asked_clarification: turn.tool_calls.is_empty()
            && (turn.assistant_text.trim_end().ends_with('?') || turn.assistant_text.trim_end().ends_with('？')),
        outcome: turn.outcome,
        usage: turn.usage.clone(),
        duration_ms: turn.duration_ms(),
        attribution: turn.attribution.clone(),
    }
}

/// 对会话做分析并回填规则归因（会修改 sessions 中的 turn.attribution）
pub fn analyze(sessions: &mut [Session]) -> Vec<SessionMetrics> {
    sessions.iter_mut().for_each(|s| s.finalize());
    let mut out = Vec::with_capacity(sessions.len());
    for s in sessions.iter_mut() {
        let mut turns = Vec::with_capacity(s.turns.len());
        for i in 0..s.turns.len() {
            let prev = if i > 0 { Some(&s.turns[i - 1]) } else { None };
            let tm = turn_metrics(&s.turns[i], prev);
            let prev_tm = if i > 0 { Some(turn_metrics(&s.turns[i - 1], None)) } else { None };
            s.turns[i].attribution = attribution::attribute(&s.turns[i], prev, &tm, prev_tm.as_ref());
            let mut tm = tm;
            tm.attribution = s.turns[i].attribution.clone();
            turns.push(tm);
        }
        out.push(SessionMetrics {
            session_id: s.id.clone(),
            source: s.source.clone(),
            project: s.project.clone(),
            model: s.model.clone(),
            started_at: s.started_at,
            duration_ms: s.duration_ms(),
            usage: s.usage.clone(),
            turns,
        });
    }
    out
}

/// 不改 sessions，只重算指标（用于已有归因的会话）
pub fn recompute(sessions: &[Session]) -> Vec<SessionMetrics> {
    sessions
        .iter()
        .map(|s| SessionMetrics {
            session_id: s.id.clone(),
            source: s.source.clone(),
            project: s.project.clone(),
            model: s.model.clone(),
            started_at: s.started_at,
            duration_ms: s.duration_ms(),
            usage: s.usage.clone(),
            turns: s.turns.iter().enumerate().map(|(i, t)| turn_metrics(t, if i > 0 { Some(&s.turns[i - 1]) } else { None })).collect(),
        })
        .collect()
}

pub fn aggregate(sessions: &[Session], metrics: &[SessionMetrics]) -> Aggregate {
    let mut agg = Aggregate::default();
    agg.sessions = sessions.len();
    let mut tools: BTreeMap<String, ToolStat> = BTreeMap::new();
    let mut attrs: BTreeMap<AttrKind, usize> = BTreeMap::new();
    for m in metrics {
        agg.turns += m.turn_count();
        agg.rework += m.rework_count();
        agg.tool_calls += m.tool_calls();
        agg.tool_errors += m.tool_errors();
        agg.usage.add(&m.usage);
        for t in &m.turns {
            agg.tool_retries += t.tool_retries;
            agg.self_corrections += t.self_corrections;
            if t.asked_clarification {
                agg.asked_clarification += 1;
            }
            match t.outcome {
                Outcome::Abandoned => agg.abandoned += 1,
                Outcome::Error => agg.errored += 1,
                _ => {}
            }
        }
    }
    for s in sessions {
        for t in &s.turns {
            for c in &t.tool_calls {
                let e = tools.entry(c.name.clone()).or_default();
                e.name = c.name.clone();
                e.calls += 1;
                if c.status == ToolStatus::Error {
                    e.errors += 1;
                }
            }
        }
    }
    for m in metrics {
        for t in &m.turns {
            if let Some(a) = &t.attribution {
                *attrs.entry(a.kind).or_default() += 1;
            }
        }
    }
    agg.tools = tools.into_values().collect();
    agg.tools.sort_by(|a, b| b.errors.cmp(&a.errors).then(b.calls.cmp(&a.calls)));
    agg.attribution = AttrKind::ALL.iter().filter_map(|k| attrs.get(k).map(|c| AttributionCount { kind: *k, count: *c })).collect();
    agg
}

#[derive(Debug, Clone)]
pub struct ProjectRow {
    pub project: String,
    pub sessions: usize,
    pub turns: usize,
    pub rework: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub usage: Usage,
    pub main_attribution: Option<AttrKind>,
}

impl ProjectRow {
    pub fn rework_rate(&self) -> f64 {
        if self.turns == 0 { 0.0 } else { self.rework as f64 / self.turns as f64 }
    }
    pub fn tool_error_rate(&self) -> f64 {
        if self.tool_calls == 0 { 0.0 } else { self.tool_errors as f64 / self.tool_calls as f64 }
    }
}

pub fn by_project(sessions: &[Session], metrics: &[SessionMetrics]) -> Vec<ProjectRow> {
    let mut map: BTreeMap<String, (ProjectRow, BTreeMap<AttrKind, usize>)> = BTreeMap::new();
    for (s, m) in sessions.iter().zip(metrics) {
        let key = s.project.clone().unwrap_or_else(|| "(未知项目)".to_string());
        let entry = map.entry(key.clone()).or_insert_with(|| {
            (ProjectRow { project: key.clone(), sessions: 0, turns: 0, rework: 0, tool_calls: 0, tool_errors: 0, usage: Usage::default(), main_attribution: None }, BTreeMap::new())
        });
        let row = &mut entry.0;
        row.sessions += 1;
        row.turns += m.turn_count();
        row.rework += m.rework_count();
        row.tool_calls += m.tool_calls();
        row.tool_errors += m.tool_errors();
        row.usage.add(&m.usage);
        for t in &m.turns {
            if let Some(a) = &t.attribution {
                if a.kind != AttrKind::None {
                    *entry.1.entry(a.kind).or_default() += 1;
                }
            }
        }
    }
    let mut rows: Vec<ProjectRow> = map
        .into_values()
        .map(|(mut row, attrs)| {
            row.main_attribution = attrs.into_iter().max_by_key(|(_, c)| *c).map(|(k, _)| k);
            row
        })
        .collect();
    rows.sort_by(|a, b| b.rework.cmp(&a.rework).then(b.turns.cmp(&a.turns)));
    rows
}

#[derive(Debug, Clone)]
pub struct SourceRow {
    pub source: String,
    pub sessions: usize,
    pub turns: usize,
    pub rework: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub usage: Usage,
}

pub fn by_source(sessions: &[Session], metrics: &[SessionMetrics]) -> Vec<SourceRow> {
    let mut map: BTreeMap<String, SourceRow> = BTreeMap::new();
    for (s, m) in sessions.iter().zip(metrics) {
        let e = map.entry(s.source.clone()).or_insert(SourceRow { source: s.source.clone(), sessions: 0, turns: 0, rework: 0, tool_calls: 0, tool_errors: 0, usage: Usage::default() });
        e.sessions += 1;
        e.turns += m.turn_count();
        e.rework += m.rework_count();
        e.tool_calls += m.tool_calls();
        e.tool_errors += m.tool_errors();
        e.usage.add(&m.usage);
    }
    map.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(prompt: &str, status: ToolStatus) -> Turn {
        let mut t = Turn::new(0);
        t.user_prompt = prompt.to_string();
        let mut c = crate::schema::ToolCall::new("bash");
        c.status = status;
        t.tool_calls.push(c);
        t
    }

    #[test]
    fn detects_rework_after_tool_failure() {
        let prev = turn("跑一下测试", ToolStatus::Error);
        let cur = turn("再来一次", ToolStatus::Success);
        let (is_rework, _) = is_rework(&cur, Some(&prev));
        assert!(is_rework);
    }

    #[test]
    fn first_turn_not_rework() {
        let t = turn("不对", ToolStatus::Success);
        assert!(!is_rework(&t, None).0);
    }
}
