//! 统一 schema：所有 adapter 的输出都归一化到这里，分析层只认这些类型。

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    #[default]
    Unknown,
    Done,
    Abandoned,
    Error,
}

impl Outcome {
    pub fn label(&self) -> &'static str {
        match self {
            Outcome::Done => "完成",
            Outcome::Abandoned => "放弃",
            Outcome::Error => "出错",
            Outcome::Unknown => "未知",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub enum AttrKind {
    #[default]
    None,
    UnclearPrompt,
    ModelMisread,
    ToolFailure,
    ScopeChange,
}

impl AttrKind {
    pub const ALL: [AttrKind; 5] = [
        AttrKind::None,
        AttrKind::UnclearPrompt,
        AttrKind::ModelMisread,
        AttrKind::ToolFailure,
        AttrKind::ScopeChange,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            AttrKind::None => "未归因",
            AttrKind::UnclearPrompt => "需求不清",
            AttrKind::ModelMisread => "模型理解偏差",
            AttrKind::ToolFailure => "工具失败",
            AttrKind::ScopeChange => "需求变更",
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            AttrKind::None => "none",
            AttrKind::UnclearPrompt => "unclear_prompt",
            AttrKind::ModelMisread => "model_misread",
            AttrKind::ToolFailure => "tool_failure",
            AttrKind::ScopeChange => "scope_change",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    #[default]
    Unknown,
    Success,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
    /// 缓存命中比：cache_read / (cache_read + input)
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let denom = self.cache_read + self.input;
        if denom == 0 {
            None
        } else {
            Some(self.cache_read as f64 / denom as f64)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub name: String,
    pub status: ToolStatus,
    pub duration_ms: Option<u64>,
    pub error_detail: Option<String>,
}

impl ToolCall {
    pub fn new(name: impl Into<String>) -> Self {
        ToolCall { name: name.into(), status: ToolStatus::Unknown, duration_ms: None, error_detail: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attribution {
    pub kind: AttrKind,
    pub confidence: f32,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub index: usize,
    pub user_prompt: String,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub assistant_text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub outcome: Outcome,
    pub attribution: Option<Attribution>,
}

impl Turn {
    pub fn new(index: usize) -> Self {
        Turn {
            index,
            user_prompt: String::new(),
            started_at: None,
            ended_at: None,
            assistant_text: String::new(),
            tool_calls: Vec::new(),
            usage: Usage::default(),
            outcome: Outcome::Unknown,
            attribution: None,
        }
    }

    pub fn append_prompt(&mut self, s: &str) {
        if self.user_prompt.is_empty() {
            self.user_prompt.push_str(s);
        } else {
            self.user_prompt.push_str("\n\n");
            self.user_prompt.push_str(s);
        }
    }

    pub fn append_assistant(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if !self.assistant_text.is_empty() {
            self.assistant_text.push('\n');
        }
        self.assistant_text.push_str(s);
    }

    pub fn tool_errors(&self) -> usize {
        self.tool_calls.iter().filter(|c| c.status == ToolStatus::Error).count()
    }

    pub fn duration_ms(&self) -> Option<u64> {
        match (self.started_at, self.ended_at) {
            (Some(a), Some(b)) if b >= a => Some((b - a) as u64),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub schema_version: u32,
    pub id: String,
    pub source: String,
    pub path: String,
    pub project: Option<String>,
    pub model: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub turns: Vec<Turn>,
    pub usage: Usage,
    pub warnings: Vec<String>,
}

impl Session {
    pub fn new(source: &str, id: impl Into<String>, path: impl Into<String>) -> Self {
        Session {
            schema_version: SCHEMA_VERSION,
            id: id.into(),
            source: source.to_string(),
            path: path.into(),
            project: None,
            model: None,
            started_at: None,
            ended_at: None,
            turns: Vec::new(),
            usage: Usage::default(),
            warnings: Vec::new(),
        }
    }

    pub fn push_warn(&mut self, msg: impl Into<String>) {
        self.warnings.push(msg.into());
    }

    /// 合并没有用户输入的续写轮、回填会话级 usage 与时间范围，并重新编号。
    pub fn finalize(&mut self) {
        // 没有用户输入但有模型输出的轮次（如自动重试、续写）并入上一轮
        let mut merged: Vec<Turn> = Vec::with_capacity(self.turns.len());
        for t in self.turns.drain(..) {
            if t.user_prompt.trim().is_empty() && !merged.is_empty() && (!t.assistant_text.is_empty() || !t.tool_calls.is_empty()) {
                let last = merged.last_mut().unwrap();
                last.append_assistant(&t.assistant_text);
                last.tool_calls.extend(t.tool_calls);
                last.usage.add(&t.usage);
                last.ended_at = t.ended_at.or(last.ended_at);
                if t.outcome != Outcome::Unknown {
                    last.outcome = t.outcome;
                }
            } else {
                merged.push(t);
            }
        }
        self.turns = merged;
        self.turns.retain(|t| !t.user_prompt.trim().is_empty() || !t.assistant_text.is_empty() || !t.tool_calls.is_empty());
        for (i, t) in self.turns.iter_mut().enumerate() {
            t.index = i;
        }
        let mut usage = Usage::default();
        for t in &self.turns {
            usage.add(&t.usage);
        }
        // 会话级用量优先：adapter 已给出则沿用，否则用轮次汇总
        if self.usage.total() == 0 {
            self.usage = usage;
        }
        if self.started_at.is_none() {
            self.started_at = self.turns.iter().filter_map(|t| t.started_at).min();
        }
        if self.ended_at.is_none() {
            self.ended_at = self.turns.iter().filter_map(|t| t.ended_at).max();
        }
    }

    pub fn duration_ms(&self) -> Option<u64> {
        match (self.started_at, self.ended_at) {
            (Some(a), Some(b)) if b >= a => Some((b - a) as u64),
            _ => None,
        }
    }
}
