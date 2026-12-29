use prompt_lens_core::adapter::Adapter;

pub fn all() -> Vec<Box<dyn Adapter>> {
    vec![
        Box::new(crate::dsh::DshAdapter),
        Box::new(crate::opencode::OpencodeAdapter),
        Box::new(crate::claude::ClaudeAdapter),
        Box::new(crate::codex::CodexAdapter),
        Box::new(crate::gemini::GeminiAdapter),
        Box::new(crate::cursor::CursorAdapter),
        Box::new(crate::zcode::ZcodeAdapter),
        Box::new(crate::generic::GenericAdapter),
    ]
}

/// 按 id 选 adapter；返回 (选中的, 未知的 id)
pub fn by_ids(ids: &[String]) -> (Vec<Box<dyn Adapter>>, Vec<String>) {
    let mut chosen = Vec::new();
    let mut unknown = Vec::new();
    for id in ids {
        match id.as_str() {
            "dsh" => chosen.push(Box::new(crate::dsh::DshAdapter) as Box<dyn Adapter>),
            "opencode" => chosen.push(Box::new(crate::opencode::OpencodeAdapter)),
            "claude-code" | "claude" => chosen.push(Box::new(crate::claude::ClaudeAdapter)),
            "codex" => chosen.push(Box::new(crate::codex::CodexAdapter)),
            "gemini-cli" | "gemini" => chosen.push(Box::new(crate::gemini::GeminiAdapter)),
            "cursor" => chosen.push(Box::new(crate::cursor::CursorAdapter)),
            "zcode" => chosen.push(Box::new(crate::zcode::ZcodeAdapter)),
            "generic" => chosen.push(Box::new(crate::generic::GenericAdapter)),
            other => unknown.push(other.to_string()),
        }
    }
    (chosen, unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_contains_all_sources() {
        let ids: Vec<&str> = all().iter().map(|a| a.id()).collect();
        for expected in ["dsh", "opencode", "claude-code", "codex", "gemini-cli", "cursor", "zcode", "generic"] {
            assert!(ids.contains(&expected), "missing {expected} in {ids:?}");
        }
        let (chosen, unknown) = by_ids(&[
            "codex".to_string(),
            "gemini-cli".to_string(),
            "cursor".to_string(),
            "nope".to_string(),
        ]);
        let chosen_ids: Vec<&str> = chosen.iter().map(|a| a.id()).collect();
        assert_eq!(chosen_ids, vec!["codex", "gemini-cli", "cursor"]);
        assert_eq!(unknown, vec!["nope".to_string()]);
    }
}
