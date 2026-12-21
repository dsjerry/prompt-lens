//! LLM 评审：复用本机已装的 agent 无头模式，不要求额外 API key。

use crate::metrics::TurnMetrics;
use crate::schema::{AttrKind, Turn};
use crate::text;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize)]
pub struct ReviewInput {
    pub prev_prompt: String,
    pub prev_assistant: String,
    pub prev_tool_summary: String,
    pub prompt: String,
    pub metrics_summary: String,
    pub rule_attribution: Option<AttrKind>,
}

impl ReviewInput {
    pub fn from_turns(cur: &Turn, prev: Option<&Turn>, tm: &TurnMetrics) -> ReviewInput {
        let prev_prompt = prev.map(|p| text::truncate(&text::redact_paths(&p.user_prompt), 800)).unwrap_or_default();
        let prev_assistant = prev.map(|p| text::truncate(&text::redact_paths(&p.assistant_text), 1200)).unwrap_or_default();
        let prev_tool_summary = match prev {
            Some(p) if !p.tool_calls.is_empty() => {
                let errs = p.tool_errors();
                let names: Vec<String> = p.tool_calls.iter().map(|c| c.name.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
                format!("{} 次调用，{} 次失败；工具：{}", p.tool_calls.len(), errs, names.join("、"))
            }
            _ => "无工具调用".to_string(),
        };
        ReviewInput {
            prev_prompt,
            prev_assistant,
            prev_tool_summary,
            prompt: text::truncate(&text::redact_paths(&cur.user_prompt), 800),
            metrics_summary: format!(
                "本轮指令 {} 字；验收词={}；路径/代码={}/{}；工具调用 {} 次、失败 {} 次；模型回复 {} 字；自我纠正 {} 次；模型是否在追问={}；结束状态={}",
                tm.prompt_chars, tm.has_acceptance, tm.has_path, tm.has_code, tm.tool_calls, tm.tool_errors, tm.assistant_chars, tm.self_corrections, tm.asked_clarification, tm.outcome.label()
            ),
            rule_attribution: tm.attribution.as_ref().map(|a| a.kind),
        }
    }

    /// 缓存 key 带评审器命名空间，避免 mock 与真实模型的结果互相串用
    pub fn cache_key(&self, reviewer: &str) -> String {
        let mut h = DefaultHasher::new();
        reviewer.hash(&mut h);
        self.to_json_string().hash(&mut h);
        format!("{reviewer}-{:016x}", h.finish())
    }

    fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReviewOutput {
    #[serde(default)]
    pub attribution: Option<AttrKind>,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub model_issues: Vec<String>,
    #[serde(default)]
    pub rewrite: String,
    #[serde(default)]
    pub rule: Option<String>,
}

pub trait Reviewer: Send + Sync {
    fn name(&self) -> &str;
    fn review(&self, input: &ReviewInput) -> Result<ReviewOutput, String>;
}

pub struct MockReviewer;

impl Reviewer for MockReviewer {
    fn name(&self) -> &str {
        "mock"
    }
    fn review(&self, input: &ReviewInput) -> Result<ReviewOutput, String> {
        Ok(ReviewOutput {
            attribution: input.rule_attribution.or(Some(AttrKind::UnclearPrompt)),
            why: "[mock] 这是 MockReviewer 的占位评审，用于离线验证流程。".to_string(),
            missing: vec!["验收条件".to_string()],
            model_issues: vec![],
            rewrite: format!("目标：{}\n相关文件：\n验收标准：\n不要：", text::one_line(&text::truncate(&input.prompt, 80))),
            rule: Some("提交改动前先运行测试，并在回复末尾说明验证方式。".to_string()),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlessKind {
    Claude,
    Codex,
}

impl HeadlessKind {
    pub fn binary(&self) -> &'static str {
        match self {
            HeadlessKind::Claude => "claude",
            HeadlessKind::Codex => "codex",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            HeadlessKind::Claude => "claude -p",
            HeadlessKind::Codex => "codex exec",
        }
    }
    fn args(&self, prompt: &str) -> Vec<String> {
        match self {
            HeadlessKind::Claude => vec!["-p".to_string(), prompt.to_string()],
            HeadlessKind::Codex => vec!["exec".to_string(), "--skip-git-repo-check".to_string(), prompt.to_string()],
        }
    }
}

pub struct HeadlessReviewer {
    pub kind: HeadlessKind,
    pub timeout_secs: u64,
}

impl Reviewer for HeadlessReviewer {
    fn name(&self) -> &str {
        self.kind.binary()
    }
    fn review(&self, input: &ReviewInput) -> Result<ReviewOutput, String> {
        let prompt = build_prompt(input);
        let args = self.kind.args(&prompt);
        let raw = run_with_timeout(self.kind.binary(), &args, self.timeout_secs)?;
        parse_output(&raw)
    }
}

/// 按 PATH 查找可执行文件，返回本机可用的无头 agent 列表（顺序即优先级）
pub fn detect_headless() -> Vec<HeadlessKind> {
    let mut found = Vec::new();
    for kind in [HeadlessKind::Claude, HeadlessKind::Codex] {
        if which(kind.binary()).is_some() {
            found.push(kind);
        }
    }
    found
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(bin);
        let Ok(meta) = std::fs::metadata(&candidate) else { continue };
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return Some(candidate);
    }
    None
}

pub fn build_prompt(input: &ReviewInput) -> String {
    format!(
        "你是 AI 编码协作评审员。下面是用户与 AI 编码助手的两轮交互摘要与客观指标。\n\
请判断本轮用户为什么需要再次发言（返工），并只输出一个 JSON 对象，不要输出其他文字。格式：\n\
{{\"attribution\":\"UnclearPrompt|ModelMisread|ToolFailure|ScopeChange|None\",\"why\":\"...\",\"missing\":[\"...\"],\"model_issues\":[\"...\"],\"rewrite\":\"...\",\"rule\":\"...\"}}\n\
归因含义：UnclearPrompt=用户指令缺信息；ModelMisread=指令清楚但模型理解错/做偏；ToolFailure=工具或环境失败导致；ScopeChange=用户在改需求，不是质量问题。\n\
missing 写用户指令缺的约束或素材；model_issues 写模型做得不好的地方；rewrite 给一版可直接使用的改写指令（中文）；rule 给一条可写进 AGENTS.md 的规则，没有就写 null。\n\n\
【上一轮用户指令】\n{}\n\n【上一轮模型回答（截断）】\n{}\n\n【上一轮工具结果】\n{}\n\n【本轮用户指令】\n{}\n\n【客观指标】\n{}\n\n【规则版初步归因】\n{}\n",
        input.prev_prompt,
        input.prev_assistant,
        input.prev_tool_summary,
        input.prompt,
        input.metrics_summary,
        input.rule_attribution.map(|k| k.label()).unwrap_or("无")
    )
}

/// 从模型输出里抠出 JSON（容忍前后有说明文字或 ```json 包裹）
pub fn parse_output(raw: &str) -> Result<ReviewOutput, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<ReviewOutput>(trimmed) {
        return Ok(v);
    }
    if let (Some(a), Some(b)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if b > a {
            if let Ok(v) = serde_json::from_str::<ReviewOutput>(&trimmed[a..=b]) {
                return Ok(v);
            }
        }
    }
    Err(format!("模型输出不是合法 JSON：{}", text::truncate(trimmed, 120)))
}

/// 带超时的子进程调用；stdout/stderr 用独立线程读取，避免管道阻塞。失败时附上 stderr 末尾，方便定位环境问题。
pub fn run_with_timeout(program: &str, args: &[String], timeout_secs: u64) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动 {program}: {e}"))?;
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });
    let mut stderr = child.stderr.take();
    let err_reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });
    let err_tail = |e: String| -> String {
        let t = e.trim();
        if t.is_empty() {
            String::new()
        } else {
            let tail: String = t.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
            format!("；stderr：{}", tail.replace('\n', " | "))
        }
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().unwrap_or_default();
                let err = err_reader.join().unwrap_or_default();
                return if status.success() { Ok(out) } else { Err(format!("{program} 退出码 {status}{}", err_tail(err))) };
            }
            Ok(None) => {}
            Err(e) => return Err(format!("等待 {program} 失败: {e}")),
        }
        if start.elapsed() > Duration::from_secs(timeout_secs) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program} 超时（{timeout_secs}s）"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 评审结果缓存：~/.prompt-lens/cache/review/<key>.json
pub struct ReviewCache {
    dir: PathBuf,
}

impl ReviewCache {
    pub fn new() -> ReviewCache {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        ReviewCache { dir: PathBuf::from(home).join(".prompt-lens/cache/review") }
    }
    pub fn get(&self, key: &str) -> Option<ReviewOutput> {
        let p = self.dir.join(format!("{key}.json"));
        let s = std::fs::read_to_string(p).ok()?;
        serde_json::from_str(&s).ok()
    }
    pub fn put(&self, key: &str, out: &ReviewOutput) {
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(s) = serde_json::to_string_pretty(out) {
            let _ = std::fs::write(self.dir.join(format!("{key}.json")), s);
        }
    }
}

/// 挑选要评审的轮次：疑似返工优先，其次高工具调用、超长回答、被放弃
pub fn select_turns(_sessions: &[crate::schema::Session], metrics: &[crate::metrics::SessionMetrics], sample: usize) -> Vec<(String, usize)> {
    let mut scored: Vec<(i64, String, usize)> = Vec::new();
    for m in metrics {
        for (i, t) in m.turns.iter().enumerate() {
            let mut score = 0i64;
            if t.is_rework {
                score += 100;
                score += (t.attribution.as_ref().map(|a| a.confidence).unwrap_or(0.0) * 50.0) as i64;
            }
            if t.tool_calls >= 8 {
                score += 20;
            }
            if t.assistant_chars > 4000 {
                score += 10;
            }
            if matches!(t.outcome, crate::schema::Outcome::Abandoned | crate::schema::Outcome::Error) {
                score += 15;
            }
            if score > 0 {
                scored.push((score, m.session_id.clone(), i));
            }
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    scored.into_iter().take(sample).map(|(_, s, i)| (s, i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_in_prose() {
        let raw = "好的，结果如下：\n```json\n{\"attribution\":\"ToolFailure\",\"why\":\"x\"}\n```";
        let out = parse_output(raw).unwrap();
        assert_eq!(out.attribution, Some(AttrKind::ToolFailure));
    }
}
