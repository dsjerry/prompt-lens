# examples/generic

`golden-session.jsonl` 是完全合成的脱敏样例（用户 `alice`、项目 `generic-demo`、2 轮对话、3 次工具调用、1 次失败、一次含纠正词的返工），用于 `crates/adapters/tests/generic_golden.rs` 的 golden 测试；不包含任何真实会话内容。

解析验证：

```bash
cargo test -p prompt-lens-adapters --test generic_golden
# 或用 CLI 直接看：
cargo run --release -- scan --source generic --path examples/generic
```
