use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use prompt_lens_adapters::registry;
use prompt_lens_core::adapter::ScanOptions;
use prompt_lens_core::metrics::{self, SessionMetrics};
use prompt_lens_core::redact;
use prompt_lens_core::report::{self, ReviewEntry};
use prompt_lens_core::review::{self, Reviewer};
use prompt_lens_core::rules;
use prompt_lens_core::schema::Session;
use prompt_lens_core::text;

mod hooks;
mod inbox;
mod suggest;

#[derive(Parser)]
#[command(name = "prompt-lens", version, about = "跨 CLI 的 AI 协作质量诊断：扫描会话、归因返工、给出改写建议")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 扫描会话并输出确定性指标报告
    Scan(ScanArgs),
    /// 扫描并用本机无头 agent 评审疑似返工轮
    Review(ReviewArgs),
    /// 读取实时 inbox，给出最近一轮的建议
    Suggest(SuggestArgs),
    /// hooks 配置调用的入口：从 stdin 读取事件并写入 inbox
    Hook(HookArgs),
    /// 安装/更新 hooks 配置（备份 + diff + 追加）
    Init(InitArgs),
    /// 卸载 hooks 配置里的 prompt-lens 条目（备份 + diff）
    Uninstall(UninstallArgs),
    /// 从扫描指标与评审缓存提炼可粘贴的协作规则（不调用模型）
    Rules(RulesArgs),
    /// 分层抽样疑似返工/随机轮次，导出人工标注 CSV（路径已脱敏）
    Sample(SampleArgs),
    /// 体检：检测各 CLI 的数据源是否可用
    Doctors,
}

#[derive(Args, Clone)]
struct SuggestArgs {
    /// 持续轮询新事件（250ms 间隔，Ctrl-C 结束）
    #[arg(long)]
    watch: bool,
    /// 输出稳定 JSON
    #[arg(long)]
    json: bool,
    /// 可选：调用本机无头 agent 生成建议（失败时降级为规则建议）
    #[arg(long)]
    review: bool,
}

#[derive(Args, Clone)]
struct HookArgs {
    /// claude | codex
    source: String,
    /// 事件名，如 Stop / SessionEnd / Interrupt
    event: String,
}

#[derive(Args, Clone)]
struct InitArgs {
    /// claude-code | codex
    #[arg(long, default_value = "claude-code")]
    source: String,
    /// 覆盖默认配置路径（便于测试）
    #[arg(long)]
    config: Option<std::path::PathBuf>,
    /// 只打印 diff，不写入也不备份
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args, Clone)]
struct UninstallArgs {
    /// claude-code | codex
    #[arg(long, default_value = "claude-code")]
    source: String,
    /// 覆盖默认配置路径（便于测试）
    #[arg(long)]
    config: Option<std::path::PathBuf>,
}

#[derive(Args, Clone)]
struct ScanArgs {
    /// 数据来源，逗号分隔：dsh,opencode,claude-code,codex,gemini-cli,cursor,zcode,generic
    #[arg(long, value_delimiter = ',', default_value = "dsh,opencode,claude-code,codex,gemini-cli,cursor,zcode,generic")]
    source: Vec<String>,
    /// 只看最近一段：30d / 12h / all
    #[arg(long, default_value = "all")]
    since: String,
    /// 项目名子串过滤
    #[arg(long)]
    project: Option<String>,
    /// generic 来源：显式指定 jsonl 文件或目录，可多次
    #[arg(long)]
    path: Vec<String>,
    /// 写出 markdown 报告
    #[arg(long)]
    out: Option<String>,
    /// 写出自包含 HTML 报告（单文件、可分享，内容已脱敏）
    #[arg(long)]
    html: Option<String>,
    /// 把 Report JSON 打到 stdout
    #[arg(long)]
    json: bool,
    /// 单会话最多读取行数
    #[arg(long, default_value_t = 50000)]
    max_lines: usize,
    /// 最多分析多少个会话
    #[arg(long)]
    limit: Option<usize>,
    /// 关闭路径脱敏
    #[arg(long)]
    no_redact: bool,
}

#[derive(Args, Clone)]
struct SampleArgs {
    /// 数据来源，逗号分隔：dsh,opencode,claude-code,codex,gemini-cli,cursor,zcode,generic
    #[arg(long, value_delimiter = ',', default_value = "dsh,opencode,claude-code,codex,gemini-cli,cursor,zcode,generic")]
    source: Vec<String>,
    /// 只看最近一段：30d / 12h / all
    #[arg(long, default_value = "all")]
    since: String,
    /// 项目名子串过滤
    #[arg(long)]
    project: Option<String>,
    /// generic 来源：显式指定 jsonl 文件或目录，可多次
    #[arg(long)]
    path: Vec<String>,
    /// 写出标注 CSV
    #[arg(long, default_value = "prompt-lens-labels.csv")]
    out: String,
    /// 抽取总轮数（全部疑似返工 + 随机非返工补足）
    #[arg(long, default_value_t = 150)]
    n: usize,
    /// 随机种子（同一 seed 抽样稳定，便于复查）
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// 单会话最多读取行数
    #[arg(long, default_value_t = 50000)]
    max_lines: usize,
    /// 最多分析多少个会话
    #[arg(long)]
    limit: Option<usize>,
    /// 关闭路径脱敏
    #[arg(long)]
    no_redact: bool,
}

#[derive(Args, Clone)]
struct ReviewArgs {
    #[command(flatten)]
    scan: ScanArgs,
    /// 评审多少轮
    #[arg(long, default_value_t = 8)]
    sample: usize,
    /// auto | mock | claude | codex | dsh
    #[arg(long, default_value = "auto")]
    reviewer: String,
    /// 跳过"将调用本机 agent"的提示
    #[arg(long)]
    yes: bool,
    /// 单次评审超时（秒）
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// 不读写评审缓存
    #[arg(long)]
    no_cache: bool,
    /// 把评审产出的规则写成 AGENTS.md 片段
    #[arg(long)]
    export_rules: Option<String>,
}

#[derive(Args, Clone)]
struct RulesArgs {
    #[command(flatten)]
    scan: ScanArgs,
    /// 片段格式：agents | claude | dsh（默认同时输出三类）
    #[arg(long)]
    format: Option<String>,
}

fn parse_since(s: &str) -> Result<Option<i64>> {
    let s = s.trim().to_lowercase();
    if s == "all" || s.is_empty() {
        return Ok(None);
    }
    let (num, unit) = s.split_at(s.len() - 1);
    let n: i64 = num.parse().with_context(|| format!("--since 格式应为 30d / 12h / all，收到 {s}"))?;
    let mult = match unit {
        "d" => 86_400_000,
        "h" => 3_600_000,
        "m" => 60_000,
        _ => anyhow::bail!("--since 单位只支持 d / h / m，收到 {s}"),
    };
    Ok(Some(text::now_ms() - n * mult))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Scan(args) => cmd_scan(args),
        Cmd::Review(args) => cmd_review(args),
        Cmd::Suggest(args) => suggest::run_suggest(args.watch, args.json, args.review),
        Cmd::Hook(args) => {
            hooks::run_hook_cli(&args.source, &args.event);
            Ok(())
        }
        Cmd::Init(args) => cmd_init(args),
        Cmd::Uninstall(args) => cmd_uninstall(args),
        Cmd::Rules(args) => cmd_rules(args),
        Cmd::Sample(args) => cmd_sample(args),
        Cmd::Doctors => cmd_doctors(),
    }
}

fn cmd_doctors() -> Result<()> {
    for ad in registry::all() {
        match ad.detect() {
            Ok(d) => {
                let state = if d.installed { "可用" } else { "未安装/无数据" };
                println!("{:<12} {state}  {}", ad.id(), d.roots.first().cloned().unwrap_or_default());
                if let Some(n) = d.note {
                    println!("             {n}");
                }
            }
            Err(e) => println!("{:<12} 检测失败：{e}", ad.id()),
        }
    }
    println!("\n无头评审可用：");
    let hs = review::detect_headless();
    if hs.is_empty() {
        println!("  （未在 PATH 或 DSH 应用路径中找到 claude / codex / dsh，review 将只能用 --reviewer mock）");
    } else {
        for h in hs {
            println!("  {}", h.label());
        }
    }
    Ok(())
}

struct ScanResult {
    sessions: Vec<Session>,
    metrics: Vec<SessionMetrics>,
    errors: Vec<String>,
    notes: Vec<String>,
}

fn run_scan(args: &ScanArgs) -> Result<ScanResult> {
    let since_ms = parse_since(&args.since)?;
    let opts = ScanOptions { since_ms, project_filter: args.project.clone(), max_lines: args.max_lines, extra_paths: args.path.clone() };
    let (adapters, unknown) = registry::by_ids(&args.source);
    let mut notes = Vec::new();
    for u in unknown {
        notes.push(format!("未知来源 {u}，已忽略（可选：dsh, opencode, claude-code, codex, gemini-cli, cursor, zcode, generic）"));
    }
    let mut sessions: Vec<Session> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for ad in adapters {
        let det = ad.detect().map_err(|e| anyhow::anyhow!("[{}] 检测失败：{e}", ad.id()))?;
        if !det.installed {
            eprintln!("[{}] 跳过：{}", ad.id(), det.note.unwrap_or_else(|| "未安装".to_string()));
            continue;
        }
        let raws = ad.list(&opts).map_err(|e| anyhow::anyhow!("[{}] 列出会话失败：{e}", ad.id()))?;
        eprintln!("[{}] 发现 {} 个会话{}", ad.id(), raws.len(), det.note.map(|n| format!("（{n}）")).unwrap_or_default());
        let mut ok = 0usize;
        for raw in &raws {
            match ad.parse(raw, &opts) {
                Ok(s) => {
                    if s.turns.is_empty() {
                        continue;
                    }
                    if !prompt_lens_core::adapter::matches_project(s.project.as_deref(), opts.project_filter.as_deref()) {
                        continue;
                    }
                    sessions.push(s);
                    ok += 1;
                }
                Err(e) if e.contains("不匹配") => continue,
                Err(e) => errors.push(format!("[{}] {}: {e}", ad.id(), redact::redact(&raw.key))),
            }
        }
        eprintln!("[{}] 解析成功 {ok} 个", ad.id());
    }
    if let Some(l) = args.limit {
        sessions.truncate(l);
    }
    sessions.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    let metrics = metrics::analyze(&mut sessions);
    Ok(ScanResult { sessions, metrics, errors, notes })
}

fn print_summary(rep: &report::Report) {
    let s = &rep.summary;
    println!("PromptLens 扫描完成　{}", rep.generated_at);
    println!(
        "概览：会话 {} | 轮次 {} | 疑似返工 {}（{:.1}%）| 工具失败 {}/{}（{:.1}%）| 模型追问 {} | Token {} | 缓存命中 {}",
        s.sessions,
        s.turns,
        s.rework,
        s.rework_rate * 100.0,
        s.tool_errors,
        s.tool_calls,
        s.tool_error_rate * 100.0,
        s.asked_clarification,
        text::fmt_tokens(s.tokens_total),
        s.cache_hit_ratio.map(|r| format!("{:.0}%", r * 100.0)).unwrap_or_else(|| "-".to_string())
    );
    if rep.sources.len() > 1 {
        println!("按来源：");
        for r in &rep.sources {
            println!("  {:<12} 会话 {:>3}  轮次 {:>3}  返工 {:>3}  工具失败 {:>3}  Token {}", r.source, r.sessions, r.turns, r.rework, r.tool_errors, text::fmt_tokens(r.tokens_total));
        }
    }
    if !rep.projects.is_empty() {
        println!("按项目：");
        for p in rep.projects.iter().take(8) {
            println!(
                "  {:<24} 轮次 {:>3}  返工 {:>2}（{:>3.0}%）  失败率 {:>3.0}%  主要归因 {}",
                text::redact_paths(&p.project),
                p.turns,
                p.rework,
                p.rework_rate * 100.0,
                p.tool_error_rate * 100.0,
                p.main_attribution.as_deref().unwrap_or("-")
            );
        }
    }
    if !rep.attribution.is_empty() && s.rework > 0 {
        println!("返工归因：");
        for a in rep.attribution.iter().filter(|a| a.count > 0) {
            println!("  {} {}（{:.0}%）", a.label, a.count, a.ratio * 100.0);
        }
    }
    println!("主要问题：");
    for (i, issue) in rep.issues.iter().enumerate() {
        println!("  {}. {}", i + 1, issue);
    }
    if !rep.advice.is_empty() {
        println!("建议：");
        for a in &rep.advice {
            println!("  - {a}");
        }
    }
    if !rep.parse_errors.is_empty() {
        println!("解析失败 {} 条（详见报告末尾）", rep.parse_errors.len());
    }
}

fn write_report(rep: &report::Report, out: &Option<String>) -> Result<Option<String>> {
    let path = match out {
        Some(p) => p.clone(),
        None => return Ok(None),
    };
    std::fs::write(&path, rep.to_markdown()).with_context(|| format!("写入 {path} 失败"))?;
    Ok(Some(path))
}

fn write_html_report(rep: &report::Report, html: &Option<String>) -> Result<Option<String>> {
    let path = match html {
        Some(p) => p.clone(),
        None => return Ok(None),
    };
    std::fs::write(&path, rep.to_html()).with_context(|| format!("写入 {path} 失败"))?;
    Ok(Some(path))
}

fn cmd_scan(args: ScanArgs) -> Result<()> {
    let sr = run_scan(&args)?;
    let rep = report::build(&sr.sessions, &sr.metrics, Vec::new(), sr.errors.clone(), sr.notes.clone());
    if args.json {
        println!("{}", rep.to_json());
    } else {
        print_summary(&rep);
        if let Some(p) = write_report(&rep, &args.out)? {
            println!("报告已写入 {p}");
        }
        if let Some(p) = write_html_report(&rep, &args.html)? {
            println!("HTML 报告已写入 {p}");
        }
    }
    Ok(())
}

fn cmd_sample(args: SampleArgs) -> Result<()> {
    let scan = ScanArgs {
        source: args.source.clone(),
        since: args.since.clone(),
        project: args.project.clone(),
        path: args.path.clone(),
        out: None,
        html: None,
        json: false,
        max_lines: args.max_lines,
        limit: args.limit,
        no_redact: args.no_redact,
    };
    let sr = run_scan(&scan)?;
    // --since 在适配器层按文件 mtime 过滤（长期存活的会话文件 mtime 很新）；
    // 抽样还要按会话开始时间过滤一次，避免把上手期的老会话混进来。
    let since_ms = parse_since(&args.since)?;
    let keep: Vec<usize> = sr
        .sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| match (since_ms, s.started_at) {
            (Some(cut), Some(st)) => st >= cut,
            (Some(_), None) => false,
            _ => true,
        })
        .map(|(i, _)| i)
        .collect();
    let sessions: Vec<Session> = keep.iter().map(|&i| sr.sessions[i].clone()).collect();
    let metrics: Vec<SessionMetrics> = keep.iter().map(|&i| sr.metrics[i].clone()).collect();
    let rows = prompt_lens_core::sample::build_rows(&sessions, &metrics, args.n, args.seed);
    let csv = prompt_lens_core::sample::to_csv(&rows);
    std::fs::write(&args.out, csv).with_context(|| format!("写入 {} 失败", args.out))?;
    let rework = rows.iter().filter(|r| r.stratum == "rework").count();
    println!(
        "标注集已写入 {}：{} 轮（疑似返工 {} + 随机 {}，seed={}）",
        args.out,
        rows.len(),
        rework,
        rows.len() - rework,
        args.seed
    );
    println!("下一步：给 label_rework（yes/no）和 label_attribution（unclear_prompt/model_misread/tool_failure/scope_change）填上人工判断，然后运行 scripts/eval-labels.py。");
    Ok(())
}

fn cmd_review(args: ReviewArgs) -> Result<()> {
    let sr = run_scan(&args.scan)?;
    let targets = review::select_turns(&sr.sessions, &sr.metrics, args.sample);
    if targets.is_empty() {
        eprintln!("没有可评审的轮次（没有疑似返工，也没有高工具调用/被放弃的轮）");
    }
    let reviewer: Box<dyn Reviewer> = match args.reviewer.as_str() {
        "mock" => Box::new(review::MockReviewer),
        "claude" => Box::new(review::HeadlessReviewer::new(review::HeadlessKind::Claude, args.timeout)),
        "codex" => Box::new(review::HeadlessReviewer::new(review::HeadlessKind::Codex, args.timeout)),
        "dsh" => Box::new(review::HeadlessReviewer::new(review::HeadlessKind::Dsh, args.timeout)),
        "auto" => match review::detect_headless().first().copied() {
            Some(kind) => {
                if !args.yes {
                    eprintln!("将调用本机 `{}` 评审 {} 轮（只发送用户指令、模型回答摘录与工具摘要，路径已脱敏）。加 --yes 跳过此提示。", kind.label(), targets.len());
                }
                Box::new(review::HeadlessReviewer::new(kind, args.timeout))
            }
            None => {
                eprintln!("PATH 中没有 claude / codex / dsh，改用 mock 评审（仅验证流程）。");
                Box::new(review::MockReviewer)
            }
        },
        other => anyhow::bail!("--reviewer 只支持 auto | mock | claude | codex | dsh，收到 {other}"),
    };
    let cache = review::ReviewCache::new();
    let mut reviews = Vec::new();
    for (n, (sid, ti)) in targets.iter().enumerate() {
        let Some((s, m)) = sr.sessions.iter().zip(&sr.metrics).find(|(s, _)| &s.id == sid) else { continue };
        let Some(turn) = s.turns.get(*ti) else { continue };
        let prev = if *ti > 0 { s.turns.get(*ti - 1) } else { None };
        let tm = &m.turns[*ti];
        let input = review::ReviewInput::from_turns(turn, prev, tm);
        let key = input.cache_key(reviewer.name());
        let (out, cached) = if !args.no_cache {
            match cache.get(&key) {
                Some(o) => (Ok(o), true),
                None => (reviewer.review(&input), false),
            }
        } else {
            (reviewer.review(&input), false)
        };
        let (review, error) = match out {
            Ok(o) => {
                if !args.no_cache && !cached {
                    cache.put(&key, &o);
                }
                eprintln!(
                    "[review {}/{}] {} #{} → {}{}",
                    n + 1,
                    targets.len(),
                    s.source,
                    ti,
                    o.attribution.map(|a| a.label()).unwrap_or("未给出"),
                    if cached { "（缓存）" } else { "" }
                );
                (Some(o), None)
            }
            Err(e) => {
                eprintln!("[review {}/{}] {} #{} 失败：{e}", n + 1, targets.len(), s.source, ti);
                (None, Some(e))
            }
        };
        reviews.push(ReviewEntry {
            session_id: s.id.clone(),
            source: s.source.clone(),
            project: s.project.clone().unwrap_or_else(|| "(未知项目)".to_string()),
            turn_index: *ti,
            prompt_excerpt: text::one_line(&text::truncate(&text::redact_paths(&turn.user_prompt), 120)),
            rule_attribution: turn.attribution.as_ref().map(|a| a.kind.label().to_string()),
            review,
            error,
            cached,
        });
    }
    let mut notes = sr.notes.clone();
    notes.push(format!("评审器：{}；评审 {} 轮", reviewer.name(), reviews.len()));
    let rep = report::build(&sr.sessions, &sr.metrics, reviews, sr.errors.clone(), notes);
    if args.scan.json {
        println!("{}", rep.to_json());
    } else {
        print_summary(&rep);
        println!();
        for r in &rep.reviews {
            println!("轮 #{}　{}　{}", r.turn_index, text::redact_paths(&r.project), r.source);
            println!("  用户：{}", r.prompt_excerpt);
            println!("  规则归因：{}", r.rule_attribution.as_deref().unwrap_or("无"));
            if let Some(e) = &r.error {
                println!("  评审失败：{e}");
            }
            if let Some(v) = &r.review {
                println!("  评审归因：{}　{}", v.attribution.map(|a| a.label()).unwrap_or("未给出"), v.why);
                if !v.missing.is_empty() {
                    println!("  缺的约束：{}", v.missing.join("；"));
                }
                if !v.model_issues.is_empty() {
                    println!("  模型问题：{}", v.model_issues.join("；"));
                }
                if !v.rewrite.is_empty() {
                    println!("  改写建议：");
                    for line in v.rewrite.lines() {
                        println!("    {line}");
                    }
                }
            }
            println!();
        }
        let out = args.scan.out.clone().or_else(|| Some("prompt-lens-report.md".to_string()));
        if let Some(p) = write_report(&rep, &out)? {
            println!("报告已写入 {p}");
        }
        if let Some(p) = write_html_report(&rep, &args.scan.html)? {
            println!("HTML 报告已写入 {p}");
        }
    }
    if let Some(path) = &args.export_rules {
        let rules_found: Vec<String> = rep
            .reviews
            .iter()
            .filter_map(|r| r.review.as_ref().and_then(|v| v.rule.clone()))
            .collect();
        let (md, n) = rules::render_review_export(&rules_found);
        std::fs::write(path, md).with_context(|| format!("写入 {path} 失败"))?;
        eprintln!("规则片段已写入 {path}（{n} 条）");
    }
    Ok(())
}

fn resolve_config_path(source: hooks::HookSource, config: Option<std::path::PathBuf>) -> Result<std::path::PathBuf> {
    match config {
        Some(p) => Ok(p),
        None => {
            let home = prompt_lens_core::text::home_dir()
                .context("HOME / USERPROFILE 未设置，无法定位默认配置路径")?;
            Ok(source.default_config_path(&home))
        }
    }
}

fn print_config_change(change: &hooks::ConfigChange) {
    if !change.changed {
        println!("配置无需改动：{}", change.path.display());
        return;
    }
    if !change.diff.is_empty() {
        print!("{}", change.diff);
    }
    if change.dry_run {
        println!("（dry-run）未写入 {}", change.path.display());
    } else {
        if let Some(b) = &change.backup {
            println!("已备份原配置：{}", b.display());
        }
        println!("已写入：{}", change.path.display());
    }
}

fn cmd_init(args: InitArgs) -> Result<()> {
    let source = hooks::HookSource::parse(&args.source)
        .with_context(|| format!("--source 只支持 claude-code | codex，收到 {}", args.source))?;
    let path = resolve_config_path(source, args.config)?;
    let change = hooks::init_file(&path, source, args.dry_run)?;
    print_config_change(&change);
    Ok(())
}

fn cmd_uninstall(args: UninstallArgs) -> Result<()> {
    let source = hooks::HookSource::parse(&args.source)
        .with_context(|| format!("--source 只支持 claude-code | codex，收到 {}", args.source))?;
    let path = resolve_config_path(source, args.config)?;
    let change = hooks::uninstall_file(&path, source)?;
    print_config_change(&change);
    Ok(())
}

fn cmd_rules(args: RulesArgs) -> Result<()> {
    if let Some(f) = &args.format {
        if !matches!(f.as_str(), "agents" | "claude" | "dsh") {
            anyhow::bail!("--format 只支持 agents | claude | dsh，收到 {f}");
        }
    }
    let sr = run_scan(&args.scan)?;
    let cache = review::ReviewCache::new();
    let cached = cache.cached_rules();
    let rep = rules::build(&sr.sessions, &sr.metrics, &cached);
    if args.scan.json {
        let json = rep.to_json();
        if let Some(p) = &args.scan.out {
            std::fs::write(p, &json).with_context(|| format!("写入 {p} 失败"))?;
            eprintln!("规则 JSON 已写入 {p}");
        }
        println!("{json}");
    } else {
        let md = rules::render_markdown(&rep, args.format.as_deref());
        if let Some(p) = &args.scan.out {
            std::fs::write(p, md).with_context(|| format!("写入 {p} 失败"))?;
            println!("规则片段已写入 {p}（{} 条）", rep.rules.len());
        } else {
            print!("{md}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rules_and_review_args() {
        let cli = Cli::try_parse_from([
            "prompt-lens",
            "rules",
            "--source",
            "generic",
            "--path",
            "/tmp/a.jsonl",
            "--format",
            "agents",
            "--json",
        ])
        .unwrap();
        match cli.cmd {
            Cmd::Rules(args) => {
                assert_eq!(args.format.as_deref(), Some("agents"));
                assert!(args.scan.json);
                assert_eq!(args.scan.source, vec!["generic".to_string()]);
                assert_eq!(args.scan.path, vec!["/tmp/a.jsonl".to_string()]);
            }
            _ => panic!("应解析为 rules"),
        }

        let cli = Cli::try_parse_from(["prompt-lens", "review", "--reviewer", "dsh"]).unwrap();
        match cli.cmd {
            Cmd::Review(args) => assert_eq!(args.reviewer, "dsh"),
            _ => panic!("应解析为 review"),
        }

        let cli = Cli::try_parse_from(["prompt-lens", "sample", "--n", "40", "--seed", "7", "--out", "/tmp/l.csv"]).unwrap();
        match cli.cmd {
            Cmd::Sample(args) => {
                assert_eq!(args.n, 40);
                assert_eq!(args.seed, 7);
                assert_eq!(args.out, "/tmp/l.csv");
            }
            _ => panic!("应解析为 sample"),
        }

        let cli = Cli::try_parse_from(["prompt-lens", "scan", "--html", "/tmp/r.html"]).unwrap();
        match cli.cmd {
            Cmd::Scan(args) => assert_eq!(args.html.as_deref(), Some("/tmp/r.html")),
            _ => panic!("应解析为 scan"),
        }
    }
}
