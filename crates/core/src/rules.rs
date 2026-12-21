//! 规则提炼与导出：纯函数，不调用模型。基于确定性指标 + 已有评审缓存生成可粘贴规则。

use crate::metrics::{self, SessionMetrics};
use crate::schema::{AttrKind, Session};
use crate::text;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const MAX_RULES: usize = 12;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Rule {
    pub text: String,
    /// agents | claude | dsh | all
    pub format: String,
    /// metrics | review-cache
    pub source: String,
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RulesReport {
    pub generated_at: String,
    pub rules: Vec<Rule>,
}

impl RulesReport {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }
}

/// 从扫描结果与评审缓存生成规则报告（generatedAt 使用当前时间）。
pub fn build(sessions: &[Session], metrics: &[SessionMetrics], cached_rules: &[String]) -> RulesReport {
    RulesReport {
        generated_at: text::fmt_datetime(text::now_ms()),
        rules: generate(sessions, metrics, cached_rules, MAX_RULES),
    }
}

/// 纯函数版：给定输入与上限生成去重、排序后的规则列表。
pub fn generate(sessions: &[Session], metrics: &[SessionMetrics], cached_rules: &[String], limit: usize) -> Vec<Rule> {
    if limit == 0 {
        return Vec::new();
    }
    let agg = metrics::aggregate(sessions, metrics);
    let projects = metrics::by_project(sessions, metrics);
    let total_rework = agg.rework.max(1);

    // key = 归一化规则文本，value = (score, rule)；同文本合并证据去重
    let mut by_key: BTreeMap<String, (i64, Rule)> = BTreeMap::new();
    let mut add = |score: i64, text: String, format: &str, source: &str, evidence: String| {
        let key = normalize(&text);
        if key.is_empty() {
            return;
        }
        if let Some((old_score, rule)) = by_key.get_mut(&key) {
            *old_score = (*old_score).max(score);
            if !rule.evidence.contains(&evidence) {
                if !rule.evidence.is_empty() {
                    rule.evidence.push_str("；");
                }
                rule.evidence.push_str(&evidence);
            }
            return;
        }
        by_key.insert(
            key,
            (
                score,
                Rule { text: text.trim().to_string(), format: format.to_string(), source: source.to_string(), evidence },
            ),
        );
    };

    // 1. 规则归因（需求不清 / 模型理解偏差 / 工具失败）
    let unclear = attr_summary(metrics, AttrKind::UnclearPrompt, total_rework);
    if unclear.count > 0 {
        add(
            unclear.count as i64 * 100,
            "需求不清导致的返工最多：指令开头写清目标、相关文件路径和验收条件（做到什么算完成），并注明不要改动的范围。".to_string(),
            "all",
            "metrics",
            unclear.evidence.clone(),
        );
    }
    let misread = attr_summary(metrics, AttrKind::ModelMisread, total_rework);
    if misread.count > 0 {
        add(
            misread.count as i64 * 90,
            "指令清楚仍出现理解偏差时：补充输入/输出样例和「不要做的事」，把大任务拆成可单独验收的小步骤。".to_string(),
            "all",
            "metrics",
            misread.evidence.clone(),
        );
    }
    let tool_attr = attr_summary(metrics, AttrKind::ToolFailure, total_rework);
    if tool_attr.count > 0 {
        add(
            tool_attr.count as i64 * 85,
            "工具失败引发的返工：失败的步骤先单独跑通或换更稳的工具，再把结果交回模型继续。".to_string(),
            "all",
            "metrics",
            tool_attr.evidence.clone(),
        );
    }

    // 2. 高失败工具（按失败次数/失败率）
    for t in agg.tools.iter().filter(|t| t.errors > 0).take(3) {
        let rate = if t.calls == 0 { 0.0 } else { t.errors as f64 / t.calls as f64 };
        if t.errors < 2 && rate < 0.3 {
            continue;
        }
        let score = t.errors as i64 * 40 + (rate * 20.0) as i64;
        add(
            score,
            format!(
                "工具「{}」失败较多（{}/{}）：失败后先单独跑通该步骤或换更稳的工具，再让模型继续，并记录常见错误。",
                t.name, t.errors, t.calls
            ),
            "all",
            "metrics",
            format!("工具「{}」失败 {}/{} 次（{:.0}%）", t.name, t.errors, t.calls, rate * 100.0),
        );
    }

    // 3. 重复纠正模式：同一纠正词在多轮疑似返工中反复出现
    let mut correction_counts: BTreeMap<String, (usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for (s, m) in sessions.iter().zip(metrics.iter()) {
        let project = s.project.clone().unwrap_or_else(|| "(未知项目)".to_string());
        for tm in &m.turns {
            if !tm.is_rework {
                continue;
            }
            let Some(turn) = s.turns.get(tm.turn_index) else { continue };
            for w in text::correction_words(&turn.user_prompt) {
                let entry = correction_counts.entry(w).or_default();
                entry.0 += 1;
                *entry.1.entry(project.clone()).or_default() += 1;
            }
        }
    }
    let mut corrections: Vec<(String, usize, BTreeMap<String, usize>)> =
        correction_counts.into_iter().map(|(w, (n, p))| (w, n, p)).collect();
    corrections.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (word, count, projs) in corrections.into_iter().filter(|(_, n, _)| *n >= 2).take(2) {
        add(
            count as i64 * 40 + 10,
            format!("用户多次用「{}」表示结果不符合预期：交付前先自检并说明验证结果，不要只改表面或急着结束。", word),
            "all",
            "metrics",
            format!(
                "纠正词「{}」在 {} 轮疑似返工中出现；{}",
                word,
                count,
                project_list(&projs, 3)
            ),
        );
    }

    // 4. 模型追问 / 自我纠正 / 返工集中项目
    if agg.asked_clarification > 0 {
        add(
            agg.asked_clarification as i64 * 20 + 5,
            "模型追问前先给出当前假设和可先做的部分；回复追问时一次性补齐上下文、路径和验收条件。".to_string(),
            "all",
            "metrics",
            format!("模型有 {} 轮以追问结束、没有动手", agg.asked_clarification),
        );
    }
    if agg.self_corrections >= 2 {
        add(
            agg.self_corrections as i64 * 15,
            "回答中出现自我纠正说明第一次没做对：动手前先复述目标和约束，改完并运行测试后再汇报。".to_string(),
            "all",
            "metrics",
            format!("模型自我纠正 {} 次（回答中出现「抱歉 / 我刚才 / 错了」等）", agg.self_corrections),
        );
    }
    for p in projects.iter().filter(|p| p.rework >= 2).take(2) {
        if p.rework_rate() < 0.3 {
            continue;
        }
        let main = p.main_attribution.map(|k| k.label()).unwrap_or("未归因");
        add(
            p.rework as i64 * 30,
            format!(
                "项目「{}」返工偏多（{}/{} 轮）：先补一份项目级规则，写清常用命令、目录约定和验收方式。",
                text::redact_paths(&p.project),
                p.rework,
                p.turns
            ),
            "all",
            "metrics",
            format!(
                "项目 {} 疑似返工 {}/{} 轮（{:.0}%），主要归因「{}」",
                text::redact_paths(&p.project),
                p.rework,
                p.turns,
                p.rework_rate() * 100.0,
                main
            ),
        );
    }

    // 5. 合并评审缓存里的 rule（去重，来源标为评审缓存）
    let mut cache_counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for raw in cached_rules {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let key = normalize(t);
        let entry = cache_counts.entry(key).or_insert_with(|| (t.to_string(), 0));
        entry.1 += 1;
    }
    for (_, (text_value, count)) in cache_counts {
        let evidence = format!("评审缓存：{} 份评审结果产出该规则", count);
        add(80 + count as i64 * 25, text_value, "all", "review-cache", evidence);
    }

    let mut rules: Vec<(i64, Rule)> = by_key.into_values().collect();
    rules.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.text.cmp(&b.1.text)));
    rules.into_iter().take(limit).map(|(_, r)| r).collect()
}

struct AttrSummary {
    count: usize,
    evidence: String,
}

fn attr_summary(metrics: &[SessionMetrics], kind: AttrKind, total_rework: usize) -> AttrSummary {
    let mut count = 0usize;
    let mut projs: BTreeMap<String, usize> = BTreeMap::new();
    for m in metrics {
        let project = m.project.clone().unwrap_or_else(|| "(未知项目)".to_string());
        for t in &m.turns {
            if t.attribution.as_ref().map(|a| a.kind) == Some(kind) {
                count += 1;
                *projs.entry(project.clone()).or_default() += 1;
            }
        }
    }
    let evidence = if count == 0 {
        String::new()
    } else {
        let mut ev = format!("归因「{}」{} 轮（占返工 {:.0}%）", kind.label(), count, count as f64 / total_rework as f64 * 100.0);
        if !projs.is_empty() {
            ev.push_str("；");
            ev.push_str(&project_list(&projs, 3));
        }
        ev
    };
    AttrSummary { count, evidence }
}

fn project_list(projs: &BTreeMap<String, usize>, take: usize) -> String {
    let mut rows: Vec<(&String, &usize)> = projs.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let parts: Vec<String> = rows
        .into_iter()
        .take(take)
        .map(|(p, n)| format!("{}（{} 次）", text::redact_paths(p), n))
        .collect();
    format!("项目：{}", parts.join("、"))
}

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 评审缓存读取：<dir>/*.json 里的 ReviewOutput.rule（按文件名排序，跳过损坏文件）。
/// 兼容旧调用；通常直接用 `ReviewCache::cached_rules()`。
pub fn read_cached_rules(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .collect();
    paths.sort();
    let mut rules = Vec::new();
    for p in paths {
        let Ok(s) = std::fs::read_to_string(&p) else { continue };
        let Ok(out) = serde_json::from_str::<crate::review::ReviewOutput>(&s) else { continue };
        if let Some(rule) = out.rule {
            let t = rule.trim();
            if !t.is_empty() {
                rules.push(t.to_string());
            }
        }
    }
    rules
}

/// 默认输出三类片段；`format` 为 Some("agents"|"claude"|"dsh") 时只输出对应片段。
pub fn render_markdown(rep: &RulesReport, format: Option<&str>) -> String {
    let targets: Vec<&str> = match format {
        Some(f) => vec![f],
        None => vec!["agents", "claude", "dsh"],
    };
    let mut md = String::new();
    if rep.rules.is_empty() {
        md.push_str("## 协作规则（由 PromptLens 生成）\n\n（暂无足够数据生成规则，可先运行 scan 或 review）\n");
        return md;
    }
    for (i, fmt) in targets.iter().enumerate() {
        if i > 0 {
            md.push('\n');
        }
        md.push_str(section_heading(fmt));
        md.push('\n');
        for r in rep.rules.iter().filter(|r| rule_applies(r, fmt)) {
            md.push_str(&format!("- {}\n  - 依据：{}\n", adapt_rule(&r.text, fmt), r.evidence));
        }
    }
    md
}

fn rule_applies(r: &Rule, fmt: &str) -> bool {
    r.format == "all" || r.format == fmt
}

fn section_heading(fmt: &str) -> &'static str {
    match fmt {
        "claude" => "## CLAUDE.md",
        "dsh" => "## DSH 规则片段",
        _ => "## AGENTS.md",
    }
}

/// 同一核心规则按目标格式做轻量适配（保持要点语义不变）。
fn adapt_rule(text: &str, fmt: &str) -> String {
    match fmt {
        "claude" => format!("[协作规则] {}", text),
        "dsh" => format!("规则：{}", text),
        _ => text.to_string(),
    }
}

/// `review --export-rules` 复用的导出渲染，保持原有标题与列表格式。
pub fn render_review_export(rules: &[String]) -> (String, usize) {
    let mut md = String::from("## 协作规则（由 PromptLens 评审生成）\n\n");
    let mut seen = std::collections::BTreeSet::new();
    let mut n = 0usize;
    for rule in rules {
        let t = rule.trim();
        if t.is_empty() {
            continue;
        }
        let key = normalize(t);
        if !seen.insert(key) {
            continue;
        }
        md.push_str(&format!("- {}\n", t));
        n += 1;
    }
    if n == 0 {
        md.push_str("（本轮评审没有产出规则）\n");
    }
    (md, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Attribution, Outcome, ToolCall, ToolStatus, Turn};

    fn user_turn(i: usize, prompt: &str) -> Turn {
        let mut t = Turn::new(i);
        t.user_prompt = prompt.to_string();
        t
    }

    fn sample() -> (Vec<Session>, Vec<SessionMetrics>) {
        let mut s1 = Session::new("dsh", "s1", "/tmp/s1.jsonl");
        s1.project = Some("/Users/me/work/alpha".to_string());

        // 第一轮：含路径与验收但被纠正 → ModelMisread
        let mut t0 = user_turn(0, "请修改 crates/core/src/lib.rs，确保测试通过，不要改适配器。");
        t0.assistant_text = "好的，已完成。".to_string();
        let mut c = ToolCall::new("bash");
        c.status = ToolStatus::Error;
        t0.tool_calls.push(c.clone());
        t0.tool_calls.push(c);
        s1.turns.push(t0);

        let mut t1 = user_turn(1, "不对，不是这样，重新做");
        t1.assistant_text = "抱歉，我刚才理解错了。".to_string();
        s1.turns.push(t1);

        let mut t2 = user_turn(2, "还是不行，再来一次");
        t2.assistant_text = "抱歉，我的错。".to_string();
        s1.turns.push(t2);

        // 第二轮：短指令后返工 → UnclearPrompt
        let mut t3 = user_turn(3, "优化一下");
        t3.assistant_text = "你想优化哪部分？".to_string();
        s1.turns.push(t3);
        let mut t4 = user_turn(4, "不对，我要的是导出功能");
        t4.assistant_text = "明白了。".to_string();
        s1.turns.push(t4);

        let mut s2 = Session::new("generic", "s2", "/tmp/s2.jsonl");
        s2.project = Some("/Users/me/work/beta".to_string());
        let mut u0 = user_turn(0, "改一下，确保测试通过，不要动接口。");
        u0.assistant_text = "完成".to_string();
        let mut c = ToolCall::new("bash");
        c.status = ToolStatus::Error;
        u0.tool_calls.push(c.clone());
        u0.tool_calls.push(c);
        s2.turns.push(u0);
        let mut u1 = user_turn(1, "还是不行，重来");
        u1.outcome = Outcome::Error;
        s2.turns.push(u1);

        let mut sessions = vec![s1, s2];
        let metrics = metrics::analyze(&mut sessions);
        (sessions, metrics)
    }

    #[test]
    fn generates_dedup_sorted_rules() {
        let (sessions, metrics) = sample();
        let cached = vec![
            "提交改动前先运行测试，并在回复末尾说明验证方式。".to_string(),
            "提交改动前先运行测试，并在回复末尾说明验证方式。".to_string(),
            "   ".to_string(),
        ];
        let a = generate(&sessions, &metrics, &cached, MAX_RULES);
        let b = generate(&sessions, &metrics, &cached, MAX_RULES);
        assert_eq!(a, b, "生成结果应确定");
        assert!(!a.is_empty());
        assert!(a.len() <= MAX_RULES);
        // 去重：文本唯一
        let mut texts: Vec<&str> = a.iter().map(|r| r.text.as_str()).collect();
        let before = texts.len();
        texts.sort();
        texts.dedup();
        assert_eq!(before, texts.len());
        // 评审缓存规则只保留一条且来源正确
        let cached_rules: Vec<_> = a.iter().filter(|r| r.source == "review-cache").collect();
        assert_eq!(cached_rules.len(), 1);
        assert_eq!(cached_rules[0].text, "提交改动前先运行测试，并在回复末尾说明验证方式。");
        assert!(cached_rules[0].evidence.contains("评审缓存"));
        // 指标规则有来源证据
        assert!(a.iter().any(|r| r.source == "metrics" && r.evidence.contains("归因")));
        // limit 生效
        let small = generate(&sessions, &metrics, &cached, 2);
        assert_eq!(small.len(), 2);
    }

    #[test]
    fn renders_three_formats_and_single_format() {
        let (sessions, metrics) = sample();
        let rep = build(&sessions, &metrics, &[]);
        let all = render_markdown(&rep, None);
        assert!(all.contains("## AGENTS.md"));
        assert!(all.contains("## CLAUDE.md"));
        assert!(all.contains("## DSH 规则片段"));
        assert!(all.contains(&rep.rules[0].text));

        let agents = render_markdown(&rep, Some("agents"));
        assert!(agents.contains("## AGENTS.md"));
        assert!(!agents.contains("## CLAUDE.md"));
        assert!(!agents.contains("## DSH 规则片段"));

        let claude = render_markdown(&rep, Some("claude"));
        assert!(claude.contains("## CLAUDE.md"));
        assert!(!claude.contains("## AGENTS.md"));
        assert!(claude.contains("[协作规则]"));

        let dsh = render_markdown(&rep, Some("dsh"));
        assert!(dsh.contains("## DSH 规则片段"));
        assert!(!dsh.contains("## AGENTS.md"));
        assert!(dsh.contains("规则："));
    }

    #[test]
    fn json_structure_is_stable() {
        let (sessions, metrics) = sample();
        let rep = RulesReport {
            generated_at: "2026-12-21 10:00".to_string(),
            rules: generate(&sessions, &metrics, &["缓存规则".to_string()], MAX_RULES),
        };
        let v: serde_json::Value = serde_json::from_str(&rep.to_json()).unwrap();
        assert_eq!(v["generatedAt"], "2026-12-21 10:00");
        let arr = v["rules"].as_array().unwrap();
        assert!(!arr.is_empty());
        for r in arr {
            let text = r["text"].as_str().unwrap();
            assert!(!text.is_empty());
            let format = r["format"].as_str().unwrap();
            assert!(["agents", "claude", "dsh", "all"].contains(&format));
            let source = r["source"].as_str().unwrap();
            assert!(["metrics", "review-cache"].contains(&source));
            assert!(!r["evidence"].as_str().unwrap().is_empty());
        }
    }

    #[test]
    fn empty_input_still_renders_placeholder() {
        let rep = RulesReport { generated_at: "x".to_string(), rules: vec![] };
        let md = render_markdown(&rep, None);
        assert!(md.contains("暂无"));
    }

    #[test]
    fn review_export_keeps_header_and_dedupes() {
        let (md, n) = render_review_export(&["a".into(), "a".into(), "b".into()]);
        assert_eq!(n, 2);
        assert!(md.starts_with("## 协作规则（由 PromptLens 评审生成）"));
        assert!(md.contains("- a"));
        assert!(md.contains("- b"));
    }

    #[test]
    fn attr_helper_compiles_with_schema() {
        // 仅确保 AttrKind/Attribution 等 schema 类型与规则模块一致
        let _ = Attribution { kind: AttrKind::UnclearPrompt, confidence: 0.5, evidence: vec![] };
    }
}
