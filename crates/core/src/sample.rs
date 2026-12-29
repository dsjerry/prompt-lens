//! 标注集抽样：从扫描结果里分层抽出真实轮次，导出 CSV 供人工标注。
//!
//! 分层口径：
//! - `rework`：规则判定为疑似返工的轮（全部保留，用于评估归因准确率）
//! - `random`：其余轮随机抽样（用于评估漏检 / 召回率）
//!
//! 输出内容与报告一致：路径已脱敏、文本已截断，label_* 列留空给标注者填写。

use crate::metrics::SessionMetrics;
use crate::schema::{Session, ToolCall, ToolStatus};
use crate::text;

pub struct SampleRow {
    pub id: String,
    pub source: String,
    pub project: String,
    pub session_started: String,
    pub turn_index: usize,
    pub stratum: &'static str,
    pub rule_rework: bool,
    pub rule_attribution: String,
    pub rule_confidence: String,
    pub rule_signals: String,
    pub prev_user_prompt: String,
    pub user_prompt: String,
    pub assistant_excerpt: String,
    pub prev_tools: String,
    pub tools: String,
    pub prev_outcome: String,
    pub label_rework: String,
    pub label_attribution: String,
    pub label_note: String,
}

pub const CSV_HEADER: &str = "id,source,project,session_started,turn_index,stratum,rule_rework,rule_attribution,rule_confidence,rule_signals,prev_user_prompt,user_prompt,assistant_excerpt,prev_tools,tools,prev_outcome,label_rework,label_attribution,label_note";

/// 宿主框架注入的伪用户输入（Orca 协作指令、系统提示、prompt-lens 自己的评审 prompt 等）。
/// 这些不是人类在说话，纳入标注只会制造噪声，抽样时直接跳过。
const HARNESS_PREFIXES: &[&str] = &[
    "[Orca",
    "<orca_context",
    "[IMPORTANT",
    "[Conversation context",
    "[Your SOUL",
    "[System",
    "<system",
    "──── From: ORCA",
    "You are working inside Orca",
    "Name this chat from",
    "[user]",
    "You are Hermes",
    "Your name is Hermes",
    "你是 AI 编码协作评审员",
    "Orca restarted",
    "只回复 OK",
    "test prompt",
    "你是 AI 编码协作",
    "<command-message",
    "──── From:",
];

/// 出现在任意位置的 Orca / 宿主标记（前缀过滤漏掉的英文与符号形态）
const HARNESS_MARKERS: &[&str] = &[
    "[Bot:",
    "orca_session_id",
    "Orca session ID",
    "orca orchestration",
    "/orchestration",
    "<orca_context",
    "orca_context",
    "STRUCTWORKER",
    "worker_done",
    "coordinator's Orca",
    "Orca restarted",
    "Your task ID",
    "──── From",
    "[Orca",
    "[IMPORTANT",
    "[Conversation context",
    "<turn_aborted",
];

/// 少于这个字数（压成单行后）视为寒暄/确认/短语令，不进入标注集
const MIN_PROMPT_CHARS: usize = 10;

/// 是否像框架注入/测试用的伪用户输入：前缀标记、任意位置的 Orca 标记、或斜杠命令
pub fn is_harness_prompt(s: &str) -> bool {
    let t = s.trim_start();
    if t.is_empty() || t.starts_with('/') {
        return true;
    }
    if HARNESS_PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    HARNESS_MARKERS.iter().any(|m| s.contains(m))
}

/// 是否是有信息量的人类输入（排除「hi」「在吗」「可以」「好的，开始」这类）
pub fn is_substantive_prompt(s: &str) -> bool {
    text::one_line(s).chars().count() >= MIN_PROMPT_CHARS
}

/// 首次使用引导（onboarding）标记：带这些内容的会话整段跳过——
/// 那是上手教程期的试错，不代表真实使用模式，混进标注集会把结论带偏。
const ONBOARDING_MARKERS: &[&str] = &[
    "you are in your first run",
    "your first run until your owner",
    "first run ends Orca stops",
    "Orca rules update",
];

pub fn is_onboarding_session(s: &Session) -> bool {
    s.turns.iter().any(|t| ONBOARDING_MARKERS.iter().any(|m| t.user_prompt.contains(m)))
}

fn lcg_next(state: &mut u64) -> usize {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*state >> 33) as usize
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn tool_summary(calls: &[ToolCall]) -> String {
    if calls.is_empty() {
        return String::new();
    }
    let mut map: std::collections::BTreeMap<&str, (usize, usize)> =
        std::collections::BTreeMap::new();
    for c in calls {
        let e = map.entry(c.name.as_str()).or_insert((0, 0));
        e.0 += 1;
        if c.status == ToolStatus::Error {
            e.1 += 1;
        }
    }
    map.into_iter()
        .map(|(name, (n, err))| {
            if err > 0 {
                format!("{name}×{n}(失败{err})")
            } else {
                format!("{name}×{n}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn clean(s: &str, max_chars: usize) -> String {
    text::one_line(&text::truncate(&text::redact_paths(s), max_chars))
}

/// 按分层规则抽样：先取全部疑似返工轮（最多 n 条），再用非返工轮随机补足。
/// 同一 seed 输出稳定，便于复查与增量标注。
pub fn build_rows(
    sessions: &[Session],
    metrics: &[SessionMetrics],
    n: usize,
    seed: u64,
) -> Vec<SampleRow> {
    let mut rework: Vec<(usize, usize)> = Vec::new();
    let mut others: Vec<(usize, usize)> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (si, (s, m)) in sessions.iter().zip(metrics).enumerate() {
        // 首次使用引导期 / 纯聊天会话不产生可标注的编码返工
        if is_onboarding_session(s) || !m.turns.iter().any(|t| t.tool_calls > 0) {
            continue;
        }
        for (ti, tm) in m.turns.iter().enumerate() {
            if ti >= s.turns.len() {
                continue;
            }
            let prompt = &s.turns[ti].user_prompt;
            if is_harness_prompt(prompt) || !is_substantive_prompt(prompt) {
                continue;
            }
            // 同一句话反复出现（重试、广播）只留一条
            let key: String = text::one_line(prompt).chars().take(120).collect();
            if !seen.insert(key) {
                continue;
            }
            if tm.is_rework {
                rework.push((si, ti));
            } else {
                others.push((si, ti));
            }
        }
    }

    // 非返工轮做确定性洗牌（Fisher-Yates + LCG）
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    if others.len() > 1 {
        for i in (1..others.len()).rev() {
            let j = lcg_next(&mut state) % (i + 1);
            others.swap(i, j);
        }
    }

    let take_rework = rework.len().min(n);
    let mut picked: Vec<(usize, usize, &'static str)> = Vec::with_capacity(n);
    picked.extend(
        rework
            .iter()
            .take(take_rework)
            .map(|&(a, b)| (a, b, "rework")),
    );
    let remain = n.saturating_sub(picked.len());
    picked.extend(others.iter().take(remain).map(|&(a, b)| (a, b, "random")));

    picked
        .into_iter()
        .map(|(si, ti, stratum)| {
            let s = &sessions[si];
            let tm = &metrics[si].turns[ti];
            let turn = &s.turns[ti];
            let prev = ti.checked_sub(1).and_then(|p| s.turns.get(p));
            let prev_tools = prev
                .map(|p| tool_summary(&p.tool_calls))
                .unwrap_or_default();
            let prev_outcome = prev
                .map(|p| p.outcome.label().to_string())
                .unwrap_or_default();
            SampleRow {
                id: format!("{}#{}", s.id, ti),
                source: s.source.clone(),
                project: s
                    .project
                    .as_deref()
                    .map(text::redact_paths)
                    .unwrap_or_else(|| "(未知项目)".to_string()),
                session_started: s.started_at.map(text::fmt_datetime).unwrap_or_default(),
                turn_index: ti,
                stratum,
                rule_rework: tm.is_rework,
                rule_attribution: tm
                    .attribution
                    .as_ref()
                    .map(|a| a.kind.key().to_string())
                    .unwrap_or_default(),
                rule_confidence: tm
                    .attribution
                    .as_ref()
                    .map(|a| format!("{:.2}", a.confidence))
                    .unwrap_or_default(),
                rule_signals: tm.rework_evidence.join("；"),
                prev_user_prompt: prev.map(|p| clean(&p.user_prompt, 500)).unwrap_or_default(),
                user_prompt: clean(&turn.user_prompt, 1000),
                assistant_excerpt: clean(&turn.assistant_text, 500),
                prev_tools,
                tools: tool_summary(&turn.tool_calls),
                prev_outcome,
                label_rework: String::new(),
                label_attribution: String::new(),
                label_note: String::new(),
            }
        })
        .collect()
}

pub fn to_csv(rows: &[SampleRow]) -> String {
    let mut out = String::with_capacity(rows.len() * 400);
    out.push_str(CSV_HEADER);
    out.push('\n');
    for r in rows {
        let cells = [
            r.id.clone(),
            r.source.clone(),
            r.project.clone(),
            r.session_started.clone(),
            r.turn_index.to_string(),
            r.stratum.to_string(),
            if r.rule_rework {
                "yes".to_string()
            } else {
                "no".to_string()
            },
            r.rule_attribution.clone(),
            r.rule_confidence.clone(),
            r.rule_signals.clone(),
            r.prev_user_prompt.clone(),
            r.user_prompt.clone(),
            r.assistant_excerpt.clone(),
            r.prev_tools.clone(),
            r.tools.clone(),
            r.prev_outcome.clone(),
            r.label_rework.clone(),
            r.label_attribution.clone(),
            r.label_note.clone(),
        ];
        out.push_str(
            &cells
                .iter()
                .map(|c| csv_cell(c))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics;
    use crate::schema::{Session, Turn};

    fn mk_session(id: &str, prompts: &[&str]) -> Session {
        let mut s = Session::new("generic", id, "/tmp/x.jsonl");
        s.project = Some("/Users/me/proj".to_string());
        for (i, p) in prompts.iter().enumerate() {
            let mut t = Turn::new(i);
            t.user_prompt = p.to_string();
            if i == 0 {
                t.tool_calls.push(ToolCall { name: "bash".to_string(), status: ToolStatus::Success, duration_ms: None, error_detail: None });
            }
            s.turns.push(t);
        }
        s
    }

    #[test]
    fn samples_all_rework_then_random_with_stable_seed() {
        let mut sessions = vec![
            mk_session(
                "s1",
                &["写一个按钮", "不对，改一下 <b>颜色</b>", "再改一次", "继续"],
            ),
            mk_session("s2", &["加一个导出功能到设置页面", "加一个导入功能到设置页面"]),
        ];
        let m = metrics::analyze(&mut sessions);
        let rows = build_rows(&sessions, &m, 2, 42);
        assert_eq!(rows.len(), 2);
        // 第一条必须是 rework（若有）
        let rework_count: usize = m.iter().map(|x| x.rework_count()).sum();
        let picked_rework = rows.iter().filter(|r| r.stratum == "rework").count();
        assert_eq!(picked_rework, rework_count.min(2));

        let again = build_rows(&sessions, &m, 2, 42);
        let ids1: Vec<_> = rows.iter().map(|r| r.id.clone()).collect();
        let ids2: Vec<_> = again.iter().map(|r| r.id.clone()).collect();
        assert_eq!(ids1, ids2, "同一 seed 应稳定");

        let csv = to_csv(&rows);
        assert!(csv.starts_with(CSV_HEADER));
        assert!(csv.contains("<b>颜色</b>"));
        assert!(csv.contains("label_attribution"));
        assert!(csv.contains("yes"));
        // 路径脱敏
        assert!(!csv.contains("/Users/me"));
    }

    #[test]
    fn skips_harness_prompts_and_duplicates() {
        assert!(is_harness_prompt("[Orca: you are in your first run"));
        assert!(is_harness_prompt("  <orca_context>Hermes is the user's Orca bot"));
        assert!(is_harness_prompt("你是 AI 编码协作评审员。下面是..."));
        assert!(!is_harness_prompt("帮我把导出按钮改成红色"));

        assert!(is_harness_prompt("/orchestration 创建一个子分支"));
        assert!(is_harness_prompt("帮我看下 [Bot: Hermes](bot:123) 的状态"));
        assert!(!is_substantive_prompt("hi"));
        assert!(!is_substantive_prompt("好的，开始"));
        assert!(is_substantive_prompt("帮我把导出按钮改成红色"));

        let mut sessions = vec![mk_session(
            "s1",
            &[
                "/orchestration 创建一个子分支",
                "帮我把导出按钮改成红色",
                "帮我把导出按钮改成红色",
                "再加一个搜索框方便查找曲谱",
                "hi",
                "可以",
            ],
        )];
        let m = metrics::analyze(&mut sessions);
        let rows = build_rows(&sessions, &m, 10, 1);
        let mut prompts: Vec<_> = rows.iter().map(|r| r.user_prompt.clone()).collect();
        prompts.sort();
        assert_eq!(prompts, vec!["再加一个搜索框方便查找曲谱", "帮我把导出按钮改成红色"]);
    }

    #[test]
    fn skips_onboarding_sessions() {
        let mut sessions = vec![mk_session(
            "s1",
            &["[Orca: you are in your first run until your owner's first message here is handled]", "帮我把导出按钮改成红色"],
        )];
        let m = metrics::analyze(&mut sessions);
        assert!(is_onboarding_session(&sessions[0]));
        assert!(build_rows(&sessions, &m, 10, 1).is_empty());
    }

    #[test]
    fn csv_escapes_commas_and_quotes() {
        let s = csv_cell("a,b\"c\nd");
        assert_eq!(s, "\"a,b\"\"c\nd\"");
        assert_eq!(csv_cell("plain"), "plain");
    }
}
