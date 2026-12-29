//! 报告：JSON 契约（供插件等前端消费）+ Markdown 渲染。

use crate::metrics::{self, Aggregate, SessionMetrics};
use crate::review::ReviewOutput;
use crate::schema::{AttrKind, Session};
use crate::text;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
pub struct Report {
    pub generated_at: String,
    pub sources: Vec<SourceOut>,
    pub summary: Summary,
    pub projects: Vec<ProjectOut>,
    pub attribution: Vec<AttrOut>,
    pub tools: Vec<ToolOut>,
    pub issues: Vec<String>,
    pub advice: Vec<String>,
    pub rework_samples: Vec<ReworkSample>,
    pub sessions: Vec<SessionOut>,
    pub reviews: Vec<ReviewEntry>,
    pub parse_errors: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub sessions: usize,
    pub turns: usize,
    pub rework: usize,
    pub rework_rate: f64,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tool_error_rate: f64,
    pub abandoned: usize,
    pub errored: usize,
    pub asked_clarification: usize,
    pub self_corrections: usize,
    pub tokens_total: u64,
    pub tokens_input: u64,
    pub tokens_output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_hit_ratio: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct SourceOut {
    pub source: String,
    pub sessions: usize,
    pub turns: usize,
    pub rework: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tokens_total: u64,
}

#[derive(Debug, Serialize)]
pub struct ProjectOut {
    pub project: String,
    pub sessions: usize,
    pub turns: usize,
    pub rework: usize,
    pub rework_rate: f64,
    pub tool_error_rate: f64,
    pub tokens_total: u64,
    pub main_attribution: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AttrOut {
    pub kind: String,
    pub label: String,
    pub count: usize,
    pub ratio: f64,
}

#[derive(Debug, Serialize)]
pub struct ToolOut {
    pub name: String,
    pub calls: usize,
    pub errors: usize,
}

#[derive(Debug, Serialize)]
pub struct ReworkSample {
    pub session_id: String,
    pub source: String,
    pub project: String,
    pub turn_index: usize,
    pub prompt_excerpt: String,
    pub attribution: Option<String>,
    pub confidence: Option<f32>,
    pub evidence: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SessionOut {
    pub id: String,
    pub source: String,
    pub project: String,
    pub model: Option<String>,
    pub started_at: Option<String>,
    /// 活跃时长：各轮时长之和（不含会话被闲置的时间）
    pub duration_ms: Option<u64>,
    /// 首尾跨度：会话第一次到最后一次事件的墙钟时间
    pub span_ms: Option<u64>,
    pub turns: usize,
    pub rework: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tokens_total: u64,
    pub outcomes: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize, Clone)]
pub struct ReviewEntry {
    pub session_id: String,
    pub source: String,
    pub project: String,
    pub turn_index: usize,
    pub prompt_excerpt: String,
    pub rule_attribution: Option<String>,
    pub review: Option<ReviewOutput>,
    pub error: Option<String>,
    pub cached: bool,
}

pub fn build(
    sessions: &[Session],
    metrics: &[SessionMetrics],
    reviews: Vec<ReviewEntry>,
    parse_errors: Vec<String>,
    notes: Vec<String>,
) -> Report {
    let agg: Aggregate = metrics::aggregate(sessions, metrics);
    let projects = metrics::by_project(sessions, metrics);
    let sources = metrics::by_source(sessions, metrics);
    let total_rework = agg.rework.max(1);

    let attribution = AttrKind::ALL
        .iter()
        .map(|k| AttrOut { kind: k.key().to_string(), label: k.label().to_string(), count: agg.attr_count(*k), ratio: agg.attr_count(*k) as f64 / total_rework as f64 })
        .collect();

    let tools = agg.tools.iter().map(|t| ToolOut { name: t.name.clone(), calls: t.calls, errors: t.errors }).collect();

    let mut issues: Vec<String> = Vec::new();
    let mut advice: Vec<String> = Vec::new();
    if sessions.is_empty() {
        issues.push("没有扫描到任何会话。请用 --source 指定来源，或用 --path 指定会话文件/目录。".to_string());
    } else {
        if let Some(p) = projects.iter().find(|p| p.rework > 0) {
            let main = p.main_attribution.map(|k| k.label()).unwrap_or("未归因");
            issues.push(format!("返工集中在「{}」：{} 轮疑似返工（返工率 {:.0}%），主要归因为「{}」。", p.project, p.rework, p.rework_rate() * 100.0, main));
        } else if agg.turns > 0 {
            issues.push(format!("未检出疑似返工轮；共 {} 轮。", agg.turns));
        }
        let top_attr = AttrKind::ALL.iter().filter(|k| **k != AttrKind::None && **k != AttrKind::ScopeChange).max_by_key(|k| agg.attr_count(**k));
        if let Some(k) = top_attr {
            let c = agg.attr_count(*k);
            if c > 0 {
                issues.push(format!("{} 轮返工归因为「{}」（{:.0}%），{}", c, k.label(), c as f64 / total_rework as f64 * 100.0, advice_for(*k)));
            }
        }
        for t in agg.tools.iter().filter(|t| t.errors > 0).take(3) {
            issues.push(format!("工具「{}」失败 {} / {} 次（{:.0}%）。", t.name, t.errors, t.calls, t.errors as f64 / t.calls.max(1) as f64 * 100.0));
            if advice.iter().all(|a| !a.contains("工具")) {
                advice.push("工具失败集中时，先把失败的那一步单独跑通，或换一个更稳的工具，再让模型继续。".to_string());
            }
        }
        if agg.self_corrections > 0 {
            issues.push(format!("模型自我纠正 {} 次（回答中出现「抱歉 / 我刚才 / 错了」等）。", agg.self_corrections));
        }
        if agg.asked_clarification > 0 {
            issues.push(format!("模型有 {} 轮以追问结束、没有动手。", agg.asked_clarification));
            advice.push("被追问时，直接给出缺失的信息和验收条件，不要只回「对」「是」。".to_string());
        }
        if agg.abandoned > 0 || agg.errored > 0 {
            issues.push(format!("{} 轮被用户中止，{} 轮以错误结束。", agg.abandoned, agg.errored));
        }
        if let Some(r) = agg.usage.cache_hit_ratio() {
            if r < 0.3 && agg.usage.total() > 0 {
                issues.push(format!("缓存命中率 {:.0}%，上下文频繁失效会增加 Token 开销。", r * 100.0));
                advice.push("同一个任务尽量在一个会话里完成；大改需求时新开会话并一次性写清约束。".to_string());
            }
        }
        for k in [AttrKind::UnclearPrompt, AttrKind::ModelMisread] {
            if agg.attr_count(k) > 0 {
                advice.push(advice_for(k).to_string());
            }
        }
        advice.sort();
        advice.dedup();
    }

    let rework_samples: Vec<ReworkSample> = sessions
        .iter()
        .zip(metrics)
        .flat_map(|(s, m)| {
            m.turns.iter().filter(|t| t.is_rework).map(move |t| ReworkSample {
                session_id: s.id.clone(),
                source: s.source.clone(),
                project: s.project.clone().unwrap_or_else(|| "(未知项目)".to_string()),
                turn_index: t.turn_index,
                prompt_excerpt: text::one_line(&text::truncate(&text::redact_paths(&s.turns[t.turn_index].user_prompt), 90)),
                attribution: t.attribution.as_ref().map(|a| a.kind.label().to_string()),
                confidence: t.attribution.as_ref().map(|a| a.confidence),
                evidence: t.attribution.as_ref().map(|a| a.evidence.clone()).unwrap_or_default(),
            })
        })
        .collect();

    let session_out = sessions
        .iter()
        .zip(metrics)
        .map(|(s, m)| {
            let mut outcomes = BTreeMap::new();
            for t in &m.turns {
                *outcomes.entry(t.outcome.label().to_string()).or_insert(0) += 1;
            }
            let active: Option<u64> = {
                let parts: Vec<u64> = m.turns.iter().filter_map(|t| t.duration_ms).collect();
                if parts.is_empty() { None } else { Some(parts.into_iter().sum()) }
            };
            SessionOut {
                id: s.id.clone(),
                source: s.source.clone(),
                project: s.project.clone().unwrap_or_else(|| "(未知项目)".to_string()),
                model: s.model.clone(),
                started_at: s.started_at.map(text::fmt_datetime),
                duration_ms: active,
                span_ms: s.duration_ms(),
                turns: m.turn_count(),
                rework: m.rework_count(),
                tool_calls: m.tool_calls(),
                tool_errors: m.tool_errors(),
                tokens_total: m.usage.total(),
                outcomes,
            }
        })
        .collect();

    Report {
        generated_at: text::fmt_datetime(text::now_ms()),
        sources: sources
            .iter()
            .map(|r| SourceOut { source: r.source.clone(), sessions: r.sessions, turns: r.turns, rework: r.rework, tool_calls: r.tool_calls, tool_errors: r.tool_errors, tokens_total: r.usage.total() })
            .collect(),
        summary: Summary {
            sessions: agg.sessions,
            turns: agg.turns,
            rework: agg.rework,
            rework_rate: agg.rework_rate(),
            tool_calls: agg.tool_calls,
            tool_errors: agg.tool_errors,
            tool_error_rate: agg.tool_error_rate(),
            abandoned: agg.abandoned,
            errored: agg.errored,
            asked_clarification: agg.asked_clarification,
            self_corrections: agg.self_corrections,
            tokens_total: agg.usage.total(),
            tokens_input: agg.usage.input,
            tokens_output: agg.usage.output,
            cache_read: agg.usage.cache_read,
            cache_write: agg.usage.cache_write,
            cache_hit_ratio: agg.usage.cache_hit_ratio(),
        },
        projects: projects
            .iter()
            .map(|p| ProjectOut {
                project: p.project.clone(),
                sessions: p.sessions,
                turns: p.turns,
                rework: p.rework,
                rework_rate: p.rework_rate(),
                tool_error_rate: p.tool_error_rate(),
                tokens_total: p.usage.total(),
                main_attribution: p.main_attribution.map(|k| k.label().to_string()),
            })
            .collect(),
        attribution,
        tools,
        issues,
        advice,
        rework_samples,
        sessions: session_out,
        reviews,
        parse_errors,
        notes,
    }
}

fn advice_for(kind: AttrKind) -> &'static str {
    match kind {
        AttrKind::UnclearPrompt => "建议：指令开头写清「目标 + 相关文件路径 + 验收条件（做到什么算完成）」，并说明不要动什么。",
        AttrKind::ModelMisread => "建议：加一条「不要做的事」和 1 个输入/输出样例，把大任务拆成可单独验收的小步。",
        AttrKind::ToolFailure => "建议：把失败的步骤单独跑通或换工具，再让模型继续。",
        AttrKind::ScopeChange => "需求变更属于正常迭代，不计入质量问题。",
        AttrKind::None => "证据不足，建议开启 --review 让模型补判。",
    }
}

impl Report {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// 自包含 HTML 报告（单文件、无外链、内容已转义）。
    pub fn to_html(&self) -> String {
        crate::html::render(self)
    }

    pub fn to_markdown(&self) -> String {
        let s = &self.summary;
        let mut md = String::new();
        md.push_str(&format!("# PromptLens 报告\n\n生成时间：{}　来源：{}\n\n", self.generated_at, if self.sources.is_empty() { "-".to_string() } else { self.sources.iter().map(|x| x.source.clone()).collect::<Vec<_>>().join(", ") }));

        md.push_str("## 概览\n\n");
        md.push_str(&format!("| 会话 | 轮次 | 疑似返工 | 返工率 | 工具调用 | 工具失败 | 中止 | 出错 | 模型追问 | Token | 缓存命中 |\n"));
        md.push_str("|---|---|---|---|---|---|---|---|---|---|---|\n");
        md.push_str(&format!(
            "| {} | {} | {} | {:.0}% | {} | {} ({:.0}%) | {} | {} | {} | {} | {} |\n\n",
            s.sessions,
            s.turns,
            s.rework,
            s.rework_rate * 100.0,
            s.tool_calls,
            s.tool_errors,
            s.tool_error_rate * 100.0,
            s.abandoned,
            s.errored,
            s.asked_clarification,
            text::fmt_tokens(s.tokens_total),
            s.cache_hit_ratio.map(|r| format!("{:.0}%", r * 100.0)).unwrap_or_else(|| "-".to_string())
        ));

        md.push_str("## 按来源\n\n| 来源 | 会话 | 轮次 | 返工 | 工具失败 | Token |\n|---|---|---|---|---|---|\n");
        for r in &self.sources {
            md.push_str(&format!("| {} | {} | {} | {} | {} | {} |\n", r.source, r.sessions, r.turns, r.rework, r.tool_errors, text::fmt_tokens(r.tokens_total)));
        }
        md.push('\n');

        if !self.projects.is_empty() {
            md.push_str("## 按项目\n\n| 项目 | 会话 | 轮次 | 返工率 | 工具失败率 | Token | 主要归因 |\n|---|---|---|---|---|---|---|\n");
            for p in &self.projects {
                md.push_str(&format!(
                    "| {} | {} | {} | {:.0}% | {:.0}% | {} | {} |\n",
                    text::redact_paths(&p.project),
                    p.sessions,
                    p.turns,
                    p.rework_rate * 100.0,
                    p.tool_error_rate * 100.0,
                    text::fmt_tokens(p.tokens_total),
                    p.main_attribution.as_deref().unwrap_or("-")
                ));
            }
            md.push('\n');
        }

        if s.rework > 0 {
            md.push_str("## 返工归因分布\n\n| 归因 | 次数 | 占比 |\n|---|---|---|\n");
            for a in &self.attribution {
                if a.count == 0 && a.kind == "none" {
                    continue;
                }
                md.push_str(&format!("| {} | {} | {:.0}% |\n", a.label, a.count, a.ratio * 100.0));
            }
            md.push('\n');
        }

        md.push_str("## 主要问题\n\n");
        for (i, issue) in self.issues.iter().enumerate() {
            md.push_str(&format!("{}. {}\n", i + 1, issue));
        }
        md.push('\n');

        if !self.advice.is_empty() {
            md.push_str("## 建议\n\n");
            for a in &self.advice {
                md.push_str(&format!("- {}\n", a));
            }
            md.push('\n');
        }

        if !self.tools.is_empty() {
            md.push_str("## 工具失败 Top\n\n| 工具 | 调用 | 失败 |\n|---|---|---|\n");
            for t in self.tools.iter().filter(|t| t.errors > 0).take(8) {
                md.push_str(&format!("| {} | {} | {} |\n", t.name, t.calls, t.errors));
            }
            md.push('\n');
        }

        if !self.rework_samples.is_empty() {
            md.push_str("## 疑似返工轮（节选）\n\n");
            for r in self.rework_samples.iter().take(12) {
                let conf = r.confidence.map(|c| format!("{:.2}", c)).unwrap_or_default();
                md.push_str(&format!(
                    "- **{}** · 轮 #{} · {} · 归因：{}（{}）\n  - 用户：{}\n  - 证据：{}\n",
                    r.project,
                    r.turn_index,
                    r.source,
                    r.attribution.as_deref().unwrap_or("未归因"),
                    conf,
                    r.prompt_excerpt,
                    r.evidence.join("；")
                ));
            }
            md.push('\n');
        }

        if !self.reviews.is_empty() {
            md.push_str("## 逐轮评审\n\n");
            for r in &self.reviews {
                md.push_str(&format!("### 轮 #{}　{}　{}\n\n", r.turn_index, r.project, r.source));
                md.push_str(&format!("- 用户：{}\n", r.prompt_excerpt));
                md.push_str(&format!("- 规则归因：{}\n", r.rule_attribution.as_deref().unwrap_or("无")));
                if let Some(e) = &r.error {
                    md.push_str(&format!("- 评审失败：{}\n", e));
                }
                if let Some(v) = &r.review {
                    md.push_str(&format!(
                        "- 评审归因：{}（{}）\n",
                        v.attribution.map(|a| a.label()).unwrap_or("未给出"),
                        v.why
                    ));
                    if !v.missing.is_empty() {
                        md.push_str(&format!("- 缺的约束：{}\n", v.missing.join("；")));
                    }
                    if !v.model_issues.is_empty() {
                        md.push_str(&format!("- 模型问题：{}\n", v.model_issues.join("；")));
                    }
                    if !v.rewrite.is_empty() {
                        md.push_str(&format!("- 改写建议：\n\n```\n{}\n```\n\n", v.rewrite));
                    }
                    if let Some(rule) = &r.review.as_ref().and_then(|x| x.rule.clone()) {
                        md.push_str(&format!("- 规则片段：{}\n", rule));
                    }
                }
                md.push('\n');
            }
        }

        if !self.sessions.is_empty() {
            md.push_str("## 会话明细\n\n| 来源 | 项目 | 轮次 | 返工 | 工具失败 | Token | 活跃时长 | 跨度 | 开始时间 |\n|---|---|---|---|---|---|---|---|---|\n");
            for x in &self.sessions {
                md.push_str(&format!(
                    "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                    x.source,
                    text::redact_paths(&x.project),
                    x.turns,
                    x.rework,
                    x.tool_errors,
                    text::fmt_tokens(x.tokens_total),
                    text::fmt_duration(x.duration_ms),
                    text::fmt_duration(x.span_ms),
                    x.started_at.as_deref().unwrap_or("-")
                ));
            }
            md.push('\n');
        }

        md.push_str("## 解析说明\n\n");
        md.push_str(&format!("- 解析失败：{} 条\n", self.parse_errors.len()));
        for e in &self.parse_errors {
            md.push_str(&format!("  - {}\n", text::redact_paths(e)));
        }
        for n in &self.notes {
            md.push_str(&format!("- {}\n", n));
        }
        let cached = self.reviews.iter().filter(|r| r.cached).count();
        if !self.reviews.is_empty() {
            md.push_str(&format!("- 评审 {} 轮，其中 {} 轮命中缓存。\n", self.reviews.len(), cached));
        }
        md.push_str("- 疑似返工由规则判定（纠正词 / 质疑与缺陷信号 / 上一轮出错 / 追问后短回复），并非精确标注。\n");
        md
    }
}
