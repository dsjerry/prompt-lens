//! 自包含 HTML 报告：单文件、无外部资源、内容全部 HTML 转义，可直接分享。

use crate::report::Report;
use crate::text;

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn pct(v: f64) -> String {
    format!("{:.0}%", v * 100.0)
}

/// 归因 key（unclear_prompt / model_misread / tool_failure / scope_change）→ 配色类
fn key_class(kind: &str) -> &'static str {
    match kind {
        "unclear_prompt" => "a-unclear",
        "model_misread" => "a-misread",
        "tool_failure" => "a-tool",
        "scope_change" => "a-scope",
        _ => "a-none",
    }
}

/// 中文归因标签（报告里的 label 字段）→ 配色类
fn label_class(label: &str) -> &'static str {
    match label {
        "需求不清" => "a-unclear",
        "模型理解偏差" => "a-misread",
        "工具失败" => "a-tool",
        "需求变更" => "a-scope",
        _ => "a-none",
    }
}

const CSS: &str = r#"
:root{
  --bg:#f6f6f4; --card:#ffffff; --ink:#1b1b1f; --muted:#6c6c75; --line:#e7e6e1;
  --amber:#a16207; --amber-bg:#fef3c7; --violet:#6d28d9; --violet-bg:#ede9fe;
  --red:#b91c1c; --red-bg:#fee2e2; --scope:#52525b; --scope-bg:#f1f1f4;
  --none:#a1a1aa; --none-bg:#f4f4f5; --ok:#047857; --ok-bg:#d1fae5;
}
@media (prefers-color-scheme: dark){
  :root{
    --bg:#101113; --card:#191a1d; --ink:#f1f1f2; --muted:#9d9da6; --line:#2a2b30;
    --amber:#fbbf24; --amber-bg:#3b2a08; --violet:#c4b5fd; --violet-bg:#2c2150;
    --red:#fca5a5; --red-bg:#3f1717; --scope:#d4d4d8; --scope-bg:#26272b;
    --none:#8b8b94; --none-bg:#212226; --ok:#6ee7b7; --ok-bg:#0c3a2d;
  }
}
*{box-sizing:border-box}
html{-webkit-text-size-adjust:100%}
body{margin:0;background:var(--bg);color:var(--ink);
  font:15px/1.6 -apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI","PingFang SC","Hiragino Sans GB","Microsoft YaHei",sans-serif}
.wrap{max-width:1000px;margin:0 auto;padding:40px 22px 64px}
.hero{padding:6px 0 26px;border-bottom:1px solid var(--line);margin-bottom:26px}
.eyebrow{font-size:12px;letter-spacing:.14em;font-weight:700;color:var(--muted);text-transform:uppercase}
h1{font-size:34px;line-height:1.15;letter-spacing:-.02em;margin:10px 0 8px}
.hero .meta{margin:0 0 14px;color:var(--muted);font-size:14px}
.pills{display:flex;flex-wrap:wrap;gap:8px}
.pill{font-size:12px;padding:3px 10px;border-radius:999px;border:1px solid var(--line);background:var(--card);color:var(--muted)}
.pill.ok{color:var(--ok);background:var(--ok-bg);border-color:transparent;font-weight:600}
h2{font-size:19px;letter-spacing:-.01em;margin:0 0 14px}
section{margin:0 0 30px}
.card{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:20px 22px}
.kpis{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:12px;margin-bottom:30px}
.kpi{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:16px 18px}
.kpi .v{font-size:28px;font-weight:700;letter-spacing:-.02em;line-height:1.1;font-variant-numeric:tabular-nums}
.kpi .l{font-size:12px;color:var(--muted);margin-top:6px}
.kpi .s{font-size:12px;color:var(--muted);margin-top:2px;font-variant-numeric:tabular-nums}
.kpi.primary{background:var(--ink);color:var(--bg);border-color:transparent}
.kpi.primary .l,.kpi.primary .s{color:inherit;opacity:.75}
.bars{display:flex;flex-direction:column;gap:10px}
.bar-row{display:grid;grid-template-columns:110px 1fr 84px;gap:12px;align-items:center;font-size:13px}
.bar-track{height:10px;border-radius:6px;background:var(--none-bg);overflow:hidden}
.bar-fill{height:100%;border-radius:6px;min-width:2px}
.bar-row .num{text-align:right;color:var(--muted);font-variant-numeric:tabular-nums}
.a-unclear .bar-fill, .bar-fill.a-unclear{background:var(--amber)}
.a-misread .bar-fill, .bar-fill.a-misread{background:var(--violet)}
.a-tool .bar-fill, .bar-fill.a-tool{background:var(--red)}
.a-scope .bar-fill, .bar-fill.a-scope{background:var(--scope)}
.a-none .bar-fill, .bar-fill.a-none{background:var(--none)}
.badge{display:inline-block;font-size:12px;font-weight:600;padding:2px 9px;border-radius:999px;white-space:nowrap}
.badge.a-unclear{color:var(--amber);background:var(--amber-bg)}
.badge.a-misread{color:var(--violet);background:var(--violet-bg)}
.badge.a-tool{color:var(--red);background:var(--red-bg)}
.badge.a-scope{color:var(--scope);background:var(--scope-bg)}
.badge.a-none{color:var(--none);background:var(--none-bg)}
.split{display:grid;grid-template-columns:1fr 1fr;gap:16px}
@media (max-width:760px){.split{grid-template-columns:1fr}h1{font-size:27px}}
.card h3{font-size:14px;margin:0 0 10px;color:var(--muted);font-weight:600;letter-spacing:.02em}
ol.issues{margin:0;padding-left:20px}
ol.issues li{margin:0 0 7px}
ul.advice{margin:0;padding-left:0;list-style:none}
ul.advice li{position:relative;padding-left:18px;margin:0 0 8px}
ul.advice li::before{content:"→";position:absolute;left:0;color:var(--muted)}
.scroll{overflow-x:auto}
table{width:100%;border-collapse:collapse;font-size:13.5px;font-variant-numeric:tabular-nums}
th{text-align:left;font-weight:600;color:var(--muted);font-size:12px;letter-spacing:.03em;padding:8px 10px;border-bottom:1px solid var(--line);white-space:nowrap}
td{padding:8px 10px;border-bottom:1px solid var(--line);vertical-align:top}
tr:last-child td{border-bottom:0}
td.num,th.num{text-align:right;white-space:nowrap}
.rate{display:inline-flex;align-items:center;gap:8px}
.rate .rt{width:56px;height:6px;border-radius:4px;background:var(--none-bg);overflow:hidden;display:inline-block}
.rate .rf{display:block;height:100%;background:var(--red);border-radius:4px}
.sample{border:1px solid var(--line);border-radius:12px;padding:14px 16px;margin-bottom:12px;background:var(--card)}
.sample:last-child{margin-bottom:0}
.sample-head{display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin-bottom:8px;font-size:12px;color:var(--muted)}
.sample-head .conf{font-variant-numeric:tabular-nums}
.quote{font-size:14px;margin:0 0 8px;padding:8px 12px;border-left:3px solid var(--line);background:var(--none-bg);border-radius:0 8px 8px 0;word-break:break-word}
.ev{font-size:12.5px;color:var(--muted);margin:0;padding-left:18px}
.ev li{margin:0 0 2px}
.toolbar{display:flex;flex-direction:column;gap:8px}
.toolbar .bar-row{grid-template-columns:150px 1fr 70px}
details{border:1px solid var(--line);border-radius:14px;background:var(--card);padding:0 18px}
details summary{cursor:pointer;padding:14px 0;font-weight:600;font-size:14px}
details[open] summary{border-bottom:1px solid var(--line)}
details table{margin:6px 0 12px}
.review-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:12px}
.review .rrow{font-size:13px;margin:0 0 6px}
.review pre{margin:6px 0 0;padding:10px 12px;background:var(--none-bg);border-radius:8px;white-space:pre-wrap;font-size:12.5px;word-break:break-word}
.muted{color:var(--muted)}
.empty{color:var(--muted);font-size:14px;margin:0}
footer{margin-top:36px;padding-top:18px;border-top:1px solid var(--line);color:var(--muted);font-size:12px;display:flex;flex-wrap:wrap;gap:8px;justify-content:space-between}
.tag{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;font-size:12px}
@media print{body{background:#fff}.wrap{max-width:none;padding:12px}}
"#;

pub fn render(rep: &Report) -> String {
    let s = &rep.summary;
    let mut h = String::with_capacity(32 * 1024);
    h.push_str("<!doctype html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    h.push_str(&format!(
        "<title>PromptLens 复盘报告 · {}</title>\n",
        esc(&rep.generated_at)
    ));
    h.push_str("<style>");
    h.push_str(CSS);
    h.push_str("</style>\n</head>\n<body>\n<main class=\"wrap\">\n");

    // ── Header ──────────────────────────────────────────────
    let sources = if rep.sources.is_empty() {
        "-".to_string()
    } else {
        rep.sources
            .iter()
            .map(|x| x.source.clone())
            .collect::<Vec<_>>()
            .join(" · ")
    };
    h.push_str("<header class=\"hero\">\n<div class=\"eyebrow\">PromptLens · AI 协作复盘</div>\n<h1>AI 编码复盘报告</h1>\n");
    h.push_str(&format!(
        "<p class=\"meta\">生成于 {} · 数据源 {}</p>\n",
        esc(&rep.generated_at),
        esc(&sources)
    ));
    h.push_str("<div class=\"pills\"><span class=\"pill ok\">本地生成</span><span class=\"pill\">路径已脱敏</span><span class=\"pill\">规则版归因 · 可复核</span></div>\n</header>\n");

    // ── KPI ────────────────────────────────────────────────
    let cache = s
        .cache_hit_ratio
        .map(|r| format!("{:.0}%", r * 100.0))
        .unwrap_or_else(|| "-".to_string());
    h.push_str("<section class=\"kpis\">\n");
    h.push_str(&format!(
        "<div class=\"kpi primary\"><div class=\"v\">{}</div><div class=\"l\">疑似返工率</div><div class=\"s\">{} / {} 轮</div></div>\n",
        pct(s.rework_rate),
        s.rework,
        s.turns
    ));
    h.push_str(&format!(
        "<div class=\"kpi\"><div class=\"v\">{}</div><div class=\"l\">工具失败率</div><div class=\"s\">{} / {} 次调用</div></div>\n",
        pct(s.tool_error_rate),
        s.tool_errors,
        s.tool_calls
    ));
    h.push_str(&format!(
        "<div class=\"kpi\"><div class=\"v\">{}</div><div class=\"l\">会话 / 轮次</div><div class=\"s\">{} 个会话</div></div>\n",
        s.turns,
        s.sessions
    ));
    h.push_str(&format!(
        "<div class=\"kpi\"><div class=\"v\">{}</div><div class=\"l\">Token</div><div class=\"s\">缓存命中 {}</div></div>\n",
        esc(&text::fmt_tokens(s.tokens_total)),
        cache
    ));
    h.push_str(&format!(
        "<div class=\"kpi\"><div class=\"v\">{}</div><div class=\"l\">模型追问</div><div class=\"s\">中止 {} · 出错 {}</div></div>\n",
        s.asked_clarification,
        s.abandoned,
        s.errored
    ));
    h.push_str(&format!(
        "<div class=\"kpi\"><div class=\"v\">{}</div><div class=\"l\">模型自我纠正</div><div class=\"s\">「抱歉 / 我刚才 / 错了」</div></div>\n",
        s.self_corrections
    ));
    h.push_str("</section>\n");

    // ── 归因分布 ────────────────────────────────────────────
    h.push_str("<section><h2>返工归因分布</h2>\n<div class=\"card\">\n");
    if s.rework == 0 {
        h.push_str(
            "<p class=\"empty\">未检出疑似返工轮。可以放宽时间范围，或换一个项目再扫描。</p>\n",
        );
    } else {
        let total = s.rework.max(1) as f64;
        h.push_str("<div class=\"bars\">\n");
        for a in &rep.attribution {
            if a.count == 0 && a.kind == "none" {
                continue;
            }
            let w = (a.ratio * 100.0).clamp(0.0, 100.0);
            h.push_str(&format!(
                "<div class=\"bar-row\"><span>{}</span><span class=\"bar-track\"><span class=\"bar-fill {}\" style=\"width:{:.1}%\"></span></span><span class=\"num\">{} 次 · {}</span></div>\n",
                esc(&a.label),
                esc(&key_class(&a.kind)),
                w,
                a.count,
                pct(a.count as f64 / total)
            ));
        }
        h.push_str("</div>\n");
    }
    h.push_str("</div></section>\n");

    // ── 问题与建议 ──────────────────────────────────────────
    if !rep.issues.is_empty() || !rep.advice.is_empty() {
        h.push_str("<section><h2>主要发现</h2>\n<div class=\"split\">\n");
        if !rep.issues.is_empty() {
            h.push_str("<div class=\"card\"><h3>问题</h3>\n<ol class=\"issues\">\n");
            for i in &rep.issues {
                h.push_str(&format!("<li>{}</li>\n", esc(i)));
            }
            h.push_str("</ol></div>\n");
        }
        if !rep.advice.is_empty() {
            h.push_str("<div class=\"card\"><h3>建议</h3>\n<ul class=\"advice\">\n");
            for a in &rep.advice {
                h.push_str(&format!("<li>{}</li>\n", esc(a)));
            }
            h.push_str("</ul></div>\n");
        }
        h.push_str("</div></section>\n");
    }

    // ── 按项目 ──────────────────────────────────────────────
    if !rep.projects.is_empty() {
        h.push_str("<section><h2>按项目</h2>\n<div class=\"card scroll\"><table>\n<thead><tr><th>项目</th><th class=\"num\">会话</th><th class=\"num\">轮次</th><th>返工率</th><th class=\"num\">工具失败率</th><th class=\"num\">Token</th><th>主要归因</th></tr></thead>\n<tbody>\n");
        for p in rep.projects.iter().take(12) {
            let w = (p.rework_rate * 100.0).clamp(0.0, 100.0);
            let attr = p.main_attribution.as_deref().unwrap_or("-");
            let badge = if attr == "-" {
                "<span class=\"muted\">-</span>".to_string()
            } else {
                format!(
                    "<span class=\"badge {}\">{}</span>",
                    label_class(attr),
                    esc(attr)
                )
            };
            h.push_str(&format!(
                "<tr><td class=\"tag\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td><span class=\"rate\"><span class=\"rt\"><span class=\"rf\" style=\"width:{:.0}%\"></span></span>{}</span></td><td class=\"num\">{}</td><td class=\"num\">{}</td><td>{}</td></tr>\n",
                esc(&text::redact_paths(&p.project)),
                p.sessions,
                p.turns,
                w,
                pct(p.rework_rate),
                pct(p.tool_error_rate),
                esc(&text::fmt_tokens(p.tokens_total)),
                badge
            ));
        }
        h.push_str("</tbody></table></div></section>\n");
    }

    // ── 按来源 ──────────────────────────────────────────────
    if !rep.sources.is_empty() {
        h.push_str("<section><h2>按来源</h2>\n<div class=\"card scroll\"><table>\n<thead><tr><th>来源</th><th class=\"num\">会话</th><th class=\"num\">轮次</th><th class=\"num\">返工</th><th class=\"num\">工具失败</th><th class=\"num\">Token</th></tr></thead>\n<tbody>\n");
        for r in &rep.sources {
            h.push_str(&format!(
                "<tr><td class=\"tag\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>\n",
                esc(&r.source),
                r.sessions,
                r.turns,
                r.rework,
                r.tool_errors,
                esc(&text::fmt_tokens(r.tokens_total))
            ));
        }
        h.push_str("</tbody></table></div></section>\n");
    }

    // ── 工具失败 ────────────────────────────────────────────
    let tools: Vec<_> = rep.tools.iter().filter(|t| t.errors > 0).take(8).collect();
    if !tools.is_empty() {
        let max_err = tools.iter().map(|t| t.errors).max().unwrap_or(1).max(1) as f64;
        h.push_str("<section><h2>工具失败 Top</h2>\n<div class=\"card toolbar\">\n");
        for t in tools {
            let w = (t.errors as f64 / max_err * 100.0).clamp(0.0, 100.0);
            h.push_str(&format!(
                "<div class=\"bar-row\"><span class=\"tag\">{}</span><span class=\"bar-track\"><span class=\"bar-fill a-tool\" style=\"width:{:.1}%\"></span></span><span class=\"num\">{} / {} 次</span></div>\n",
                esc(&t.name),
                w,
                t.errors,
                t.calls
            ));
        }
        h.push_str("</div></section>\n");
    }

    // ── 疑似返工轮 ──────────────────────────────────────────
    if !rep.rework_samples.is_empty() {
        h.push_str("<section><h2>疑似返工轮（节选）</h2>\n<div class=\"card\">\n");
        for r in rep.rework_samples.iter().take(12) {
            let attr = r.attribution.as_deref().unwrap_or("未归因");
            let conf = r
                .confidence
                .map(|c| format!("置信度 {:.2}", c))
                .unwrap_or_default();
            h.push_str("<div class=\"sample\">\n<div class=\"sample-head\">");
            h.push_str(&format!(
                "<span class=\"badge {}\">{}</span>",
                label_class(attr),
                esc(attr)
            ));
            if !conf.is_empty() {
                h.push_str(&format!("<span class=\"conf\">{}</span>", esc(&conf)));
            }
            h.push_str(&format!(
                "<span>{} · {} · 轮 #{}</span></div>\n",
                esc(&text::redact_paths(&r.project)),
                esc(&r.source),
                r.turn_index
            ));
            h.push_str(&format!(
                "<p class=\"quote\">{}</p>\n",
                esc(&r.prompt_excerpt)
            ));
            if !r.evidence.is_empty() {
                h.push_str("<ul class=\"ev\">\n");
                for e in &r.evidence {
                    h.push_str(&format!("<li>{}</li>\n", esc(e)));
                }
                h.push_str("</ul>\n");
            }
            h.push_str("</div>\n");
        }
        h.push_str("</div></section>\n");
    }

    // ── 逐轮评审 ────────────────────────────────────────────
    if !rep.reviews.is_empty() {
        h.push_str("<section><h2>逐轮评审</h2>\n<div class=\"review-grid\">\n");
        for r in &rep.reviews {
            h.push_str("<div class=\"card review\">\n");
            h.push_str(&format!(
                "<div class=\"sample-head\"><span>{} · {} · 轮 #{}</span></div>\n",
                esc(&text::redact_paths(&r.project)),
                esc(&r.source),
                r.turn_index
            ));
            h.push_str(&format!(
                "<p class=\"rrow\"><b>用户：</b>{}</p>\n",
                esc(&r.prompt_excerpt)
            ));
            h.push_str(&format!(
                "<p class=\"rrow\"><b>规则归因：</b>{}</p>\n",
                esc(r.rule_attribution.as_deref().unwrap_or("无"))
            ));
            if let Some(e) = &r.error {
                h.push_str(&format!(
                    "<p class=\"rrow\"><b>评审失败：</b>{}</p>\n",
                    esc(e)
                ));
            }
            if let Some(v) = &r.review {
                let rl = v.attribution.map(|a| a.label()).unwrap_or("未给出");
                h.push_str(&format!(
                    "<p class=\"rrow\"><b>评审归因：</b>{}　{}</p>\n",
                    esc(rl),
                    esc(&v.why)
                ));
                if !v.missing.is_empty() {
                    h.push_str(&format!(
                        "<p class=\"rrow\"><b>缺的约束：</b>{}</p>\n",
                        esc(&v.missing.join("；"))
                    ));
                }
                if !v.model_issues.is_empty() {
                    h.push_str(&format!(
                        "<p class=\"rrow\"><b>模型问题：</b>{}</p>\n",
                        esc(&v.model_issues.join("；"))
                    ));
                }
                if !v.rewrite.is_empty() {
                    h.push_str(&format!(
                        "<p class=\"rrow\"><b>改写建议：</b></p>\n<pre>{}</pre>\n",
                        esc(&v.rewrite)
                    ));
                }
                if let Some(rule) = &v.rule {
                    h.push_str(&format!(
                        "<p class=\"rrow\"><b>规则片段：</b>{}</p>\n",
                        esc(rule)
                    ));
                }
            }
            h.push_str("</div>\n");
        }
        h.push_str("</div></section>\n");
    }

    // ── 会话明细 ────────────────────────────────────────────
    if !rep.sessions.is_empty() {
        h.push_str(&format!(
            "<section><details><summary>会话明细（{}）</summary><div class=\"scroll\"><table>\n<thead><tr><th>来源</th><th>项目</th><th class=\"num\">轮次</th><th class=\"num\">返工</th><th class=\"num\">工具失败</th><th class=\"num\">Token</th><th class=\"num\">活跃时长</th><th>开始时间</th></tr></thead>\n<tbody>\n",
            rep.sessions.len()
        ));
        for x in &rep.sessions {
            h.push_str(&format!(
                "<tr><td class=\"tag\">{}</td><td class=\"tag\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td>{}</td></tr>\n",
                esc(&x.source),
                esc(&text::redact_paths(&x.project)),
                x.turns,
                x.rework,
                x.tool_errors,
                esc(&text::fmt_tokens(x.tokens_total)),
                esc(&text::fmt_duration(x.duration_ms)),
                esc(x.started_at.as_deref().unwrap_or("-"))
            ));
        }
        h.push_str("</tbody></table></div></details></section>\n");
    }

    // ── 解析说明 ────────────────────────────────────────────
    if !rep.parse_errors.is_empty() || !rep.notes.is_empty() {
        h.push_str("<section><h2>解析说明</h2>\n<div class=\"card\">\n");
        if !rep.parse_errors.is_empty() {
            h.push_str(&format!(
                "<p class=\"rrow\">解析失败：{} 条</p>\n",
                rep.parse_errors.len()
            ));
        }
        for n in &rep.notes {
            h.push_str(&format!("<p class=\"rrow\">{}</p>\n", esc(n)));
        }
        h.push_str("</div></section>\n");
    }

    h.push_str(&format!(
        "<footer><span>由 prompt-lens v{} 本地生成 · 页面不含任何外部请求</span><span>疑似返工由规则判定，并非精确标注</span></footer>\n",
        env!("CARGO_PKG_VERSION")
    ));
    h.push_str("</main>\n</body>\n</html>\n");
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_html() {
        let s = esc("<script>alert(\"x\") & 'y'</script>");
        assert!(!s.contains("<script"));
        assert!(s.contains("&lt;script&gt;"));
        assert!(s.contains("&quot;x&quot;"));
        assert!(s.contains("&#39;y&#39;"));
        assert!(s.contains("&amp;"));
    }

    #[test]
    fn renders_self_contained_report_without_external_links() {
        use crate::metrics;
        use crate::report;
        use crate::schema::{Session, Turn};

        let mut s = Session::new("generic", "sess-1", "/tmp/sess-1.jsonl");
        s.project = Some("/Users/me/demo".to_string());
        let mut t0 = Turn::new(0);
        t0.user_prompt = "改一下按钮".to_string();
        let mut t1 = Turn::new(1);
        t1.user_prompt = "不对，我要的是把 <script>alert(1)</script> 那个按钮改成红色".to_string();
        s.turns = vec![t0, t1];
        let mut sessions = vec![s];
        let m = metrics::analyze(&mut sessions);
        let rep = report::build(&sessions, &m, Vec::new(), Vec::new(), Vec::new());
        let html = render(&rep);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("AI 编码复盘报告"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        // 自包含：不引用外部资源
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        assert!(!html.contains("<link"));
    }
}
