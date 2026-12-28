//! LLM 评审：复用本机已装的 agent 无头模式，不要求额外 API key。

use crate::metrics::TurnMetrics;
use crate::schema::{AttrKind, Turn};
use crate::text;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct ReviewInput {
    pub prev_prompt: String,
    pub prev_assistant: String,
    pub prev_tool_summary: String,
    pub prompt: String,
    pub metrics_summary: String,
    pub rule_attribution: Option<AttrKind>,
}

impl ReviewInput {
    pub fn from_turns(cur: &Turn, prev: Option<&Turn>, tm: &TurnMetrics) -> ReviewInput {
        let prev_prompt = prev.map(|p| text::truncate(&text::redact_paths(&p.user_prompt), 800)).unwrap_or_default();
        let prev_assistant = prev.map(|p| text::truncate(&text::redact_paths(&p.assistant_text), 1200)).unwrap_or_default();
        let prev_tool_summary = match prev {
            Some(p) if !p.tool_calls.is_empty() => {
                let errs = p.tool_errors();
                let names: Vec<String> = p.tool_calls.iter().map(|c| c.name.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
                format!("{} 次调用，{} 次失败；工具：{}", p.tool_calls.len(), errs, names.join("、"))
            }
            _ => "无工具调用".to_string(),
        };
        ReviewInput {
            prev_prompt,
            prev_assistant,
            prev_tool_summary,
            prompt: text::truncate(&text::redact_paths(&cur.user_prompt), 800),
            metrics_summary: format!(
                "本轮指令 {} 字；验收词={}；路径/代码={}/{}；工具调用 {} 次、失败 {} 次；模型回复 {} 字；自我纠正 {} 次；模型是否在追问={}；结束状态={}",
                tm.prompt_chars, tm.has_acceptance, tm.has_path, tm.has_code, tm.tool_calls, tm.tool_errors, tm.assistant_chars, tm.self_corrections, tm.asked_clarification, tm.outcome.label()
            ),
            rule_attribution: tm.attribution.as_ref().map(|a| a.kind),
        }
    }

    /// 缓存 key 带评审器命名空间，避免 mock 与真实模型的结果互相串用
    pub fn cache_key(&self, reviewer: &str) -> String {
        let mut h = DefaultHasher::new();
        reviewer.hash(&mut h);
        self.to_json_string().hash(&mut h);
        format!("{reviewer}-{:016x}", h.finish())
    }

    fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ReviewOutput {
    #[serde(default)]
    pub attribution: Option<AttrKind>,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub model_issues: Vec<String>,
    #[serde(default)]
    pub rewrite: String,
    #[serde(default)]
    pub rule: Option<String>,
}

pub trait Reviewer: Send + Sync {
    fn name(&self) -> &str;
    fn review(&self, input: &ReviewInput) -> Result<ReviewOutput, String>;
}

pub struct MockReviewer;

impl Reviewer for MockReviewer {
    fn name(&self) -> &str {
        "mock"
    }
    fn review(&self, input: &ReviewInput) -> Result<ReviewOutput, String> {
        Ok(ReviewOutput {
            attribution: input.rule_attribution.or(Some(AttrKind::UnclearPrompt)),
            why: "[mock] 这是 MockReviewer 的占位评审，用于离线验证流程。".to_string(),
            missing: vec!["验收条件".to_string()],
            model_issues: vec![],
            rewrite: format!("目标：{}\n相关文件：\n验收标准：\n不要：", text::one_line(&text::truncate(&input.prompt, 80))),
            rule: Some("提交改动前先运行测试，并在回复末尾说明验证方式。".to_string()),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlessKind {
    Claude,
    Codex,
    Dsh,
}

/// macOS 上 DSH 应用内置的 dsh 可执行文件路径（通常在 PATH 里找不到）
pub const DSH_APP_BIN: &str = "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh";

impl HeadlessKind {
    pub fn binary(&self) -> &'static str {
        match self {
            HeadlessKind::Claude => "claude",
            HeadlessKind::Codex => "codex",
            HeadlessKind::Dsh => "dsh",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            HeadlessKind::Claude => "claude -p",
            HeadlessKind::Codex => "codex exec",
            HeadlessKind::Dsh => "dsh headless",
        }
    }
    fn args(&self, prompt: &str) -> Vec<String> {
        match self {
            HeadlessKind::Claude => vec!["-p".to_string(), prompt.to_string()],
            HeadlessKind::Codex => vec!["exec".to_string(), "--skip-git-repo-check".to_string(), prompt.to_string()],
            HeadlessKind::Dsh => vec!["headless".to_string(), prompt.to_string()],
        }
    }
}

pub struct HeadlessReviewer {
    pub kind: HeadlessKind,
    pub timeout_secs: u64,
}

impl HeadlessReviewer {
    pub fn new(kind: HeadlessKind, timeout_secs: u64) -> Self {
        HeadlessReviewer { kind, timeout_secs }
    }
    /// 优先使用探测到的绝对路径（尤其是 macOS 应用内的 dsh），否则回退到二进制名
    pub fn program(&self) -> PathBuf {
        find_headless(self.kind).unwrap_or_else(|| PathBuf::from(self.kind.binary()))
    }
}

impl Reviewer for HeadlessReviewer {
    fn name(&self) -> &str {
        self.kind.binary()
    }
    fn review(&self, input: &ReviewInput) -> Result<ReviewOutput, String> {
        let prompt = build_prompt(input);
        let args = self.kind.args(&prompt);
        let program = self.program();
        let raw = run_with_timeout(&program.to_string_lossy(), &args, self.timeout_secs)?;
        parse_output(&raw)
    }
}

/// 按 PATH 查找可执行文件，返回本机可用的无头 agent 列表（顺序即优先级：claude → codex → dsh）
pub fn detect_headless() -> Vec<HeadlessKind> {
    detect_headless_with(std::env::var_os("PATH").as_deref(), Path::new(DSH_APP_BIN))
}

fn detect_headless_with(path_var: Option<&std::ffi::OsStr>, dsh_app_path: &Path) -> Vec<HeadlessKind> {
    let mut found = Vec::new();
    for kind in [HeadlessKind::Claude, HeadlessKind::Codex, HeadlessKind::Dsh] {
        if find_headless_with(kind, path_var, dsh_app_path).is_some() {
            found.push(kind);
        }
    }
    found
}

/// 查找某个无头 agent 的可执行文件；dsh 额外探测 macOS 应用内路径。
pub fn find_headless(kind: HeadlessKind) -> Option<PathBuf> {
    find_headless_with(kind, std::env::var_os("PATH").as_deref(), Path::new(DSH_APP_BIN))
}

fn find_headless_with(kind: HeadlessKind, path_var: Option<&std::ffi::OsStr>, dsh_app_path: &Path) -> Option<PathBuf> {
    match kind {
        HeadlessKind::Dsh => which_in("dsh", path_var).or_else(|| {
            if is_executable_file(dsh_app_path) {
                Some(dsh_app_path.to_path_buf())
            } else {
                None
            }
        }),
        _ => which_in(kind.binary(), path_var),
    }
}

pub fn which(bin: &str) -> Option<PathBuf> {
    which_in(bin, std::env::var_os("PATH").as_deref())
}

pub fn which_in(bin: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path = path_var?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}

pub fn build_prompt(input: &ReviewInput) -> String {
    format!(
        "你是 AI 编码协作评审员。下面是用户与 AI 编码助手的两轮交互摘要与客观指标。\n\
请判断本轮用户为什么需要再次发言（返工），并只输出一个 JSON 对象，不要输出其他文字。格式：\n\
{{\"attribution\":\"UnclearPrompt|ModelMisread|ToolFailure|ScopeChange|None\",\"why\":\"...\",\"missing\":[\"...\"],\"model_issues\":[\"...\"],\"rewrite\":\"...\",\"rule\":\"...\"}}\n\
归因含义：UnclearPrompt=用户指令缺信息；ModelMisread=指令清楚但模型理解错/做偏；ToolFailure=工具或环境失败导致；ScopeChange=用户在改需求，不是质量问题。\n\
missing 写用户指令缺的约束或素材；model_issues 写模型做得不好的地方；rewrite 给一版可直接使用的改写指令（中文）；rule 给一条可写进 AGENTS.md 的规则，没有就写 null。\n\n\
【上一轮用户指令】\n{}\n\n【上一轮模型回答（截断）】\n{}\n\n【上一轮工具结果】\n{}\n\n【本轮用户指令】\n{}\n\n【客观指标】\n{}\n\n【规则版初步归因】\n{}\n",
        input.prev_prompt,
        input.prev_assistant,
        input.prev_tool_summary,
        input.prompt,
        input.metrics_summary,
        input.rule_attribution.map(|k| k.label()).unwrap_or("无")
    )
}

/// 从模型输出里抠出 JSON（容忍前后有说明文字或 ```json 包裹）
pub fn parse_output(raw: &str) -> Result<ReviewOutput, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<ReviewOutput>(trimmed) {
        return Ok(v);
    }
    if let (Some(a), Some(b)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if b > a {
            if let Ok(v) = serde_json::from_str::<ReviewOutput>(&trimmed[a..=b]) {
                return Ok(v);
            }
        }
    }
    Err(format!("模型输出不是合法 JSON：{}", text::truncate(trimmed, 120)))
}

/// 带超时的子进程调用；stdout/stderr 用独立线程读取，避免管道阻塞。失败时附上 stderr 末尾，方便定位环境问题。
pub fn run_with_timeout(program: &str, args: &[String], timeout_secs: u64) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动 {program}: {e}"))?;
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });
    let mut stderr = child.stderr.take();
    // 增量收集 stderr，超时被杀时也能把已输出部分带进错误信息，便于判断是环境问题还是卡住。
    let stderr_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let stderr_writer = Arc::clone(&stderr_buf);
    let err_reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(s) = stderr.as_mut() {
            let mut chunk = [0u8; 4096];
            loop {
                match s.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let part = String::from_utf8_lossy(&chunk[..n]).into_owned();
                        buf.push_str(&part);
                        if let Ok(mut shared) = stderr_writer.lock() {
                            shared.push_str(&part);
                        }
                    }
                }
            }
        }
        buf
    });
    let err_tail = |e: &str| -> String {
        let t = e.trim();
        if t.is_empty() {
            String::new()
        } else {
            let tail: String = t.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
            format!("；stderr：{}", tail.replace('\n', " | "))
        }
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().unwrap_or_default();
                let err = err_reader.join().unwrap_or_default();
                return if status.success() { Ok(out) } else { Err(format!("{program} 退出码 {status}{}", err_tail(&err))) };
            }
            Ok(None) => {}
            Err(e) => return Err(format!("等待 {program} 失败: {e}")),
        }
        if start.elapsed() > Duration::from_secs(timeout_secs) {
            let _ = child.kill();
            let _ = child.wait();
            // 给 stderr 读取线程一点时间，把子进程超时前已写出的内容收进共享缓冲。
            for _ in 0..10 {
                if stderr_buf.lock().map(|b| !b.trim().is_empty()).unwrap_or(false) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let partial = stderr_buf.lock().map(|b| b.clone()).unwrap_or_default();
            return Err(format!("{program} 超时（{timeout_secs}s）{}", err_tail(&partial)));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// PromptLens 的根目录：优先环境变量 PROMPT_LENS_HOME（非空），否则 ~/.prompt-lens。
pub fn prompt_lens_root() -> PathBuf {
    match std::env::var("PROMPT_LENS_HOME") {
        Ok(v) if !v.trim().is_empty() => PathBuf::from(v),
        _ => {
            let home = crate::text::home_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_string());
            PathBuf::from(home).join(".prompt-lens")
        }
    }
}

/// 评审结果缓存：<PROMPT_LENS_HOME 或 ~/.prompt-lens>/cache/review/<key>.json
pub struct ReviewCache {
    dir: PathBuf,
}

impl ReviewCache {
    pub fn new() -> ReviewCache {
        ReviewCache { dir: prompt_lens_root().join("cache/review") }
    }
    pub fn with_dir(dir: PathBuf) -> ReviewCache {
        ReviewCache { dir }
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn get(&self, key: &str) -> Option<ReviewOutput> {
        let p = self.dir.join(format!("{key}.json"));
        let s = std::fs::read_to_string(p).ok()?;
        serde_json::from_str(&s).ok()
    }
    pub fn put(&self, key: &str, out: &ReviewOutput) {
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(s) = serde_json::to_string_pretty(out) {
            let _ = std::fs::write(self.dir.join(format!("{key}.json")), s);
        }
    }
    /// 读取缓存目录中所有评审结果里的 rule，按文件名排序保证确定性；跳过损坏文件。
    pub fn cached_rules(&self) -> Vec<String> {
        crate::rules::read_cached_rules(&self.dir)
    }
}

/// 挑选要评审的轮次：疑似返工优先，其次高工具调用、超长回答、被放弃
pub fn select_turns(_sessions: &[crate::schema::Session], metrics: &[crate::metrics::SessionMetrics], sample: usize) -> Vec<(String, usize)> {
    let mut scored: Vec<(i64, String, usize)> = Vec::new();
    for m in metrics {
        for (i, t) in m.turns.iter().enumerate() {
            let mut score = 0i64;
            if t.is_rework {
                score += 100;
                score += (t.attribution.as_ref().map(|a| a.confidence).unwrap_or(0.0) * 50.0) as i64;
            }
            if t.tool_calls >= 8 {
                score += 20;
            }
            if t.assistant_chars > 4000 {
                score += 10;
            }
            if matches!(t.outcome, crate::schema::Outcome::Abandoned | crate::schema::Outcome::Error) {
                score += 15;
            }
            if score > 0 {
                scored.push((score, m.session_id.clone(), i));
            }
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    scored.into_iter().take(sample).map(|(_, s, i)| (s, i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 串行化所有会改进程级环境（PATH/HOME）或会 fork / exec 子进程的测试。
    ///
    /// 原因：测试线程 A 用 `write_exec` 以可写方式创建脚本时，如果线程 B 同时 fork 子进程
    /// （`Command::spawn`），子进程会短暂继承那个可写 fd；此时 A 再去 execve 该脚本就会得到
    /// ETXTBSY（Text file busy）。所以任何调用 `write_exec` 或 `run_with_timeout` 的测试都必须
    /// 先持有 `ENV_LOCK`。
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("prompt-lens-test-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 写入一个可执行脚本；调用方必须持有 `ENV_LOCK`（见上）。
    #[cfg(unix)]
    fn write_exec(dir: &Path, name: &str, content: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, content).unwrap();
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).unwrap();
        p
    }

    #[test]
    fn parses_json_in_prose() {
        let raw = "好的，结果如下：\n```json\n{\"attribution\":\"ToolFailure\",\"why\":\"x\"}\n```";
        let out = parse_output(raw).unwrap();
        assert_eq!(out.attribution, Some(AttrKind::ToolFailure));
    }

    #[test]
    fn dsh_kind_binary_label_args() {
        let k = HeadlessKind::Dsh;
        assert_eq!(k.binary(), "dsh");
        assert_eq!(k.label(), "dsh headless");
        assert_eq!(k.args("你好"), vec!["headless".to_string(), "你好".to_string()]);
        assert_eq!(HeadlessKind::Claude.args("p"), vec!["-p".to_string(), "p".to_string()]);
        assert_eq!(HeadlessKind::Codex.args("p"), vec!["exec".to_string(), "--skip-git-repo-check".to_string(), "p".to_string()]);
    }

    #[test]
    fn detect_order_and_dsh_path_resolution() {
        let _g = env_guard();
        let dir = tmp_dir("which");
        let empty = tmp_dir("empty");
        #[cfg(unix)]
        {
            let dsh = write_exec(&dir, "dsh", "#!/bin/sh\nexit 0\n");
            let _claude = write_exec(&dir, "claude", "#!/bin/sh\nexit 0\n");
            let _codex = write_exec(&dir, "codex", "#!/bin/sh\nexit 0\n");
            let path_env = std::ffi::OsString::from(&dir);
            let none_app = empty.join("no-such-dsh");
            // 顺序 claude → codex → dsh
            assert_eq!(
                detect_headless_with(Some(path_env.as_os_str()), &none_app),
                vec![HeadlessKind::Claude, HeadlessKind::Codex, HeadlessKind::Dsh]
            );
            // PATH 中的 dsh 优先于应用路径
            assert_eq!(
                find_headless_with(HeadlessKind::Dsh, Some(path_env.as_os_str()), &none_app),
                Some(dsh.clone())
            );
            // PATH 中只有 dsh 时只返回 dsh
            let only = tmp_dir("only-dsh");
            let dsh_only = write_exec(&only, "dsh", "#!/bin/sh\nexit 0\n");
            let only_path = std::ffi::OsString::from(&only);
            assert_eq!(
                detect_headless_with(Some(only_path.as_os_str()), &none_app),
                vec![HeadlessKind::Dsh]
            );
            assert_eq!(
                find_headless_with(HeadlessKind::Dsh, Some(only_path.as_os_str()), &none_app),
                Some(dsh_only)
            );
            // 非可执行文件不能被探测到
            let plain = only.join("plain-dsh");
            std::fs::write(&plain, "not exec").unwrap();
            assert!(!is_executable_file(&plain));
            // PATH 找不到时回退到 macOS 应用路径（存在且可执行）
            let app = write_exec(&empty, "app-dsh", "#!/bin/sh\nexit 0\n");
            let empty_path = std::ffi::OsString::from(&empty);
            assert_eq!(
                find_headless_with(HeadlessKind::Dsh, Some(empty_path.as_os_str()), &app),
                Some(app)
            );
        }
        let _ = (dir, empty);
    }

    #[test]
    fn detect_headless_uses_injected_path() {
        let _g = env_guard();
        let old_path = std::env::var_os("PATH");
        #[cfg(unix)]
        {
            let dir = tmp_dir("path-env");
            write_exec(&dir, "dsh", "#!/bin/sh\nexit 0\n");
            std::env::set_var("PATH", &dir);
            let found = detect_headless();
            assert_eq!(found, vec![HeadlessKind::Dsh]);
            // 探测到的是临时目录里的绝对路径
            assert_eq!(find_headless(HeadlessKind::Dsh), Some(dir.join("dsh")));
        }
        match old_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn headless_reviewer_calls_detected_dsh_with_headless_args() {
        let _g = env_guard();
        let old_path = std::env::var_os("PATH");
        let dir = tmp_dir("fake-dsh");
        write_exec(
            &dir,
            "dsh",
            "#!/bin/sh\nif [ \"$1\" != \"headless\" ]; then echo \"bad args: $*\" >&2; exit 2; fi\nprintf '%s' '{\"attribution\":\"UnclearPrompt\",\"why\":\"fake\",\"missing\":[\"验收条件\"],\"model_issues\":[],\"rewrite\":\"改写\",\"rule\":\"fake dsh rule\"}'\n",
        );
        std::env::set_var("PATH", &dir);
        let input = ReviewInput {
            prev_prompt: String::new(),
            prev_assistant: String::new(),
            prev_tool_summary: "无工具调用".to_string(),
            prompt: "帮我改一下".to_string(),
            metrics_summary: "测试".to_string(),
            rule_attribution: None,
        };
        let reviewer = HeadlessReviewer::new(HeadlessKind::Dsh, 5);
        assert_eq!(reviewer.name(), "dsh");
        assert_eq!(reviewer.program(), dir.join("dsh"));
        let out = reviewer.review(&input).unwrap();
        assert_eq!(out.attribution, Some(AttrKind::UnclearPrompt));
        assert_eq!(out.rule.as_deref(), Some("fake dsh rule"));
        assert_eq!(input.cache_key("dsh"), {
            let mut r2 = HeadlessReviewer::new(HeadlessKind::Dsh, 5);
            r2.timeout_secs = 99;
            input.cache_key(r2.name())
        });
        assert_ne!(input.cache_key("dsh"), input.cache_key("mock"));
        match old_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn headless_error_includes_stderr_tail() {
        let _g = env_guard();
        let dir = tmp_dir("fake-fail");
        let script = write_exec(&dir, "fake-fail", "#!/bin/sh\necho 'boom detail' >&2\nexit 3\n");
        let err = run_with_timeout(&script.to_string_lossy(), &[], 5).unwrap_err();
        assert!(err.contains("退出码"));
        assert!(err.contains("boom detail"));
    }

    #[cfg(unix)]
    #[test]
    fn timeout_error_includes_partial_stderr() {
        // 其他测试会临时改全局 PATH；这里同样串行化，且不依赖 PATH 里的 sleep。
        let _g = env_guard();
        let dir = tmp_dir("fake-timeout");
        let script = write_exec(
            &dir,
            "fake-timeout",
            "#!/bin/sh\necho 'warming up before hang' >&2\nexec /bin/sleep 30\n",
        );
        // 超时给到 3s：1s 时在高负载下 /bin/sh 启动 + stderr 线程调度可能还没完成，
        // 会偶发拿不到已经写出的 stderr（假失败）。脚本本身立刻写 stderr，所以 3s 余量充足，
        // 断言内容不变：错误里必须同时有超时信息和超时前已输出的 stderr。
        let err = run_with_timeout(&script.to_string_lossy(), &[], 3).unwrap_err();
        assert!(err.contains("超时（3s）"), "err={err}");
        assert!(err.contains("warming up before hang"), "err={err}");
    }

    #[test]
    fn review_cache_respects_prompt_lens_home() {
        let _g = env_guard();
        let old_home_env = std::env::var_os("PROMPT_LENS_HOME");
        let old_home = std::env::var_os("HOME");
        let root = tmp_dir("cache-home");
        let fake_home = tmp_dir("fake-home");
        std::env::set_var("PROMPT_LENS_HOME", &root);
        let cache = ReviewCache::new();
        assert_eq!(cache.dir(), root.join("cache/review").as_path());
        let out = ReviewOutput { rule: Some("缓存里的规则".to_string()), ..Default::default() };
        cache.put("dsh-abc", &out);
        assert_eq!(cache.get("dsh-abc").unwrap().rule.as_deref(), Some("缓存里的规则"));
        assert_eq!(cache.cached_rules(), vec!["缓存里的规则".to_string()]);
        assert!(root.join("cache/review/dsh-abc.json").is_file());

        // 空字符串视为未设置，回退 ~/.prompt-lens
        std::env::set_var("PROMPT_LENS_HOME", "");
        std::env::set_var("HOME", &fake_home);
        let fallback = ReviewCache::new();
        assert_eq!(fallback.dir(), fake_home.join(".prompt-lens/cache/review").as_path());
        match old_home_env {
            Some(v) => std::env::set_var("PROMPT_LENS_HOME", v),
            None => std::env::remove_var("PROMPT_LENS_HOME"),
        }
        match old_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}
