//! 文本保护掩码与 CJK 检测：确保代码块、行内代码、URL、文件路径、@引用、CLI 参数等
//! 在翻译往返中逐字节无损保留；若模型破坏或遗漏任意占位符，则判定翻译失败。

use anyhow::{bail, Result};

/// 判断文本是否包含 CJK（中文/日文假名/韩文等非拉丁表意字符）
pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(is_cjk_char)
}

/// 判断文本是否包含中文汉字（不含纯日文假名或纯韩文，用于检测是否可能触发 Claude 中文风控/降智）
pub fn contains_han(text: &str) -> bool {
    text.chars().any(is_han_char)
}

#[inline]
fn is_han_char(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x2FDF     // CJK Radicals Supplement & Kangxi Radicals
        | 0x3400..=0x4DBF   // CJK Extension A
        | 0x4E00..=0x9FFF   // CJK Unified Ideographs
        | 0xF900..=0xFAFF   // CJK Compatibility Ideographs
        | 0x20000..=0x2A6DF // CJK Extension B
        | 0x2A700..=0x2CEAF // CJK Extension C-F
        | 0x2F800..=0x2FA1F // CJK Compatibility Ideographs Supplement
        | 0x30000..=0x323AF // CJK Extension G-I
    )
}

#[inline]
fn is_cjk_char(c: char) -> bool {
    is_han_char(c)
        || matches!(
            c as u32,
            0x3040..=0x309F // Hiragana
            | 0x30A0..=0x30FF // Katakana
            | 0xAC00..=0xD7AF // Hangul Syllables
        )
}

/// 掩码后的结果
#[derive(Debug, Clone)]
pub struct MaskedText {
    pub masked: String,
    pub spans: Vec<String>,
    /// 保证与原文无碰撞的占位符前缀（默认为 `<<LL_PH_`）
    pub prefix: String,
}

fn choose_collision_free_prefix(input: &str) -> String {
    let base = "<<LL_PH_";
    if !input.contains(base) {
        return base.to_string();
    }
    let mut nonce = 1u32;
    loop {
        let candidate = format!("<<LL_PH{nonce}_");
        if !input.contains(&candidate) {
            return candidate;
        }
        nonce += 1;
    }
}

/// 将受保护片段替换为 `<<LL_PH_N>>`（冲突时自动加 nonce）占位符，保护：
/// 1. Fenced code blocks (```...``` 或 ~~~...~~~)
/// 2. Inline code (`...` 支持多反引号，不跨空行吞没正文)
/// 3. URL (`https://...` / `http://...`)
/// 4. 明确的 Unix/Windows 文件路径、`@mention`、`--cli-flag`
pub fn mask_protected_spans(input: &str) -> MaskedText {
    let prefix = choose_collision_free_prefix(input);
    let mut spans = Vec::new();
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        // 1. Fenced code block at start of line (or start of string)
        let at_line_start = i == 0 || bytes[i - 1] == b'\n';
        if at_line_start {
            // Allow up to 3 leading spaces before fence
            let mut j = i;
            while j < len && j - i < 3 && bytes[j] == b' ' {
                j += 1;
            }
            if j + 2 < len
                && ((bytes[j] == b'`' && bytes[j + 1] == b'`' && bytes[j + 2] == b'`')
                    || (bytes[j] == b'~' && bytes[j + 1] == b'~' && bytes[j + 2] == b'~'))
            {
                let fence_ch = bytes[j];
                let mut fence_len = 0;
                while j + fence_len < len && bytes[j + fence_len] == fence_ch {
                    fence_len += 1;
                }
                // Find end of opening fence line
                let mut k = j + fence_len;
                while k < len && bytes[k] != b'\n' {
                    k += 1;
                }
                let info_str = &input[j + fence_len..k];
                // CommonMark: backtick fence info string cannot contain backticks
                let valid_fence = fence_ch != b'`' || !info_str.contains('`');
                if valid_fence {
                    if k < len {
                        k += 1; // include '\n'
                    }
                    // Scan until closing fence or EOF
                    let mut closed = false;
                    let mut end = len;
                    while k < len {
                        let mut p = k;
                        while p < len && p - k < 3 && bytes[p] == b' ' {
                            p += 1;
                        }
                        let mut close_len = 0;
                        while p + close_len < len && bytes[p + close_len] == fence_ch {
                            close_len += 1;
                        }
                        let mut line_end = k;
                        while line_end < len && bytes[line_end] != b'\n' {
                            line_end += 1;
                        }
                        if close_len >= fence_len
                            && input[p + close_len..line_end].trim().is_empty()
                        {
                            end = if line_end < len { line_end + 1 } else { line_end };
                            closed = true;
                            break;
                        }
                        k = if line_end < len { line_end + 1 } else { len };
                    }
                    // Unclosed fence containing Han prose must NOT swallow the rest of the prompt
                    // (otherwise Chinese leaks untranslated to Claude).
                    if closed || !contains_han(&input[i..end]) {
                        let idx = spans.len();
                        spans.push(input[i..end].to_string());
                        out.push_str(&format!("{prefix}{idx}>>"));
                        i = end;
                        continue;
                    }
                }
            }
        }

        // 2. Inline code (`...`)
        if bytes[i] == b'`' {
            let mut ticks = 0;
            while i + ticks < len && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            if let Some(rel_end) = find_closing_ticks(&input[i + ticks..], ticks) {
                let end = i + ticks + rel_end + ticks;
                let idx = spans.len();
                spans.push(input[i..end].to_string());
                out.push_str(&format!("{prefix}{idx}>>"));
                i = end;
                continue;
            }
            // 未闭合的连续反引号（如 ``）整段原样输出并跳过，防止滑落为单反引号误吞后续中文
            out.push_str(&input[i..i + ticks]);
            i += ticks;
            continue;
        }

        // 3. URLs (http:// or https://), preserving balanced parentheses like Wikipedia links
        if input[i..].starts_with("https://") || input[i..].starts_with("http://") {
            let mut end = i;
            let mut paren_depth: usize = 0;
            while end < len {
                let ch = input[end..].chars().next().unwrap();
                if ch == '(' {
                    paren_depth += 1;
                } else if ch == ')' {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                } else if ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | ']' | '`' | '，' | '。' | '；') {
                    break;
                }
                end += ch.len_utf8();
            }
            if end > i + 8 {
                let idx = spans.len();
                spans.push(input[i..end].to_string());
                out.push_str(&format!("{prefix}{idx}>>"));
                i = end;
                continue;
            }
        }

        // 4. Token-level protection at word/whitespace boundary:
        //    - @mentions (e.g., @src/main.rs, @session:abc)
        //    - Unix/Windows paths (/foo/bar.rs, ./a/b, ~/foo, C:\Users\foo\bar.rs) or relative paths with extension
        //    - CLI long flags (--flag-name or --flag=value)
        let at_tok_start = i == 0
            || input[..i]
                .chars()
                .next_back()
                .map(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\'' | '：' | ':' | '，' | ','))
                .unwrap_or(true);
        if at_tok_start {
            if let Some(tok_end) = match_protected_token(input, i) {
                let idx = spans.len();
                spans.push(input[i..tok_end].to_string());
                out.push_str(&format!("{prefix}{idx}>>"));
                i = tok_end;
                continue;
            }
        }

        // Advance one UTF-8 character
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    MaskedText {
        masked: out,
        spans,
        prefix,
    }
}

fn find_closing_ticks(s: &str, ticks: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Never swallow across paragraph boundaries (\n\n, \r\n\r\n, or whitespace-only blank lines)
        if bytes[i] == b'\n' {
            let mut j = i + 1;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\r') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'\n' {
                return None;
            }
        }
        if bytes[i] == b'`' {
            let mut count = 0;
            while i + count < bytes.len() && bytes[i + count] == b'`' {
                count += 1;
            }
            if count == ticks {
                return Some(i);
            }
            i += count;
        } else {
            i += 1;
        }
    }
    None
}

fn match_protected_token(input: &str, start: usize) -> Option<usize> {
    let rest = &input[start..];
    // Extract contiguous ASCII non-whitespace token (stopping before CJK or closing punctuation)
    let mut end = start;
    for ch in rest.chars() {
        if !ch.is_ascii()
            || ch.is_ascii_whitespace()
            || matches!(ch, '"' | '\'' | '`' | '<' | '>' | ')' | ']' | '}' | ',' | ';')
        {
            break;
        }
        end += ch.len_utf8();
    }
    // Strip trailing sentence punctuation like '.' or ':' unless part of path
    while end > start {
        let last = input.as_bytes()[end - 1];
        if matches!(last, b'.' | b':' | b'?' | b'!') {
            end -= 1;
        } else {
            break;
        }
    }
    let tok = &input[start..end];
    if tok.len() < 3 {
        return None;
    }

    // @mention (file/session mention like @src/main.rs or @looklook)
    if tok.starts_with('@') && tok.len() >= 2 && tok.as_bytes()[1].is_ascii_alphanumeric()
        || (tok.starts_with("@/") || tok.starts_with("@./"))
    {
        return Some(end);
    }

    // CLI long flag: --foo-bar or --foo=bar
    if tok.starts_with("--") && tok.len() >= 4 && tok.as_bytes()[2].is_ascii_alphabetic() {
        return Some(end);
    }

    // Windows drive path: C:\Users\foo\bar.rs or D:\src\main.rs
    if tok.len() >= 4
        && tok.as_bytes()[0].is_ascii_alphabetic()
        && tok.as_bytes()[1] == b':'
        && tok.as_bytes()[2] == b'\\'
    {
        return Some(end);
    }

    // File path: starts with ./, ../, ~/, or / with at least one slash + path char,
    // OR contains '/' and a common code/config extension
    if (tok.starts_with("./") || tok.starts_with("../") || tok.starts_with("~/")) && tok.len() >= 3 {
        return Some(end);
    }
    if tok.starts_with('/') && tok[1..].contains('/') && tok.len() >= 4 {
        return Some(end);
    }
    if tok.contains('/') && !tok.starts_with('/') {
        let segs: Vec<&str> = tok.split('/').collect();
        if segs.len() >= 2 && segs.iter().all(|s| !s.is_empty()) {
            let last = segs.last().unwrap();
            if last.contains('.') && last.split('.').last().map(|ext| ext.len() >= 1 && ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or(false) {
                return Some(end);
            }
        }
    }

    None
}

/// 将翻译结果中的占位符还原为原始受保护片段，并严格校验所有占位符 100% 存在且未重复。
pub fn restore_protected_spans(translated: &str, masked: &MaskedText) -> Result<String> {
    let mut result = translated.to_string();
    for (idx, original) in masked.spans.iter().enumerate() {
        let token = format!("{}{idx}>>", masked.prefix);
        let count = result.matches(&token).count();
        if count != 1 {
            bail!(
                "translation corrupted protected placeholder {token} (expected 1 occurrence, found {count})"
            );
        }
        result = result.replacen(&token, original, 1);
    }
    // Check no stray unreplaced tokens with our collision-free prefix remain
    if result.contains(&masked.prefix) {
        bail!("translation emitted unexpected placeholder token");
    }
    Ok(result)
}

/// 拆分斜杠命令：
/// - Built-in 控制命令（/model, /effort, /fast, /resume, /fork, /branch, /clear, /new, /rename, /compact, /help, /status, /cost, /doctor, /exit, /quit, /login, /logout, /mcp, /hooks, /permissions, /config）或 `!cmd`：不翻译。
/// - 自定义 prompt/skill 斜杠命令（例如 `/review 请帮我看下这个 PR`、`/goal 完成重构`）：保留 `/cmd` 前缀不变，仅翻译后面的自然语言参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashSplit<'a> {
    /// 不应翻译（内置控制命令或 `!` shell 命令）
    Skip,
    /// 普通文本（整段按掩码规则翻译）
    Full(&'a str),
    /// 保留前缀（含尾随空格），仅翻译参数部分
    PrefixAndArgs { prefix: &'a str, args: &'a str },
}

const BUILTIN_SLASH_CMDS: &[&str] = &[
    "/model",
    "/effort",
    "/fast",
    "/resume",
    "/fork",
    "/branch",
    "/clear",
    "/new",
    "/rename",
    "/help",
    "/status",
    "/cost",
    "/doctor",
    "/exit",
    "/quit",
    "/login",
    "/logout",
    "/mcp",
    "/hooks",
    "/permissions",
    "/config",
    "/init",
    "/vim",
    "/terminal-setup",
    "/usage",
    "/context",
    "/export",
    "/todos",
    "/add-dir",
    "/plugin",
    "/agents",
    "/bashes",
    "/ide",
    "/release-notes",
];

pub fn split_slash_command(text: &str) -> SlashSplit<'_> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return SlashSplit::Skip;
    }
    if trimmed.starts_with('!') {
        return SlashSplit::Skip;
    }
    if !trimmed.starts_with('/') {
        return SlashSplit::Full(text);
    }
    // Extract command token
    let cmd_end = trimmed
        .find(|c: char| c.is_whitespace())
        .unwrap_or(trimmed.len());
    let cmd = &trimmed[..cmd_end];
    let cmd_lower = cmd.to_ascii_lowercase();
    if BUILTIN_SLASH_CMDS.contains(&cmd_lower.as_str()) {
        return SlashSplit::Skip;
    }
    let rest = &trimmed[cmd_end..];
    if rest.trim().is_empty() {
        return SlashSplit::Skip;
    }
    // Preserve leading whitespace + command + separator whitespace
    let leading_ws = text.len() - trimmed.len();
    let sep_ws = rest.len() - rest.trim_start().len();
    let prefix_end = leading_ws + cmd_end + sep_ws;
    SlashSplit::PrefixAndArgs {
        prefix: &text[..prefix_end],
        args: &text[prefix_end..],
    }
}

/// 翻译结果基本健全性校验：拒绝空输出或严重截断/异常膨胀
pub fn validate_translation_sanity(masked: &MaskedText, translated_masked: &str) -> Result<()> {
    let src = masked.masked.trim();
    let dst = translated_masked.trim();
    if !src.is_empty() && dst.is_empty() {
        bail!("translator returned empty output");
    }
    // Strip placeholders before comparing prose lengths
    let src_len = strip_placeholders(src, &masked.prefix).chars().count();
    let dst_len = strip_placeholders(dst, &masked.prefix).chars().count();
    if src_len >= 40 && dst_len > 0 {
        // CJK -> English can expand up to ~5x in char count; English -> CJK can shrink to ~0.15x.
        // Only reject extreme collapse (< 10%) or runaway hallucination (> 12x).
        if dst_len * 10 < src_len {
            bail!("translator output unexpectedly truncated ({dst_len} vs {src_len} chars)");
        }
        if dst_len > src_len * 12 {
            bail!("translator output unexpectedly exploded ({dst_len} vs {src_len} chars)");
        }
    }
    Ok(())
}

fn strip_placeholders(s: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find(prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        if let Some(end) = after.find(">>") {
            rest = &after[end + 2..];
        } else {
            out.push_str(&rest[pos..]);
            break;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_and_restores_code_urls_paths_and_flags() {
        let src = "请检查 `src/main.rs` 和 https://example.com/a?b=1，运行 --no-verify，然后修改 src/chat/mod.rs 和 C:\\Users\\dev\\app.rs：\n```rust\nfn main() { println!(\"你好\"); }\n```\n顺便看下 @looklook-client/Cargo.toml。";
        let m = mask_protected_spans(src);
        assert!(m.spans.len() >= 6, "spans: {:?}", m.spans);
        assert!(!m.masked.contains("fn main()"));
        assert!(!m.masked.contains("https://example.com/a?b=1"));
        assert!(!m.masked.contains("--no-verify"));
        assert!(!m.masked.contains("C:\\Users\\dev\\app.rs"));
        let fake_tr = m.masked.replace("请检查", "Please check");
        let restored = restore_protected_spans(&fake_tr, &m).unwrap();
        assert!(restored.contains("fn main() { println!(\"你好\"); }"));
        assert!(restored.contains("https://example.com/a?b=1"));
        assert!(restored.contains("--no-verify"));
        assert!(restored.contains("src/chat/mod.rs"));
        assert!(restored.contains("C:\\Users\\dev\\app.rs"));
        assert!(restored.contains("@looklook-client/Cargo.toml"));
    }

    #[test]
    fn avoids_placeholder_collision_in_user_input() {
        let src = "用户粘贴了 <<LL_PH_0>> 以及 `foo.rs` 请帮我检查";
        let m = mask_protected_spans(src);
        assert_ne!(m.prefix, "<<LL_PH_");
        let fake_tr = m.masked.replace("请帮我检查", "please check");
        let restored = restore_protected_spans(&fake_tr, &m).unwrap();
        assert!(restored.contains("<<LL_PH_0>>"));
        assert!(restored.contains("`foo.rs`"));
    }

    #[test]
    fn stray_backtick_and_unclosed_fence_do_not_swallow_chinese_prose() {
        let stray = "这里有一个孤立反引号 ` 后面是正文\n\n第二段中文内容 `foo` 结尾";
        let m1 = mask_protected_spans(stray);
        assert!(contains_han(&m1.masked), "stray backtick must not mask Chinese across paragraphs");

        let unclosed = "```rust\n请帮我把这段中文说明也翻译一下";
        let m2 = mask_protected_spans(unclosed);
        assert!(contains_han(&m2.masked), "unclosed fence with Han must not swallow prose");

        let double_unclosed = "未闭合双反引号 `` 后面有中文和 `code`";
        let m3 = mask_protected_spans(double_unclosed);
        assert!(m3.masked.contains("后面有中文和"), "unclosed double backtick must not pair with single backtick");
        assert!(m3.spans.iter().any(|s| s == "`code`"));

        let wiki = "参考 https://en.wikipedia.org/wiki/Rust_(programming_language) 说明";
        let m4 = mask_protected_spans(wiki);
        assert!(m4.spans.iter().any(|s| s == "https://en.wikipedia.org/wiki/Rust_(programming_language)"));
    }

    #[test]
    fn rejects_missing_or_duplicated_placeholder() {
        let m = mask_protected_spans("修改 `foo.rs` 即可");
        assert!(restore_protected_spans("Modify it", &m).is_err());
        assert!(restore_protected_spans("<<LL_PH_0>> and <<LL_PH_0>>", &m).is_err());
    }

    #[test]
    fn slash_command_split_rules() {
        assert_eq!(split_slash_command("/model sonnet"), SlashSplit::Skip);
        assert_eq!(split_slash_command("/rename 测试标题"), SlashSplit::Skip);
        assert_eq!(split_slash_command("/usage"), SlashSplit::Skip);
        assert_eq!(split_slash_command("!git status"), SlashSplit::Skip);
        assert_eq!(
            split_slash_command("/compact 只保留登录鉴权上下文"),
            SlashSplit::PrefixAndArgs {
                prefix: "/compact ",
                args: "只保留登录鉴权上下文"
            }
        );
        assert_eq!(
            split_slash_command("/review 请检查这里的并发竞态"),
            SlashSplit::PrefixAndArgs {
                prefix: "/review ",
                args: "请检查这里的并发竞态"
            }
        );
        assert_eq!(
            split_slash_command("帮我修复这个 bug"),
            SlashSplit::Full("帮我修复这个 bug")
        );
    }

    #[test]
    fn cjk_detection() {
        assert!(contains_han("请修复 bug"));
        assert!(!contains_han("Please fix this bug"));
        assert!(!contains_han("foo（bar）"));
        assert!(!contains_han("こんにちは"));
        assert!(contains_cjk("こんにちは"));
    }

    #[test]
    fn translation_sanity_guard() {
        let m1 = mask_protected_spans("Hello world");
        assert!(validate_translation_sanity(&m1, "你好世界").is_ok());
        assert!(validate_translation_sanity(&m1, "   ").is_err());
        let src_long = "Please translate this sufficiently long English sentence into Chinese.";
        let m2 = mask_protected_spans(src_long);
        let bloated = "a".repeat(2000);
        assert!(validate_translation_sanity(&m2, &bloated).is_err());
        assert!(validate_translation_sanity(&m2, "短").is_err());
    }
}
