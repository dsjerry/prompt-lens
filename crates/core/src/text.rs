//! 文本工具：不引入 regex，足够用的轻量判断。

pub fn count_occurrences(hay: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut n = 0;
    let mut start = 0;
    while let Some(pos) = hay[start..].find(needle) {
        n += 1;
        start += pos + needle.len();
    }
    n
}

pub fn has_any(hay: &str, words: &[&str]) -> bool {
    words.iter().any(|w| hay.contains(w))
}

pub fn matched_words(hay: &str, words: &[&str]) -> Vec<String> {
    words.iter().filter(|w| hay.contains(**w)).map(|w| w.to_string()).collect()
}

const FILE_EXTS: &[&str] = &[
    ".rs", ".ts", ".tsx", ".js", ".jsx", ".py", ".json", ".md", ".toml", ".yaml", ".yml", ".html",
    ".css", ".swift", ".go", ".java", ".kt", ".c", ".cpp", ".h", ".sh", ".sql", ".xml", ".txt",
    ".lock", ".vue", ".dart", ".rb", ".php",
];

/// 是否引用了文件/目录（路径或带扩展名的文件名）
pub fn has_path_ref(s: &str) -> bool {
    if s.contains("~/") || s.contains("/Users/") || s.contains("/home/") || s.contains("./") || s.contains("../") {
        return true;
    }
    let bytes = s.as_bytes();
    for ext in FILE_EXTS {
        let mut start = 0;
        while let Some(pos) = s[start..].find(ext) {
            let abs = start + pos;
            // 扩展名前必须紧挨字母/数字/下划线，排除句尾的 "..." 之类
            if abs > 0 {
                let prev = bytes[abs - 1];
                if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' || prev >= 0x80 {
                    // 扩展名后不能是字母（避免 "list." 误判）
                    let after = abs + ext.len();
                    if after >= bytes.len() || !bytes[after].is_ascii_alphabetic() {
                        return true;
                    }
                }
            }
            start += pos + ext.len();
        }
    }
    false
}

pub fn has_code(s: &str) -> bool {
    s.contains("```")
        || s.contains("\nfn ")
        || s.contains("\ndef ")
        || s.contains("\nclass ")
        || s.contains("\nconst ")
        || s.contains("\nimport ")
        || s.contains("\nfunction ")
        || s.contains("\nlet ")
        || s.contains("\nreturn ")
}

const ACCEPTANCE_WORDS: &[&str] = &[
    "期望", "应该", "必须", "不要", "不能", "测试", "验收", "预期", "确保", "要求", "需要", "应该",
    "should", "must", "expect", "test", "don't", "do not", "verify",
];

pub fn has_acceptance(s: &str) -> bool {
    let lower = s.to_lowercase();
    ACCEPTANCE_WORDS.iter().any(|w| lower.contains(w))
}

pub fn is_large_task(s: &str) -> bool {
    let chars = s.chars().count();
    if chars <= 500 {
        return false;
    }
    let connectors = count_occurrences(s, "然后") + count_occurrences(s, "并且") + count_occurrences(s, "同时") + count_occurrences(s, "另外");
    let bullets = s.lines().filter(|l| l.trim_start().starts_with('-') || l.trim_start().starts_with('*') || {
        let t = l.trim_start();
        t.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) && t.contains(". ")
    }).count();
    connectors + bullets >= 2
}

const CORRECTION_WORDS: &[&str] = &[
    "不对", "不是这样", "不是这个", "不是我要的", "搞错", "做错", "错了", "你没有", "你没", "我说的是", "我要的是",
    "为什么还是", "还是不行", "还是没", "不对劲", "重来", "重新来", "重新做", "重做", "再试一次", "再来一次",
    "not what", "wrong", "still not", "instead",
];

const CHANGE_WORDS: &[&str] = &["另外", "改成", "再加", "现在不要", "换个", "算了", "不用了", "改为", "换成", "顺便", "对了", "也应该", "也支持"];

pub fn correction_words(s: &str) -> Vec<String> {
    matched_words(s, CORRECTION_WORDS)
}

pub fn change_words(s: &str) -> Vec<String> {
    matched_words(s, CHANGE_WORDS)
}

/// 质疑 / 抱怨 / 报缺陷类返工信号（比 correction_words 更偏「结果不对 / 坏了」，而不是「你说错了」）
const PUSHBACK_PHRASES: &[&str] = &[
    // 没生效 / 坏了
    "没有效果", "没效果", "没生效", "不生效", "没反应", "没有反应", "没作用", "没有作用", "没变化", "没变", "还是不行",
    "还是没", "不行", "不能用", "不对劲", "不对", "错了", "坏了", "崩了", "搞坏",
    // 缺陷 / 丢失
    "乱码", "报错", "出错", "是不是有问题", "没了", "丢了", "被覆盖", "漏了", "少了", "没加上", "没有加上", "没带上",
    "没保存", "不见了", "卡住", "卡死", "白屏", "黑屏", "几乎没有",
    // 反问式质疑（限定组合，避免「为什么」单独命中普通提问）
    "为什么没", "为什么没有", "为什么还", "为什么几乎", "为什么要", "为什么用", "怎么没", "怎么没有", "怎么还",
    "怎么回事", "怎么会",
    // 程度 / 可见性抱怨
    "太小", "太大", "太久", "太慢", "有些小", "有些大", "几乎看不", "看不到", "察觉不到",
    "一片黑", "一片黑色",
    // 缺陷 / 未达预期（第二轮补充：来自真实基准 FN）
    "没看到", "并没有变", "没变成", "超出了", "你确定", "更差", "变差", "太差", "并不好", "效果不好", "不好用",
    "无法打开", "打不开", "无法选中", "无法通过", "样式问题", "依然存在", "依然没", "依然不",
    "反复强调", "反复说过", "一点都没", "毁了", "error[", "error TS", "error:", "build failed", "编译失败",
    "编译错误", "Refused to create", "Content-Security-Policy", "Uncaught", "TypeError", "ReferenceError",
    "SyntaxError", "闪退", "自动退出", "崩溃", "不应该出现", "都没有进行",
];

/// 指向「此前已给过要求」的措辞：出现时归因更可能是模型理解/执行偏差，而非需求不清
const PRIOR_REF_WORDS: &[&str] = &[
    "我指的是", "我说的是", "我让你", "我刚才", "我之前", "我给你", "刚才我", "刚才给", "前面我", "我前面", "你直接照搬",
    "直接照搬", "照搬了", "我发给你的", "发给你", "我的需求是", "我的要求是",
];

pub fn pushback_phrases(s: &str) -> Vec<String> {
    let mut out = matched_words(s, PUSHBACK_PHRASES);
    // 「有问题」需要排除普通疑问（有没有问题 / 没问题 / 什么问题）
    if s.contains("有问题")
        && !s.contains("有没有问题")
        && !s.contains("没问题")
        && !s.contains("什么问题")
        && !s.contains("哪里有问题")
        && !out.iter().any(|w| w == "有问题")
    {
        out.push("有问题".to_string());
    }
    // 「为什么…但是/却…」= 反问式抱怨
    if (s.contains("为什么") || s.contains("怎么"))
        && (s.contains("但是") || s.contains("却"))
        && !out.iter().any(|w| w == "为什么…但是…")
    {
        out.push("为什么…但是…".to_string());
    }
    // 「效果是有了，但是…」= 部分可用但有缺陷
    if s.contains("有了") && (s.contains("但是") || s.contains("但")) && !out.iter().any(|w| w == "有了，但是…") {
        out.push("有了，但是…".to_string());
    }
    // 疑问句里的「卡住/不行」多半在问状态或兼容性，不算抱怨
    if is_question(s) {
        out.retain(|w| !matches!(w.as_str(), "卡住" | "卡死" | "不行"));
    }
    out
}

/// 疑问句 / 追问语气
pub fn is_question(s: &str) -> bool {
    let t = s.trim_end();
    if t.ends_with('？') || t.ends_with('?') || t.ends_with('吗') {
        return true;
    }
    ["能不能", "能否", "可不可以", "是否", "如何"].iter().any(|w| s.contains(w))
}

/// 上一轮出错后，本轮像是在「重新让模型动手」的动作词
pub fn reissue_action(s: &str) -> bool {
    ["再试", "重试", "重新", "继续", "创建", "加上", "添加", "修改", "修复", "跑", "运行", "执行", "试一下",
     "改一下", "写一个", "做一个", "给我"]
        .iter()
        .any(|w| s.contains(w))
}

pub fn prior_ref_words(s: &str) -> Vec<String> {
    matched_words(s, PRIOR_REF_WORDS)
}

/// 强指向：单独出现就说明「之前明确给过要求」（弱指向如“我之前/我刚才”需要配合抱怨信号）
const PRIOR_REF_STRONG: &[&str] = &["我指的是", "我说的是", "我的需求是", "我的要求是", "你直接照搬", "直接照搬", "照搬了"];

pub fn prior_ref_strong(s: &str) -> Vec<String> {
    matched_words(s, PRIOR_REF_STRONG)
}

/// 对等性/补齐要求（「也应该」「也支持」）：算需求追加（scope_change），不当作缺陷
const PARITY_WORDS: &[&str] = &["也应该", "也支持"];

pub fn parity_words(s: &str) -> Vec<String> {
    matched_words(s, PARITY_WORDS)
}

/// 「上一轮产出明显坏了/缺了」的缺陷信号：这类归因通常是模型没接住已给的上下文，不是用户没说清
const DEFECT_PHRASES: &[&str] = &[
    "乱码", "报错", "出错", "是不是有问题", "坏了", "崩了", "卡死", "白屏", "黑屏", "不见了", "被覆盖", "丢了",
    "没加上", "没有加上", "漏了", "少了", "没带上", "没保存",
    // 质量缺陷型抱怨（第二轮补充：应归 model_misread，而不是 unclear_prompt）
    "没有效果", "没效果", "没生效", "不生效", "没作用", "没有作用", "没反应", "没有反应", "没变化", "没变",
    "并没有变", "没变成", "还是不行", "没解决", "没有解决", "没修复", "没有修复", "依然存在", "有问题",
    "样式问题", "无法打开", "打不开", "无法选中", "无法通过", "超出", "变差", "更差", "并不好", "效果不好",
    "一点都没", "毁了", "没看到", "更差", "更差",
    // 第三轮：真实基准里仍被误判为 unclear_prompt 的缺陷/质疑表达
    "几乎看不出", "看不出", "没有显示", "没显示", "依然不", "依然没", "错了", "搞错", "还是没有",
    "你确定", "没有能力", "为什么要", "为什么不是", "为什么还", "为什么这么", "error[", "error:", "build failed",
    "编译失败", "编译错误",
    // 第四轮：常见布局/渲染缺陷反馈
    "不对", "没有居中", "没居中", "一片黑", "一片黑色",
    // 浏览器/运行时错误与稳定性
    "Refused to create", "Content-Security-Policy", "Uncaught", "TypeError", "ReferenceError", "SyntaxError",
    "闪退", "自动退出", "崩溃", "crash", "不应该出现", "都没有进行",
];

pub fn defect_phrases(s: &str) -> Vec<String> {
    let mut out = matched_words(s, DEFECT_PHRASES);
    // 「对不对」是正常提问，不算缺陷
    if s.contains("对不对") {
        out.retain(|w| w != "不对");
    }
    if s.contains("有了") && (s.contains("但是") || s.contains("但")) && !out.iter().any(|w| w == "有了，但是…") {
        out.push("有了，但是…".to_string());
    }
    if (s.contains("为什么") || s.contains("怎么"))
        && (s.contains("但是") || s.contains("却"))
        && !out.iter().any(|w| w == "为什么…但是…")
    {
        out.push("为什么…但是…".to_string());
    }
    out
}

const SELF_CORRECTION_WORDS: &[&str] = &["抱歉", "我刚才", "错了，", "sorry", "my mistake", "actually,", "wait,", "让我重新"];

pub fn self_corrections(s: &str) -> usize {
    SELF_CORRECTION_WORDS.iter().map(|w| count_occurrences(s, w)).sum()
}

const GREETINGS: &[&str] = &["hi", "hello", "hey", "在吗", "在么", "你好", "test", "测试", "继续", "continue", "go on", "ok", "好的", "嗯", "是的", "对"];

/// 寒暄 / 确认 / 让模型继续：这类输入不算返工
pub fn is_greeting(s: &str) -> bool {
    let t = s.trim().to_lowercase();
    if t.is_empty() {
        return true;
    }
    if t.chars().count() <= 6 && GREETINGS.iter().any(|g| t == *g || t.contains(g)) {
        return true;
    }
    t.chars().count() <= 3
}

pub fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

/// 把多行压成单行，便于在表格里展示
pub fn one_line(s: &str) -> String {
    let mut out = String::new();
    for (i, line) in s.lines().map(str::trim).filter(|l| !l.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// 绝对路径脱敏：/Users/<name>/x → ~/x，/home/<name>/x → ~/x
/// 用户主目录：优先 HOME（Unix / 测试覆盖），其次 USERPROFILE（Windows），再 HOMEDRIVE+HOMEPATH。
pub fn home_dir() -> Option<std::path::PathBuf> {
    for key in ["HOME", "USERPROFILE"] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return Some(std::path::PathBuf::from(v));
            }
        }
    }
    if let (Ok(drive), Ok(path)) = (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
        let full = format!("{drive}{path}");
        if !full.trim().is_empty() {
            return Some(std::path::PathBuf::from(full));
        }
    }
    None
}

pub fn redact_paths(s: &str) -> String {
    let mut out = redact_windows_paths(s);
    for prefix in ["/Users/", "/home/"] {
        let mut result = String::new();
        let mut rest = out.as_str();
        while let Some(pos) = rest.find(prefix) {
            result.push_str(&rest[..pos]);
            let after = &rest[pos + prefix.len()..];
            match after.find('/') {
                Some(slash) => {
                    result.push('~');
                    rest = &after[slash..];
                }
                None => {
                    result.push('~');
                    rest = "";
                }
            }
        }
        result.push_str(rest);
        out = result;
    }
    out
}

/// Windows：`C:\Users\name\x` / `C:/Users/name/x` → `~\x` / `~/x`。
fn redact_windows_paths(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i].is_ascii_alphabetic()
            && i + 2 < b.len()
            && b[i + 1] == b':'
            && (b[i + 2] == b'\\' || b[i + 2] == b'/')
        {
            let sep = b[i + 2];
            let marker = if sep == b'\\' { "\\Users\\" } else { "/Users/" };
            let rest = &s[i + 2..];
            if let Some(after) = rest.strip_prefix(marker) {
                out.push('~');
                match after.find(sep as char) {
                    Some(pos) => i = i + 2 + marker.len() + pos,
                    None => i = b.len(),
                }
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn basename(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// ISO 8601 → epoch ms（支持 "2026-12-21T10:00:00.123Z" 与带偏移的写法，精度到毫秒）
pub fn iso_to_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    let num = |a: usize, z: usize| -> Option<i64> { s.get(a..z)?.parse::<i64>().ok() };
    let year = num(0, 4)?;
    let month = num(5, 7)?;
    let day = num(8, 10)?;
    let hour = num(11, 13)?;
    let min = num(14, 16)?;
    let sec = num(17, 19)?;
    let mut ms = 0i64;
    let mut offset_ms = 0i64;
    let mut idx = 19;
    let bytes_len = b.len();
    if idx < bytes_len && b[idx] == b'.' {
        let mut frac = String::new();
        idx += 1;
        while idx < bytes_len && b[idx].is_ascii_digit() {
            frac.push(b[idx] as char);
            idx += 1;
        }
        let frac3: String = frac.chars().take(3).collect();
        if !frac3.is_empty() {
            ms = frac3.parse::<i64>().ok()? * 10i64.pow(3 - frac3.len() as u32);
        }
    }
    if idx < bytes_len && (b[idx] == b'+' || b[idx] == b'-') {
        let sign = if b[idx] == b'-' { -1 } else { 1 };
        let oh = num(idx + 1, idx + 3)?;
        let om = num(idx + 4, idx + 6)?;
        offset_ms = sign * (oh * 3600 + om * 60) * 1000;
    }
    let days = days_from_civil(year, month, day);
    Some(((days * 24 + hour) * 60 + min) * 60 * 1000 + sec * 1000 + ms - offset_ms)
}

/// Howard Hinnant 的 civil_from_days 逆运算
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// epoch ms → 本地时区 "YYYY-MM-DD HH:MM"
pub fn fmt_datetime(ms: i64) -> String {
    let local = ms + local_offset_ms(ms);
    let secs = local.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", y, m, d, rem / 3600, (rem % 3600) / 60)
}

/// 某一时刻的本地时区偏移（毫秒），通过 libc::localtime_r 取得
fn local_offset_ms(at_ms: i64) -> i64 {
    #[cfg(unix)]
    {
        let t: libc::time_t = (at_ms.div_euclid(1000)) as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::localtime_r(&t, &mut tm) };
        if ok.is_null() {
            return 0;
        }
        return (tm.tm_gmtoff as i64) * 1000;
    }
    #[cfg(not(unix))]
    {
        let _ = at_ms;
        0
    }
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn fmt_duration(ms: Option<u64>) -> String {
    match ms {
        None => "-".to_string(),
        Some(ms) if ms < 60_000 => format!("{}s", ms / 1000),
        Some(ms) if ms < 3_600_000 => format!("{}m{:02}s", ms / 60_000, (ms % 60_000) / 1000),
        Some(ms) => format!("{}h{:02}m", ms / 3_600_000, (ms % 3_600_000) / 60_000),
    }
}

pub fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso() {
        assert_eq!(iso_to_ms("2024-01-01T00:00:00Z"), Some(1704067200000));
        assert_eq!(iso_to_ms("2026-12-21T10:00:00.123Z"), iso_to_ms("2026-12-21T18:00:00.123+08:00"));
    }

    #[test]
    fn windows_paths_redacted() {
        assert_eq!(redact_paths(r"C:\Users\Alice\work\proj"), r"~\work\proj");
        assert_eq!(redact_paths("D:/Users/bob/x"), "~/x");
        assert_eq!(redact_paths(r"see C:\Users\Alice\a.rs and /Users/carol/b"), r"see ~\a.rs and ~/b");
    }

    #[test]
    fn paths() {
        assert!(has_path_ref("改一下 crates/core/src/lib.rs"));
        assert!(has_path_ref("看 ~/Workspace 下的文件"));
        assert!(!has_path_ref("这样就行了."));
        assert_eq!(redact_paths("/Users/dsjerry/Workspace/x"), "~/Workspace/x");
    }
}
