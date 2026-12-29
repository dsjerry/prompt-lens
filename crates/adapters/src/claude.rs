//! Claude Code 风格 jsonl 解析器（也被 generic adapter 复用）。
//!
//! 每行一个事件：`{type:"user"|"assistant", message:{content, usage}, sessionId, cwd, timestamp}`。
//! `message.content` 为字符串或块数组（text / tool_use / tool_result）。
//! 带 `uuid` / `parentUuid` 时按事件树取最后叶子的祖先链还原主线，处理分支、摘要与压缩后的多根链；
//! 同时兼容简化的 `{role, content}` 行。

use prompt_lens_core::adapter::{file_mtime_ms, file_size, Adapter, DetectResult, RawSession, ScanOptions};
use prompt_lens_core::schema::{Session, ToolCall, ToolStatus, Turn, Usage};
use prompt_lens_core::text;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct ClaudeAdapter;

fn root() -> Result<PathBuf, String> {
    text::home_dir()
        .map(|h| h.join(".claude").join("projects"))
        .ok_or_else(|| "HOME / USERPROFILE 未设置".to_string())
}

pub fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(root) else { return out };
    for d in dirs.flatten() {
        let p = d.path();
        if !p.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&p) else { continue };
        for f in files.flatten() {
            let fp = f.path();
            if fp.extension().map(|e| e == "jsonl").unwrap_or(false) {
                out.push(fp);
            }
        }
    }
    out.sort();
    out
}

impl Adapter for ClaudeAdapter {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn detect(&self) -> Result<DetectResult, String> {
        let r = root()?;
        let installed = r.is_dir();
        let count = if installed { list_files(&r).len() } else { 0 };
        Ok(DetectResult { installed, roots: vec![r.display().to_string()], note: Some(format!("{count} 个会话文件")) })
    }

    fn list(&self, opts: &ScanOptions) -> Result<Vec<RawSession>, String> {
        let r = root()?;
        let mut out = Vec::new();
        for path in list_files(&r) {
            let mtime = file_mtime_ms(&path);
            if let (Some(since), Some(m)) = (opts.since_ms, mtime) {
                if m < since {
                    continue;
                }
            }
            if let Some(f) = &opts.project_filter {
                let key = path.display().to_string().to_lowercase();
                if !key.contains(&f.to_lowercase()) {
                    continue;
                }
            }
            let key = path.display().to_string();
            out.push(RawSession { path: key.clone(), key, mtime_ms: mtime, size_bytes: file_size(&path) });
        }
        Ok(out)
    }

    fn parse(&self, raw: &RawSession, opts: &ScanOptions) -> Result<Session, String> {
        let f = std::fs::File::open(&raw.path).map_err(|e| format!("打开 {} 失败：{e}", raw.path))?;
        let id = Path::new(&raw.path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "claude".to_string());
        let s = parse_jsonl(BufReader::new(f), "claude-code", &id, &raw.path, opts.max_lines);
        if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
            return Err("项目不匹配（已跳过）".to_string());
        }
        Ok(s)
    }
}

fn is_noise(s: &str) -> bool {
    let t = s.trim_start();
    t.starts_with("<command-name>") || t.starts_with("<local-command") || t.starts_with("<system-reminder>") || t.starts_with("Caveat:")
}

fn text_of(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    content
        .as_array()
        .map(|a| a.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
}

struct Row {
    idx: usize,
    uuid: Option<String>,
    parent_uuid: Option<String>,
    value: Value,
}

fn dsu_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn dsu_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = dsu_find(parent, a);
    let rb = dsu_find(parent, b);
    if ra != rb {
        parent[ra] = rb;
    }
}

/// 按 uuid / parentUuid 还原主线顺序。
///
/// - 有 uuid 的行组成若干棵树：每个连通分量取文件顺序中的最后一个叶子，沿 parentUuid 回溯到根再反转，
///   其他分支不进入结果。
/// - 压缩后的会话可能从新的根开始（parentUuid 为 null 或指向缺失的 uuid），不同分量按最早出现位置排序，
///   仍全部保留；没有 uuid 的简化行/摘要行作为独立分量按原文件位置插入。
/// - 整份文件没有 uuid 时直接保持原文件顺序。
fn order_rows(rows: Vec<Row>) -> Vec<Value> {
    if rows.is_empty() {
        return Vec::new();
    }
    if rows.iter().all(|r| r.uuid.is_none()) {
        return rows.into_iter().map(|r| r.value).collect();
    }

    let mut by_uuid: HashMap<&str, usize> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        if let Some(u) = r.uuid.as_deref() {
            by_uuid.insert(u, i);
        }
    }
    let mut parent_of: Vec<Option<usize>> = vec![None; rows.len()];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut dsu: Vec<usize> = (0..rows.len()).collect();
    for (i, r) in rows.iter().enumerate() {
        if r.uuid.is_none() {
            continue;
        }
        if let Some(p) = r.parent_uuid.as_deref() {
            if let Some(&pi) = by_uuid.get(p) {
                if pi != i {
                    parent_of[i] = Some(pi);
                    children[pi].push(i);
                    dsu_union(&mut dsu, i, pi);
                }
            }
        }
    }

    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..rows.len() {
        let root = dsu_find(&mut dsu, i);
        groups.entry(root).or_default().push(i);
    }

    let mut components: Vec<(usize, Vec<usize>)> = Vec::with_capacity(groups.len());
    for (_, mut nodes) in groups {
        nodes.sort_unstable();
        let key = rows[nodes[0]].idx;
        let leaf = nodes
            .iter()
            .copied()
            .filter(|&i| children[i].is_empty())
            .max_by_key(|&i| rows[i].idx)
            .unwrap_or_else(|| *nodes.iter().max_by_key(|&&i| rows[i].idx).unwrap());
        let mut chain = Vec::new();
        let mut seen: HashMap<usize, ()> = HashMap::new();
        let mut cur = Some(leaf);
        while let Some(i) = cur {
            if seen.insert(i, ()).is_some() {
                break;
            }
            chain.push(i);
            cur = parent_of[i];
        }
        chain.reverse();
        components.push((key, chain));
    }
    components.sort_by_key(|(key, _)| *key);

    let mut slots: Vec<Option<Row>> = rows.into_iter().map(Some).collect();
    let mut out = Vec::new();
    for (_, chain) in components {
        for i in chain {
            if let Some(row) = slots[i].take() {
                out.push(row.value);
            }
        }
    }
    out
}

/// 解析 Claude Code 风格的 jsonl 流
pub fn parse_jsonl(reader: impl BufRead, source: &str, id: &str, path: &str, max_lines: usize) -> Session {
    let mut session = Session::new(source, id, path);
    let mut rows: Vec<Row> = Vec::new();
    let (mut lines, mut bad, mut truncated) = (0usize, 0usize, false);
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                session.push_warn(format!("读取中断：{e}"));
                break;
            }
        };
        lines += 1;
        if lines > max_lines {
            truncated = true;
            break;
        }
        let v: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                bad += 1;
                continue;
            }
        };
        let uuid = v.get("uuid").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
        let parent_uuid = v.get("parentUuid").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
        rows.push(Row { idx: rows.len(), uuid, parent_uuid, value: v });
    }

    let mut call_index: HashMap<String, (usize, usize, i64)> = HashMap::new();
    for v in order_rows(rows) {
        if let Some(cwd) = v["cwd"].as_str() {
            session.project = Some(text::basename(cwd));
        }
        if let Some(sid) = v["sessionId"].as_str() {
            session.id = sid.to_string();
        }
        let ts = v["timestamp"].as_str().and_then(text::iso_to_ms);
        if let Some(t) = ts {
            if session.started_at.is_none() {
                session.started_at = Some(t);
            }
            session.ended_at = Some(t);
        }
        let role = v["type"].as_str().or_else(|| v["role"].as_str()).unwrap_or("");
        let msg = &v["message"];
        let content = if msg.is_object() { &msg["content"] } else { &v["content"] };
        match role {
            "user" => {
                if v["isMeta"].as_bool().unwrap_or(false) {
                    continue;
                }
                let mut texts = Vec::new();
                if let Some(items) = content.as_array() {
                    for item in items {
                        match item["type"].as_str().unwrap_or("") {
                            "text" => {
                                if let Some(s) = item["text"].as_str() {
                                    texts.push(s.to_string());
                                }
                            }
                            "tool_result" => {
                                let id = item["tool_use_id"].as_str().unwrap_or("");
                                let is_err = item["is_error"].as_bool().unwrap_or(false);
                                let detail = text_of(&item["content"]).map(|s| text::truncate(&s, 200));
                                if let Some((ti, ci, ct)) = call_index.get(id).copied() {
                                    if let Some(turn) = session.turns.get_mut(ti) {
                                        if let Some(call) = turn.tool_calls.get_mut(ci) {
                                            call.status = if is_err { ToolStatus::Error } else { ToolStatus::Success };
                                            if is_err {
                                                call.error_detail = detail;
                                            }
                                            if let Some(rt) = ts {
                                                if rt >= ct {
                                                    call.duration_ms = Some((rt - ct) as u64);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                } else if let Some(s) = content.as_str() {
                    texts.push(s.to_string());
                }
                let joined = texts.join("\n");
                if !joined.trim().is_empty() && !is_noise(&joined) {
                    let mut turn = Turn::new(session.turns.len());
                    turn.user_prompt = joined;
                    turn.started_at = ts;
                    session.turns.push(turn);
                }
            }
            "assistant" => {
                if session.turns.is_empty() {
                    session.turns.push(Turn::new(0));
                }
                let ti = session.turns.len() - 1;
                // Claude Code 把 API 失败也写成一条 assistant 消息（isApiErrorMessage=true，模型名 <synthetic>），
                // 不计入正文、也不能算本轮完成——标记为 Error，否则余额不足/429 会被报告成「一切正常」。
                if v["isApiErrorMessage"].as_bool().unwrap_or(false) {
                    if let Some(t) = ts {
                        session.turns[ti].ended_at = Some(t);
                    }
                    session.turns[ti].outcome = prompt_lens_core::schema::Outcome::Error;
                    continue;
                }
                if let Some(m) = msg["model"].as_str() {
                    if session.model.is_none() {
                        session.model = Some(m.to_string());
                    }
                }
                if let Some(u) = msg.get("usage") {
                    session.turns[ti].usage.add(&Usage {
                        input: u["input_tokens"].as_u64().unwrap_or(0),
                        output: u["output_tokens"].as_u64().unwrap_or(0),
                        cache_read: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                        cache_write: u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                    });
                }
                if let Some(t) = ts {
                    session.turns[ti].ended_at = Some(t);
                }
                if let Some(s) = content.as_str() {
                    session.turns[ti].append_assistant(s);
                } else if let Some(items) = content.as_array() {
                    for item in items {
                        match item["type"].as_str().unwrap_or("") {
                            "text" => {
                                if let Some(s) = item["text"].as_str() {
                                    session.turns[ti].append_assistant(s);
                                }
                            }
                            "tool_use" => {
                                let name = item["name"].as_str().unwrap_or("?").to_string();
                                let id = item["id"].as_str().unwrap_or("").to_string();
                                let ci = session.turns[ti].tool_calls.len();
                                session.turns[ti].tool_calls.push(ToolCall::new(name));
                                if !id.is_empty() {
                                    call_index.insert(id, (ti, ci, ts.unwrap_or(0)));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // 没有 turn/end 事件：助手回复后没有挂起工具调用即视为完成
                if session.turns[ti].tool_calls.iter().all(|c| c.status != ToolStatus::Unknown) {
                    session.turns[ti].outcome = prompt_lens_core::schema::Outcome::Done;
                }
            }
            _ => {}
        }
    }
    if bad > 0 {
        session.push_warn(format!("{bad} 行无法解析"));
    }
    if truncated {
        session.push_warn(format!("超过 {max_lines} 行，已截断"));
    }
    // Claude 没有显式 turn/end：工具调用都已返回、或助手回复后无挂起调用，视为本轮完成
    for turn in session.turns.iter_mut() {
        if turn.outcome == prompt_lens_core::schema::Outcome::Unknown
            && (!turn.assistant_text.is_empty() || !turn.tool_calls.is_empty())
            && turn.tool_calls.iter().all(|c| c.status != ToolStatus::Unknown)
        {
            turn.outcome = prompt_lens_core::schema::Outcome::Done;
        }
    }
    session.finalize();
    session
}

#[cfg(test)]
mod tests {
    use super::*;
    use prompt_lens_core::schema::Outcome;
    use std::time::{Duration, Instant};

    const SAMPLE_BASIC: &str = include_str!("../../../examples/claude-code/basic-tools.jsonl");
    const SAMPLE_BRANCH: &str = include_str!("../../../examples/claude-code/branch-compact.jsonl");

    fn ms(iso: &str) -> i64 {
        text::iso_to_ms(iso).unwrap()
    }

    #[test]
    fn parses_claude_lines() {
        let input = concat!(
            r#"{"type":"user","sessionId":"s1","cwd":"/Users/x/Workspace/demo","timestamp":"2026-12-21T10:00:00Z","message":{"role":"user","content":"改 lib.rs"}}"#, "\n",
            r#"{"type":"assistant","sessionId":"s1","timestamp":"2026-12-21T10:00:05Z","message":{"role":"assistant","model":"m1","content":[{"type":"text","text":"好的"},{"type":"tool_use","id":"t1","name":"Edit","input":{}}],"usage":{"input_tokens":100,"output_tokens":20,"cache_read_input_tokens":300,"cache_creation_input_tokens":10}}}"#, "\n",
            r#"{"type":"user","sessionId":"s1","timestamp":"2026-12-21T10:00:09Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#, "\n"
        );
        let s = parse_jsonl(input.as_bytes(), "claude-code", "s1", "x.jsonl", 1000);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Success);
        assert_eq!(s.turns[0].usage.cache_read, 300);
        assert_eq!(s.turns[0].outcome, prompt_lens_core::schema::Outcome::Done);
    }

    #[test]
    fn sample_basic_tools_matches_expected_fields() {
        let s = parse_jsonl(SAMPLE_BASIC.as_bytes(), "claude-code", "fallback", "basic-tools.jsonl", 1000);
        assert_eq!(s.id, "sample-basic");
        assert_eq!(s.project.as_deref(), Some("demo-app"));
        assert_eq!(s.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(s.started_at, Some(ms("2026-12-21T10:00:00.000Z")));
        assert_eq!(s.ended_at, Some(ms("2026-12-21T10:00:23.000Z")));
        assert_eq!(s.turns.len(), 2);

        let t0 = &s.turns[0];
        assert_eq!(t0.user_prompt, "Add a hello command to main.rs");
        assert_eq!(t0.assistant_text, "I'll edit main.rs and run the tests.\nNow run the tests.\nFixed the failing test.");
        assert_eq!(t0.tool_calls.len(), 2);
        assert_eq!(t0.tool_calls[0].name, "Edit");
        assert_eq!(t0.tool_calls[0].status, ToolStatus::Success);
        assert_eq!(t0.tool_calls[0].duration_ms, Some(2000));
        assert_eq!(t0.tool_calls[0].error_detail, None);
        assert_eq!(t0.tool_calls[1].name, "Bash");
        assert_eq!(t0.tool_calls[1].status, ToolStatus::Error);
        assert_eq!(t0.tool_calls[1].duration_ms, Some(2000));
        assert_eq!(t0.tool_calls[1].error_detail.as_deref(), Some("exit code 1: test failed"));
        assert_eq!(t0.usage, Usage { input: 360, output: 90, cache_read: 700, cache_write: 10 });
        assert_eq!(t0.started_at, Some(ms("2026-12-21T10:00:00.000Z")));
        assert_eq!(t0.ended_at, Some(ms("2026-12-21T10:00:12.000Z")));
        assert_eq!(t0.outcome, Outcome::Done);

        let t1 = &s.turns[1];
        assert_eq!(t1.user_prompt, "Now summarize the change.");
        assert_eq!(t1.assistant_text, "Done: hello command added.");
        assert_eq!(t1.usage, Usage { input: 50, output: 12, cache_read: 80, cache_write: 4 });
        assert_eq!(t1.outcome, Outcome::Done);

        assert_eq!(s.usage, Usage { input: 410, output: 102, cache_read: 780, cache_write: 14 });
        assert_eq!(s.warnings, vec!["1 行无法解析".to_string()]);
    }

    #[test]
    fn sample_branch_compact_ignores_branch_and_summary() {
        let s = parse_jsonl(SAMPLE_BRANCH.as_bytes(), "claude-code", "fallback", "branch-compact.jsonl", 1000);
        assert_eq!(s.id, "sample-branch");
        assert_eq!(s.project.as_deref(), Some("compact-app"));
        assert_eq!(s.model.as_deref(), Some("claude-opus-4-1"));
        assert_eq!(s.turns.len(), 3);
        let prompts: Vec<&str> = s.turns.iter().map(|t| t.user_prompt.as_str()).collect();
        assert_eq!(prompts, vec!["Refactor the parser", "Add error handling", "Post-compaction: add a test"]);
        let replies: Vec<&str> = s.turns.iter().map(|t| t.assistant_text.as_str()).collect();
        assert_eq!(replies, vec!["Starting refactor.", "Error handling added.", "Test added."]);
        assert!(s.turns.iter().all(|t| t.outcome == Outcome::Done));
        assert_eq!(s.turns[0].usage, Usage { input: 60, output: 15, cache_read: 100, cache_write: 5 });
        assert_eq!(s.turns[1].usage, Usage { input: 80, output: 20, cache_read: 120, cache_write: 5 });
        assert_eq!(s.turns[2].usage, Usage { input: 40, output: 10, cache_read: 50, cache_write: 0 });
        assert_eq!(s.usage, Usage { input: 180, output: 45, cache_read: 270, cache_write: 10 });
        assert!(s.warnings.is_empty());
        let dump = serde_json::to_string(&s).unwrap();
        assert!(!dump.contains("Ignore this branch"));
        assert!(!dump.contains("Branch reply should not count"));
        assert!(!dump.contains("Conversation compacted"));
    }

    #[test]
    fn parent_chain_restores_order_and_tool_results() {
        let input = concat!(
            r#"{"type":"assistant","uuid":"a_final","parentUuid":"r1","timestamp":"2026-12-21T10:00:06Z","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#, "\n",
            r#"{"type":"user","uuid":"r1","parentUuid":"a_tool","timestamp":"2026-12-21T10:00:04Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#, "\n",
            r#"{"type":"assistant","uuid":"a_tool","parentUuid":"u1","timestamp":"2026-12-21T10:00:02Z","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}"#, "\n",
            r#"{"type":"user","uuid":"u1","parentUuid":null,"timestamp":"2026-12-21T10:00:00Z","message":{"role":"user","content":"inspect"}}"#, "\n"
        );
        let s = parse_jsonl(input.as_bytes(), "claude-code", "x", "x.jsonl", 100);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "inspect");
        assert_eq!(s.turns[0].assistant_text, "done");
        assert_eq!(s.turns[0].tool_calls.len(), 1);
        assert_eq!(s.turns[0].tool_calls[0].status, ToolStatus::Success);
        assert_eq!(s.turns[0].tool_calls[0].duration_ms, Some(2000));
        assert_eq!(s.turns[0].outcome, Outcome::Done);
    }

    #[test]
    fn missing_parent_and_broken_chain_preserve_turns_in_file_order() {
        // 简化 {role, content} 行没有任何 uuid/parentUuid
        let simple = concat!(
            r#"{"role":"user","content":"first"}"#, "\n",
            r#"{"role":"assistant","content":"one"}"#, "\n",
            r#"{"role":"user","content":"second"}"#, "\n",
            r#"{"role":"assistant","content":"two"}"#, "\n"
        );
        let s = parse_jsonl(simple.as_bytes(), "generic", "g", "g.jsonl", 100);
        assert_eq!(s.turns.len(), 2);
        assert_eq!(s.turns[0].user_prompt, "first");
        assert_eq!(s.turns[0].assistant_text, "one");
        assert_eq!(s.turns[1].user_prompt, "second");
        assert_eq!(s.turns[1].assistant_text, "two");

        // parentUuid 指向缺失 uuid（链断）：各分量仍按原文件顺序保留
        let broken = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"first prompt"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":"first reply"}}"#, "\n",
            r#"{"type":"user","uuid":"u2","parentUuid":"missing-uuid","message":{"role":"user","content":"second prompt"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a2","parentUuid":"u2","message":{"role":"assistant","content":"second reply"}}"#, "\n"
        );
        let s = parse_jsonl(broken.as_bytes(), "claude-code", "x", "x.jsonl", 100);
        assert_eq!(s.turns.len(), 2);
        assert_eq!(s.turns[0].user_prompt, "first prompt");
        assert_eq!(s.turns[0].assistant_text, "first reply");
        assert_eq!(s.turns[1].user_prompt, "second prompt");
        assert_eq!(s.turns[1].assistant_text, "second reply");

        // 有 uuid 但缺 parentUuid 字段：按原文件顺序处理
        let no_parent = concat!(
            r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"no parent prompt"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":"no parent reply"}}"#, "\n"
        );
        let s = parse_jsonl(no_parent.as_bytes(), "claude-code", "x", "x.jsonl", 100);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "no parent prompt");
        assert_eq!(s.turns[0].assistant_text, "no parent reply");
    }

    #[test]
    fn filters_meta_and_noise_lines() {
        let input = concat!(
            r#"{"type":"user","message":{"role":"user","content":"real prompt"}}"#, "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":"reply"}}"#, "\n",
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"meta prompt"}}"#, "\n",
            r#"{"type":"user","message":{"role":"user","content":"<command-name>/help</command-name>"}}"#, "\n",
            r#"{"type":"user","message":{"role":"user","content":"<system-reminder>note</system-reminder>"}}"#, "\n"
        );
        let s = parse_jsonl(input.as_bytes(), "claude-code", "x", "x.jsonl", 100);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "real prompt");
        assert_eq!(s.turns[0].assistant_text, "reply");
    }

    #[test]
    fn parse_errors_bad_lines_missing_fields_and_truncation() {
        let input = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"prompt"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":"reply"}}"#, "\n",
            "not json\n",
            r#"{"type":"user"}"#, "\n",
            r#"{"type":"assistant","message":{}}"#, "\n",
            r#"{"type":"assistant","message":{"content":42}}"#, "\n",
            "{\"broken\":\n"
        );
        let s = parse_jsonl(input.as_bytes(), "claude-code", "x", "x.jsonl", 1000);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].user_prompt, "prompt");
        assert_eq!(s.turns[0].assistant_text, "reply");
        assert_eq!(s.warnings, vec!["2 行无法解析".to_string()]);

        // max_lines 截断：只解析前 2 行并给出警告
        let truncated = parse_jsonl(input.as_bytes(), "claude-code", "x", "x.jsonl", 2);
        assert_eq!(truncated.turns.len(), 1);
        assert_eq!(truncated.turns[0].assistant_text, "reply");
        assert_eq!(truncated.warnings, vec!["超过 2 行，已截断".to_string()]);

        // 行数恰好等于 max_lines 时不应误报截断
        let full = concat!(
            r#"{"type":"user","message":{"role":"user","content":"only"}}"#, "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":"done"}}"#, "\n"
        );
        let s = parse_jsonl(full.as_bytes(), "claude-code", "x", "x.jsonl", 2);
        assert_eq!(s.turns.len(), 1);
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn parse_10k_lines_performance() {
        use std::fmt::Write as _;
        const TURNS: usize = 2500; // 4 行/轮 => 10000 行
        let mut input = String::with_capacity(TURNS * 300);
        for i in 0..TURNS {
            let root_parent = if i == 0 { "null".to_string() } else { format!("\"a_f{}\"", i - 1) };
            let _ = writeln!(
                input,
                r#"{{"type":"user","uuid":"u{i}","parentUuid":{root_parent},"sessionId":"perf","cwd":"/Users/demo/Workspace/perf","timestamp":"2026-12-21T10:00:00Z","message":{{"role":"user","content":"prompt {i}"}}}}"#
            );
            let _ = writeln!(
                input,
                r#"{{"type":"assistant","uuid":"a_t{i}","parentUuid":"u{i}","timestamp":"2026-12-21T10:00:00Z","message":{{"role":"assistant","model":"perf-model","content":[{{"type":"text","text":"working"}},{{"type":"tool_use","id":"t{i}","name":"Read","input":{{}}}}],"usage":{{"input_tokens":10,"output_tokens":5}}}}}}"#
            );
            let _ = writeln!(
                input,
                r#"{{"type":"user","uuid":"r{i}","parentUuid":"a_t{i}","timestamp":"2026-12-21T10:00:00Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t{i}","content":"ok"}}]}}}}"#
            );
            let _ = writeln!(
                input,
                r#"{{"type":"assistant","uuid":"a_f{i}","parentUuid":"r{i}","timestamp":"2026-12-21T10:00:00Z","message":{{"role":"assistant","model":"perf-model","content":[{{"type":"text","text":"done {i}"}}]}}}}"#
            );
        }
        assert_eq!(input.lines().count(), 10000);
        let start = Instant::now();
        let s = parse_jsonl(input.as_bytes(), "claude-code", "perf", "perf.jsonl", 100_000);
        let elapsed = start.elapsed();
        eprintln!("parse_10k_lines_performance: {elapsed:?}");
        assert_eq!(s.turns.len(), TURNS);
        assert_eq!(s.turns[0].user_prompt, "prompt 0");
        assert_eq!(s.turns[TURNS - 1].user_prompt, format!("prompt {}", TURNS - 1));
        assert!(s.turns.iter().all(|t| t.tool_calls.len() == 1 && t.tool_calls[0].status == ToolStatus::Success));
        assert!(s.turns.iter().all(|t| t.outcome == Outcome::Done));
        assert!(s.warnings.is_empty());
        assert!(elapsed < Duration::from_secs(10), "1 万行解析耗时过长：{elapsed:?}");
    }

    #[test]
    fn api_error_assistant_message_marks_turn_error() {
        let input = concat!(
            r#"{"type":"user","uuid":"u1","parentUuid":null,"sessionId":"s","cwd":"/tmp/demo","timestamp":"2026-10-04T13:00:00Z","message":{"role":"user","content":"修一下按钮"}}"#, "\n",
            r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","timestamp":"2026-10-04T13:00:05Z","isApiErrorMessage":true,"message":{"role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"API Error: Request rejected (429)"}],"usage":{"input_tokens":0,"output_tokens":0}}}"#, "\n"
        );
        let s = parse_jsonl(input.as_bytes(), "claude-code", "s", "s.jsonl", 1000);
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].outcome, Outcome::Error);
        assert!(s.turns[0].assistant_text.is_empty());
    }

}
