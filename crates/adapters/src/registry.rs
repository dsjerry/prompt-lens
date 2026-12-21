use prompt_lens_core::adapter::Adapter;

pub fn all() -> Vec<Box<dyn Adapter>> {
    vec![
        Box::new(crate::dsh::DshAdapter),
        Box::new(crate::opencode::OpencodeAdapter),
        Box::new(crate::claude::ClaudeAdapter),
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
            "generic" => chosen.push(Box::new(crate::generic::GenericAdapter)),
            other => unknown.push(other.to_string()),
        }
    }
    (chosen, unknown)
}
