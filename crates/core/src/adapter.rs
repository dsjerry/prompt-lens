//! Adapter 接口：core 定义，各家 adapter 实现。分析层不接触这里以外的任何解析细节。

use crate::schema::Session;

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// 只扫描此时间（epoch ms）之后修改过的会话；None 表示不限制
    pub since_ms: Option<i64>,
    /// 项目名子串过滤（不区分大小写）
    pub project_filter: Option<String>,
    /// 单个会话文件最多读取的行数，超出截断并记录 warning
    pub max_lines: usize,
    /// 仅 generic adapter 使用：用户显式传入的文件或目录
    pub extra_paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DetectResult {
    pub installed: bool,
    pub roots: Vec<String>,
    pub note: Option<String>,
}

/// 一个待解析会话的定位信息。`path` 是文件路径；`key` 是 adapter 内部的选择器
/// （例如 OpenCode 用它存 session id，文件型 adapter 它等于 path）。
#[derive(Debug, Clone)]
pub struct RawSession {
    pub path: String,
    pub key: String,
    pub mtime_ms: Option<i64>,
    pub size_bytes: u64,
}

pub trait Adapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn detect(&self) -> Result<DetectResult, String>;
    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String>;
    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String>;
}

pub fn matches_project(project: Option<&str>, filter: Option<&str>) -> bool {
    match filter {
        None => true,
        Some(f) => match project {
            Some(p) => p.to_lowercase().contains(&f.to_lowercase()),
            None => false,
        },
    }
}

pub fn file_mtime_ms(path: &std::path::Path) -> Option<i64> {
    let meta = std::fs::metadata(path).ok()?;
    let t = meta.modified().ok()?;
    let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(d.as_millis() as i64)
}

pub fn file_size(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}
