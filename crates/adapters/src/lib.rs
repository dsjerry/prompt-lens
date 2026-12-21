pub mod claude;
pub mod dsh;
pub mod generic;
pub mod opencode;
pub mod registry;

pub use claude::ClaudeAdapter;
pub use dsh::DshAdapter;
pub use generic::GenericAdapter;
pub use opencode::OpencodeAdapter;
