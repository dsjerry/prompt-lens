//! generic adapter 的 golden 样例测试：验证合成脱敏样例的解析与关键字段。
//!
//! 样例在 `examples/generic/golden-session.jsonl`，不包含任何真实会话内容。

use prompt_lens_adapters::generic::GenericAdapter;
use prompt_lens_core::adapter::{Adapter, ScanOptions};
use prompt_lens_core::metrics;
use prompt_lens_core::schema::{AttrKind, Outcome, Session, ToolStatus};
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn options_for(extra_paths: Vec<String>) -> ScanOptions {
    ScanOptions {
        since_ms: None,
        project_filter: None,
        max_lines: 10_000,
        extra_paths,
    }
}

fn parse_golden() -> Session {
    let path = repo_root().join("examples/generic/golden-session.jsonl");
    assert!(path.is_file(), "golden 样例不存在：{}", path.display());
    let adapter = GenericAdapter;
    let det = adapter.detect().expect("generic detect 应成功");
    assert!(det.installed);

    let opts = options_for(vec![path.display().to_string()]);
    let raws = adapter.list(&opts).expect("generic list 应成功");
    assert_eq!(raws.len(), 1, "应只发现 1 个 golden jsonl");
    assert_eq!(raws[0].path, path.display().to_string());

    adapter.parse(&raws[0], &opts).expect("generic parse 应成功")
}

#[test]
fn golden_generic_parses_turns_and_key_fields() {
    let s = parse_golden();

    assert_eq!(s.source, "generic");
    assert_eq!(s.id, "golden-generic-001");
    assert_eq!(s.project.as_deref(), Some("generic-demo"));
    assert_eq!(s.model.as_deref(), Some("golden-model"));
    assert!(s.path.ends_with("examples/generic/golden-session.jsonl"));
    assert!(
        s.warnings.iter().any(|w| w.contains("generic adapter")),
        "generic 猜测解析应留下 warning：{:?}",
        s.warnings
    );

    assert_eq!(s.turns.len(), 2, "应有 2 轮");
    assert_eq!(s.usage.input, 3000);
    assert_eq!(s.usage.output, 350);
    assert_eq!(s.usage.cache_read, 1100);
    assert_eq!(s.usage.cache_write, 70);
    assert_eq!(s.duration_ms(), Some(75_000));

    // 第一轮：1 次成功工具调用，usage 合并两条 assistant 消息
    let t0 = &s.turns[0];
    assert_eq!(t0.user_prompt, "请修改 src/lib.rs，修好解析问题，并运行 cargo test 验证。");
    assert!(t0.assistant_text.contains("好的，我先看一下"));
    assert!(t0.assistant_text.contains("已修复 src/lib.rs，测试通过。"));
    assert_eq!(t0.tool_calls.len(), 1);
    assert_eq!(t0.tool_calls[0].name, "Read");
    assert_eq!(t0.tool_calls[0].status, ToolStatus::Success);
    assert_eq!(t0.tool_calls[0].duration_ms, Some(1_000));
    assert_eq!(t0.tool_errors(), 0);
    assert_eq!(t0.outcome, Outcome::Done);
    assert_eq!(t0.usage.input, 2100);
    assert_eq!(t0.usage.output, 200);
    assert_eq!(t0.usage.cache_read, 800);
    assert_eq!(t0.usage.cache_write, 50);

    // 第二轮：2 次工具调用，其中 Bash 失败
    let t1 = &s.turns[1];
    assert!(t1.user_prompt.contains("不对，还是不行"));
    assert!(t1.assistant_text.contains("抱歉，我重新检查。"));
    assert!(t1.assistant_text.contains("定位到边界条件问题"));
    assert_eq!(t1.tool_calls.len(), 2);
    assert_eq!(t1.tool_calls[0].name, "Read");
    assert_eq!(t1.tool_calls[0].status, ToolStatus::Success);
    assert_eq!(t1.tool_calls[1].name, "Bash");
    assert_eq!(t1.tool_calls[1].status, ToolStatus::Error);
    assert_eq!(t1.tool_calls[1].duration_ms, Some(3_000));
    assert!(t1.tool_calls[1]
        .error_detail
        .as_deref()
        .unwrap_or("")
        .contains("error: test failed"));
    assert_eq!(t1.tool_errors(), 1);
    assert_eq!(t1.outcome, Outcome::Done);
    assert_eq!(t1.usage.input, 900);
    assert_eq!(t1.usage.output, 150);
    assert_eq!(t1.usage.cache_read, 300);
    assert_eq!(t1.usage.cache_write, 20);
}

#[test]
fn golden_generic_metrics_detect_rework_and_attribution() {
    let mut sessions = vec![parse_golden()];
    let metrics = metrics::analyze(&mut sessions);
    assert_eq!(metrics.len(), 1);
    let m = &metrics[0];
    assert_eq!(m.turn_count(), 2);
    assert_eq!(m.rework_count(), 1, "第二轮含纠正词，应判为疑似返工");
    assert!(m.turns[1].is_rework);
    assert!(m.turns[1]
        .rework_evidence
        .iter()
        .any(|e| e.contains("纠正词")));
    assert_eq!(m.tool_calls(), 3);
    assert_eq!(m.tool_errors(), 1);
    assert_eq!(
        sessions[0].turns[1].attribution.as_ref().map(|a| a.kind),
        Some(AttrKind::ModelMisread)
    );
}

#[test]
fn generic_adapter_tolerates_bad_lines() {
    let dir = std::env::temp_dir();
    let file = dir.join(format!(
        "prompt-lens-generic-bad-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = concat!(
        r#"{"role":"user","content":"hello"}"#,
        "\n",
        "not json at all\n",
        r#"{"role":"assistant","content":"world"}"#,
        "\n"
    );
    std::fs::write(&file, content).unwrap();

    let adapter = GenericAdapter;
    let opts = options_for(vec![file.display().to_string()]);
    let raws = adapter.list(&opts).unwrap();
    assert_eq!(raws.len(), 1);
    let s = adapter.parse(&raws[0], &opts).unwrap();
    let _ = std::fs::remove_file(&file);

    assert_eq!(s.turns.len(), 1);
    assert!(s.turns[0].assistant_text.contains("world"));
    assert!(
        s.warnings.iter().any(|w| w.contains("1 行无法解析")),
        "坏行应记入 warning：{:?}",
        s.warnings
    );
}
