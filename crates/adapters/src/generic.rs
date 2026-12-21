//! 通用兜底：用户显式传入的 jsonl 文件或目录，按 Claude 风格 / `{role,content}` 猜测解析。

use prompt_lens_core::adapter::{file_mtime_ms, file_size, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::Session;
use std::io::BufReader;
use std::path::Path;

pub struct GenericAdapter;

impl Adapter for GenericAdapter {
    fn id(&self) -> &'static str {
        "generic"
    }

    fn detect(&self) -> Result<DetectResult, String> {
        Ok(DetectResult { installed: true, roots: vec![], note: Some("需要 --path 指定 jsonl 文件或目录".to_string()) })
    }

    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
        let mut out = Vec::new();
        for p in &opts.extra_paths {
            let path = Path::new(p);
            if path.is_file() {
                out.push(raw_of(path));
            } else if path.is_dir() {
                let Ok(entries) = std::fs::read_dir(path) else { continue };
                for e in entries.flatten() {
                    let f = e.path();
                    if f.extension().map(|x| x == "jsonl" || x == "json" || x == "ndjson").unwrap_or(false) {
                        out.push(raw_of(&f));
                    }
                }
            } else {
                return Err(format!("路径不存在：{p}"));
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String> {
        let f = std::fs::File::open(&raw.path).map_err(|e| format!("打开 {} 失败：{e}", raw.path))?;
        let id = Path::new(&raw.path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "generic".to_string());
        let mut s = crate::claude::parse_jsonl(BufReader::new(f), "generic", &id, &raw.path, opts.max_lines);
        s.push_warn("由 generic adapter 猜测解析，指标可能不完整".to_string());
        if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
            return Err("项目不匹配（已跳过）".to_string());
        }
        Ok(s)
    }
}

fn raw_of(path: &Path) -> RawSession {
    let key = path.display().to_string();
    RawSession { path: key.clone(), key, mtime_ms: file_mtime_ms(path), size_bytes: file_size(path) }
}
