//! 路径脱敏的对外入口（报告默认开启）。

pub fn redact(s: &str) -> String {
    crate::text::redact_paths(s)
}
