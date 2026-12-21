//! Gemini CLI / Cursor best-effort 解析共用的小工具。

use prompt_lens_core::text;
use serde_json::Value;

/// 时间戳字段：ISO 8601 字符串，或 epoch 毫秒/秒数字
pub fn ts_ms(v: &Value) -> Option<i64> {
    if let Some(s) = v.as_str() {
        return text::iso_to_ms(s);
    }
    let n = v.as_i64()?;
    if n > 100_000_000_000 {
        Some(n)
    } else if n > 0 {
        // 10 位秒级时间戳
        Some(n * 1000)
    } else {
        None
    }
}

/// 把 content / parts / tool 输出等统一成文本
pub fn text_of(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return None;
        }
        return Some(s.to_string());
    }
    let arr = v.as_array()?;
    let mut out: Vec<String> = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            if !s.trim().is_empty() {
                out.push(s.to_string());
            }
        } else if let Some(s) = item["text"].as_str() {
            if !s.trim().is_empty() {
                out.push(s.to_string());
            }
        } else if let Some(s) = item["content"].as_str() {
            if !s.trim().is_empty() {
                out.push(s.to_string());
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out.join("\n"))
    }
}

/// 常见工具状态字符串映射
pub fn tool_status_str(status: Option<&str>) -> Option<prompt_lens_core::schema::ToolStatus> {
    use prompt_lens_core::schema::ToolStatus;
    let s = status?.trim().to_lowercase();
    match s.as_str() {
        "" => None,
        "success" | "succeeded" | "completed" | "complete" | "ok" | "done" => Some(ToolStatus::Success),
        "error" | "failed" | "failure" | "errored" => Some(ToolStatus::Error),
        "cancelled" | "canceled" | "aborted" | "interrupted" => Some(ToolStatus::Cancelled),
        _ => None,
    }
}

/// 去除 Gemini / Cursor 中偶尔混入的系统注入前缀
pub fn is_injected(s: &str) -> bool {
    let t = s.trim_start();
    t.starts_with("<system-reminder>")
        || t.starts_with("<environment_context>")
        || t.starts_with("<user_instructions>")
        || t.starts_with("<command-name>")
        || t.starts_with("Caveat:")
}

/// 在任意 JSON 结构中寻找「最像消息列表」的数组（best-effort，用于 Cursor 形态不明的数据）
pub fn find_best_message_array<'a>(v: &'a Value) -> Option<Vec<&'a Value>> {
    let mut best: Option<(usize, Vec<&'a Value>)> = None;
    let mut stack: Vec<&Value> = vec![v];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 20_000 {
            break;
        }
        match cur {
            Value::Object(map) => {
                for (k, val) in map {
                    if let Value::Array(arr) = val {
                        let kl = k.to_lowercase();
                        let key_hint = matches!(
                            kl.as_str(),
                            "messages" | "bubbles" | "conversation" | "history" | "chat" | "turns" | "entries" | "items"
                        );
                        let score = arr.iter().filter(|item| is_message_like(item)).count();
                        if score > 0 && (key_hint || best.is_none()) {
                            let take = match &best {
                                Some((bs, b)) => score > *bs || (score == *bs && arr.len() > b.len()),
                                None => true,
                            };
                            if take {
                                best = Some((score, arr.iter().collect()));
                            }
                        }
                    }
                    stack.push(val);
                }
            }
            Value::Array(arr) => {
                for val in arr {
                    stack.push(val);
                }
            }
            _ => {}
        }
    }
    best.map(|(_, v)| v)
}

fn is_message_like(item: &Value) -> bool {
    if !item.is_object() {
        return false;
    }
    let has_role = item["role"].is_string()
        || item["type"].is_string()
        || item["type"].is_number()
        || item["sender"].is_string()
        || item["author"].is_string();
    let has_body = item["text"].is_string()
        || item["content"].is_string()
        || item["content"].is_array()
        || item["message"].is_string();
    has_role && has_body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_and_text_helpers() {
        assert_eq!(ts_ms(&serde_json::json!("2026-01-01T00:00:00Z")), Some(1767225600000));
        assert_eq!(ts_ms(&serde_json::json!(1767225600000i64)), Some(1767225600000));
        assert_eq!(ts_ms(&serde_json::json!(1767225600i64)), Some(1767225600000));
        assert_eq!(text_of(&serde_json::json!([{"text":"a"},{"text":"b"}])).as_deref(), Some("a\nb"));
        assert!(is_injected("<system-reminder>x"));
    }
}
