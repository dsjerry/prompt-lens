pub mod claude;
pub mod codex;
pub mod cursor;
pub mod dsh;
pub mod gemini;
pub mod generic;
pub mod opencode;
pub mod registry;
pub mod zcode;
pub(crate) mod util;

#[cfg(test)]
pub(crate) mod testutil;

pub use claude::ClaudeAdapter;
pub use codex::CodexAdapter;
pub use cursor::CursorAdapter;
pub use dsh::DshAdapter;
pub use gemini::GeminiAdapter;
pub use generic::GenericAdapter;
pub use opencode::OpencodeAdapter;
pub use zcode::ZcodeAdapter;
