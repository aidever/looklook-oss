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

/// 仅对文字系统有足够区分度的目标做本地短路。母语配置不能证明用户
/// 正在用哪种语言，尤其不能因为没有汉字就跳过英文到德语等翻译。
pub fn needs_translation(masked: &MaskedText, target: &str, native: Option<&str>) -> bool {
    let prose = strip_placeholders(&masked.masked, &masked.prefix);
    let letters = prose.chars().filter(|c| c.is_alphabetic());
    if letters.clone().next().is_none() {
        return false;
    }
    let kana = |c| matches!(c, 'ぁ'..='ヿ' | 'ｦ'..='ﾝ');
    let hangul = |c| matches!(c, '가'..='힣' | 'ㄱ'..='ㆎ' | 'ᄀ'..='ᇿ');
    let likely_target = match target {
        // 对使用非拉丁文字的中日韩用户，保留常见的纯 ASCII 英文快捷回复。
        "en" if native.is_some_and(|s| matches!(s, "zh-CN" | "zh-TW" | "ja" | "ko" | "en")) => {
            letters.clone().all(|c| c.is_ascii())
        }
        "ja" => letters.clone().any(kana) && letters.clone().all(|c| kana(c) || is_han_char(c)),
        "ko" => letters.clone().all(hangul),
        // 简繁互转也要经翻译服务。
        "zh-CN" | "zh-TW" if native == Some(target) => letters.clone().all(is_han_char),
        _ => false,
    };
    !likely_target
}

// Both translation and MCP export must recognize the same credential labels.
// Translation restores the original locally, while MCP discards the value.
pub(crate) const SECRET_LABEL: &str = r"(?:authorization|password|passwd|passphrase|token|api[_ -]?key|secret|otp|verification[_ -]?code|密码|密碼|口令|验证码|驗證碼|校验码|动态码|令牌|密钥|金鑰|秘钥)";

fn sensitive_assignment(rest: &str) -> Option<usize> {
    static ASSIGN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r#"(?i)^(?:--)?(?:[a-z0-9_-]+[_-])?{SECRET_LABEL}["']?\s*[:=：]\s*(?:(?:bearer|basic)\s+)?(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|“[^”]*”|[^\s<>，。；]+)"#
        )).unwrap()
    });
    ASSIGN.find(rest).map(|m| m.end())
}

/// 附件行由 composeMessage 生成。路径可含空格、括号、汉字，不能按普通词边界拆开。
fn structured_span(input: &str, pos: usize) -> Option<usize> {
    let rest = &input[pos..];
    // Protect markup and attributes (including quoted '>'), leaving prose translatable.
    if rest.starts_with('<') {
        static TAG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r#"^</?[a-zA-Z][a-zA-Z0-9_.:-]*(?:\s+(?:[^<>"']|"[^"]*"|'[^']*')*)?/?>"#,
            )
            .unwrap()
        });
        return TAG.find(rest).map(|m| pos + m.end());
    }
    if rest.starts_with("[Attached file: ") && (pos == 0 || input.as_bytes()[pos - 1] == b'\n') {
        let line = rest.split('\n').next()?.trim_end();
        if line.ends_with(']') {
            return Some(pos + line.len());
        }
    }
    if let Some(math) = rest.strip_prefix("$$") {
        return math.find("$$").map(|n| pos + n + 4);
    }
    let reference = rest.starts_with("@\"") || rest.starts_with("@'");
    let start = pos + usize::from(reference);
    let open = input[start..].chars().next()?;
    let close = match open {
        '“' => '”',
        '‘' => '’',
        '「' => '」',
        '『' => '』',
        '"' | '\'' => open,
        _ => return None,
    };
    if open == '\'' && input[..start].ends_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let inner = start + open.len_utf8();
    let mut escaped = false;
    for (offset, c) in input[inner..].char_indices() {
        if matches!(c, '\n' | '\r') {
            break;
        }
        if !escaped && c == close {
            let end = inner + offset + c.len_utf8();
            if close == '\'' && input[end..].starts_with(|c: char| c.is_ascii_alphanumeric()) {
                continue;
            }
            let quoted = &input[inner..inner + offset];
            let path = quoted.starts_with('/')
                || quoted.starts_with("./")
                || quoted.starts_with("../")
                || quoted.starts_with("~/")
                || quoted.as_bytes().get(1..3) == Some(b":\\");
            if reference || path || literal_context(&input[..pos], &input[end..]) {
                return Some(end);
            }
            break;
        }
        escaped = c == '\\' && !escaped;
    }
    None
}

// 只看紧邻的上下文。普通引语仍可翻译，搜索、赋值、文案修改里的字面值要原样保留。
fn literal_context(before: &str, after: &str) -> bool {
    let start = before.char_indices().rev().nth(39).map_or(0, |(i, _)| i);
    let context = before[start..]
        .rsplit(['\n', '。', '；', ';', '，', ','])
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_lowercase();
    let next = after.trim_start();
    if context.contains("翻译")
        || context.contains("译成")
        || context.contains("translate")
        || ["翻译", "译成", "译为"].iter().any(|k| next.starts_with(k))
    {
        return false;
    }
    context.ends_with('=')
        || ["改成", "改为", "替换为", "替换成", "换成"]
            .iter()
            .any(|k| next.starts_with(k))
        || [
            "改成",
            "改为",
            "替换",
            "设置为",
            "设为",
            "搜索",
            "检索",
            "查找",
            "匹配",
            "文案",
            "标签",
            "按钮",
            "标题",
            "命名",
            "提示",
            "名称",
            "显示为",
            "写入",
            "保留",
            "原样",
            "search",
            "find",
            "replace",
            "rename",
            "label",
            "button",
            "literal",
            "set to",
            "change to",
            "match",
            "exact text",
        ]
        .iter()
        .any(|k| context.contains(k))
}

/// 将受保护片段替换为 `<<LL_PH_N>>`（冲突时自动加 nonce）占位符，保护：
/// 1. Fenced code blocks (```...``` 或 ~~~...~~~)
/// 2. Inline code (`...` 支持多反引号，不跨空行吞没正文)
/// 3. URL (`https://...` / `http://...`)
/// 4. 明确的 Unix/Windows 文件路径、`@mention`、`--cli-flag`
pub fn mask_protected_spans(input: &str) -> MaskedText {
    let mut result = empty_mask(input);
    mask_into(input, &mut result);
    result
}

fn empty_mask(input: &str) -> MaskedText {
    MaskedText {
        masked: String::with_capacity(input.len()),
        spans: Vec::new(),
        prefix: choose_collision_free_prefix(input),
    }
}

// Protect only explicit source quotes. User-written blockquotes still need translation.
// Line numbers avoid converting JS UTF-16 offsets to Rust byte positions.
pub fn mask_with_quotes(input: &str, quotes: &[(usize, usize)]) -> Result<MaskedText> {
    if quotes.is_empty() {
        return Ok(mask_protected_spans(input));
    }
    let mut result = empty_mask(input);
    let mut starts = vec![0];
    starts.extend(input.match_indices('\n').map(|(i, _)| i + 1));
    starts.push(input.len() + 1);
    let mut offset = 0;
    for &(start, count) in quotes {
        let Some(&end) = start.checked_add(count).and_then(|i| starts.get(i)) else {
            bail!("missing quote");
        };
        let begin = starts[start];
        if count == 0 || begin < offset {
            bail!("invalid quote range");
        }
        let quote = &input[begin..end - 1];
        if !quote.split('\n').all(|s| s == ">" || s.starts_with("> ")) {
            bail!("invalid quote line");
        }
        mask_into(&input[offset..begin], &mut result);
        result
            .masked
            .push_str(&format!("{}{}>>", result.prefix, result.spans.len()));
        result.spans.push(quote.to_owned());
        offset = end - 1;
    }
    mask_into(&input[offset..], &mut result);
    Ok(result)
}

/// Match complete, unchanged source blocks after the user inserts, removes or
/// moves lines. A manually typed blockquote never gains protection by position.
pub(super) fn retained_quotes(original: &str, ranges: &[(usize, usize)], edited: &str) -> Vec<(usize, usize)> {
    if ranges.is_empty() { return vec![]; }
    let lines: Vec<_> = original.lines().collect();
    let mut remaining = std::collections::HashMap::new();
    let mut end = 0;
    for &(start, count) in ranges {
        if start < end || count == 0 { continue; }
        let Some(block) = lines.get(start..start.saturating_add(count)) else { continue };
        end = start + count;
        *remaining.entry(block).or_insert(0usize) += 1;
    }
    let lines: Vec<_> = edited.lines().collect();
    let mut kept = vec![];
    let mut i = 0;
    while i < lines.len() {
        let start = i;
        while i < lines.len() && (lines[i] == ">" || lines[i].starts_with("> ")) { i += 1; }
        if i == start {
            i += 1;
        } else if let Some(count) = remaining.get_mut(&lines[start..i]).filter(|n| **n > 0) {
            *count -= 1;
            kept.push((start, i - start));
        }
    }
    kept
}

fn mask_into(input: &str, result: &mut MaskedText) {
    let MaskedText {
        masked: out,
        spans,
        prefix,
    } = result;
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if let Some(end) = structured_span(input, i) {
            out.push_str(&format!("{prefix}{}>>", spans.len()));
            spans.push(input[i..end].to_string());
            i = end;
            continue;
        }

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
                            end = if line_end < len {
                                line_end + 1
                            } else {
                                line_end
                            };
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
                } else if ch.is_whitespace()
                    || matches!(ch, '"' | '\'' | '<' | '>' | ']' | '`' | '，' | '。' | '；')
                {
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
                .map(|c| {
                    c.is_whitespace()
                        || is_cjk_char(c)
                        || matches!(
                            c,
                            '>' | '=' | '(' | '[' | '{' | '"' | '\'' | '：' | ':' | '，' | ','
                        )
                })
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
    if let Some(size) = sensitive_assignment(rest) {
        return Some(start + size);
    }
    // Avoid rescanning a long CJK paragraph for a relative path at every character.
    if !rest.as_bytes()[0].is_ascii() && input[..start].ends_with(is_cjk_char) {
        return None;
    }
    // Match the full path before an ASCII prefix (e.g. /tmp/客户名单.csv).
    static PATH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r#"^@?(?:[a-zA-Z]:[\\/]|\\\\|\.{1,2}/|~/|/|[\w.-]+/)[^\s<>"'`，。；：！？、,;）)\]}]+"#,
        )
        .unwrap()
    });
    if let Some(m) = PATH.find(rest) {
        let path = m.as_str().trim_end_matches(['.', ':', '?', '!']);
        let explicit =
            path.starts_with(['@', '/', '.', '~', '\\']) || path.as_bytes().get(1) == Some(&b':');
        if !path.is_ascii() && (explicit || path.rsplit('/').next()?.contains('.')) {
            return Some(start + path.len());
        }
    }
    if !rest.as_bytes()[0].is_ascii() {
        return None;
    }
    // Keep command tokens independent of trailing punctuation and flag assignments.
    static SPECIAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(?:",
            r"(?i:ultrathink)|",
            r"\$[a-zA-Z_][a-zA-Z0-9_:-]*|",
            r"-[a-zA-Z]|",
            r"[A-Z][A-Z0-9]*_[A-Z0-9_]+|",
            r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}|",
            r"[0-9a-fA-F]{7,64}",
            r")(?-u:\b)"
        ))
        .expect("valid translator token pattern")
    });
    if let Some(m) = SPECIAL.find(rest) {
        return Some(start + m.end());
    }
    // Extract contiguous ASCII non-whitespace token (stopping before CJK or closing punctuation)
    let mut end = start;
    for ch in rest.chars() {
        if !ch.is_ascii()
            || ch.is_ascii_whitespace()
            || matches!(
                ch,
                '"' | '\'' | '`' | '<' | '>' | ')' | ']' | '}' | ',' | ';'
            )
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
    if (tok.starts_with("./") || tok.starts_with("../") || tok.starts_with("~/")) && tok.len() >= 3
    {
        return Some(end);
    }
    if tok.starts_with('/') && tok[1..].contains('/') && tok.len() >= 4 {
        return Some(end);
    }
    if tok.contains('/') && !tok.starts_with('/') {
        let segs: Vec<&str> = tok.split('/').collect();
        if segs.len() >= 2 && segs.iter().all(|s| !s.is_empty()) {
            let last = segs.last().unwrap();
            if last.contains('.')
                && last
                    .split('.')
                    .last()
                    .map(|ext| {
                        ext.len() >= 1
                            && ext.len() <= 8
                            && ext.chars().all(|c| c.is_ascii_alphanumeric())
                    })
                    .unwrap_or(false)
            {
                return Some(end);
            }
        }
    }

    None
}

/// 保持参数方向和标签嵌套，拒绝调序、重号、缺号或意外占位符。
pub fn restore_protected_spans(translated: &str, masked: &MaskedText) -> Result<String> {
    let mut restored = String::with_capacity(translated.len());
    let mut expected = 0;
    let mut rest = translated;
    while let Some((before, token)) = rest.split_once(&masked.prefix) {
        let Some((number, after)) = token.split_once(">>") else {
            bail!("translation emitted malformed placeholder");
        };
        let Ok(idx) = number.parse::<usize>() else {
            bail!("translation emitted invalid placeholder");
        };
        if idx >= masked.spans.len() || idx != expected || number != idx.to_string() {
            bail!("translation emitted duplicate or unexpected placeholder");
        }
        expected += 1;
        restored.push_str(before);
        restored.push_str(&masked.spans[idx]);
        rest = after;
    }
    if expected != masked.spans.len() {
        bail!("translation dropped a protected placeholder");
    }
    restored.push_str(rest);
    Ok(restored)
}

/// 仅重试明确的占位符损坏，不重放网络错误或实际发往 Claude 的操作。
pub async fn translate_checked<F, Fut>(masked: &MaskedText, call: F) -> Result<String>
where
    F: Fn(bool) -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    let first = call(false).await?;
    let mut answer = first.trim();
    let retry;
    let restored = match restore_protected_spans(answer, masked) {
        Ok(text) => text,
        Err(_) if !masked.spans.is_empty() => {
            retry = call(true).await?;
            answer = retry.trim();
            restore_protected_spans(answer, masked)?
        }
        Err(e) => return Err(e),
    };
    validate_translation_sanity(masked, answer)?;
    Ok(restored)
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
    if dst_len == 0
        && strip_placeholders(src, &masked.prefix)
            .chars()
            .any(char::is_alphabetic)
    {
        bail!("translator dropped all prose");
    }
    if src_len >= 40 {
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
    fn source_quotes_are_opaque_and_keep_their_order() {
        let text = "> Retry three times.\n> `x`\n改成五次\n\n> Next.\n保留";
        let m = mask_with_quotes(text, &[(0, 2), (4, 1)]).unwrap();
        assert_eq!(m.masked, "<<LL_PH_0>>\n改成五次\n\n<<LL_PH_1>>\n保留");
        assert_eq!(restore_protected_spans(&m.masked, &m).unwrap(), text);
        assert!(mask_with_quotes(text, &[(0, 3)]).is_err());
        assert!(mask_with_quotes(text, &[(0, 2), (1, 1)]).is_err());
        assert!(mask_with_quotes(text, &[(usize::MAX, 1)]).is_err());
        let only = mask_with_quotes("> 中文 mixed", &[(0, 1)]).unwrap();
        assert!(!needs_translation(&only, "en", Some("zh-CN")));
        assert_eq!(
            mask_with_quotes("> 翻译我", &[]).unwrap().masked,
            "> 翻译我"
        );
    }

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
        assert!(
            contains_han(&m1.masked),
            "stray backtick must not mask Chinese across paragraphs"
        );

        let unclosed = "```rust\n请帮我把这段中文说明也翻译一下";
        let m2 = mask_protected_spans(unclosed);
        assert!(
            contains_han(&m2.masked),
            "unclosed fence with Han must not swallow prose"
        );

        let double_unclosed = "未闭合双反引号 `` 后面有中文和 `code`";
        let m3 = mask_protected_spans(double_unclosed);
        assert!(
            m3.masked.contains("后面有中文和"),
            "unclosed double backtick must not pair with single backtick"
        );
        assert!(m3.spans.iter().any(|s| s == "`code`"));

        let wiki = "参考 https://en.wikipedia.org/wiki/Rust_(programming_language) 说明";
        let m4 = mask_protected_spans(wiki);
        assert!(m4
            .spans
            .iter()
            .any(|s| s == "https://en.wikipedia.org/wiki/Rust_(programming_language)"));
    }

    #[test]
    fn protects_unicode_paths_and_secrets_before_translation() {
        for value in [
            "/tmp/客户名单.csv",
            r"C:\资料\客户名单.csv",
            "文档/报告.md",
            "@src/登录.ts",
            r#""/tmp/项目 A/报告.txt""#,
            "API_KEY=Example123",
            "OPENAI_API_KEY = 'Example 123'",
            "Authorization: Bearer Example123",
            "密码：Example123",
            "验证码：123456",
        ] {
            let src = format!("请检查 {value}，然后继续");
            let m = mask_protected_spans(&src);
            assert_eq!(m.masked, "请检查 <<LL_PH_0>>，然后继续", "{value}");
            assert_eq!(restore_protected_spans(&m.masked, &m).unwrap(), src);
        }
    }

    #[test]
    fn protects_system_tags_and_attributes_but_translates_the_body() {
        let wrapped = mask_protected_spans("<looklook-memory>密码：Example123</looklook-memory>");
        assert_eq!(
            wrapped.spans,
            [
                "<looklook-memory>",
                "密码：Example123",
                "</looklook-memory>"
            ]
        );
        let tags = [
            r#"<looklook-event type="wait" title="项目 > 计划" project="/私有">"#,
            "<looklook-context>",
            "<system-reminder>",
            "</system-reminder>",
            "</looklook-context>",
            "<task-notification id='一'/>",
            "</looklook-event>",
        ];
        let src = format!("{}检查结果{}", tags[..3].concat(), tags[3..].concat());
        let m = mask_protected_spans(&src);
        assert_eq!(m.spans, tags);
        assert_eq!(strip_placeholders(&m.masked, &m.prefix), "检查结果");
        let translated = m.masked.replace("检查结果", "Check results");
        assert_eq!(
            restore_protected_spans(&translated, &m).unwrap(),
            src.replace("检查结果", "Check results")
        );
    }

    #[test]
    fn rejects_reversed_replacement_arguments() {
        let m = mask_protected_spans("将“旧名称”改为“新名称”");
        assert!(restore_protected_spans("Change <<LL_PH_1>> to <<LL_PH_0>>", &m).is_err());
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

    #[test]
    fn exact_copy_search_and_assignments_are_opaque_but_translation_requests_are_not() {
        let src = "把登录按钮改成“立即体验”，error_msg = '密码不能为空'，搜索「确认提交」，翻译“登录失败”。";
        let masked = mask_protected_spans(src);
        assert_eq!(
            masked.spans,
            ["“立即体验”", "'密码不能为空'", "「确认提交」"]
        );
        assert!(masked.masked.contains("翻译“登录失败”"));
        assert_eq!(
            restore_protected_spans(&masked.masked, &masked).unwrap(),
            src
        );
        let src = "Don't translate the label \"立即体验\". It's fine.";
        assert!(mask_protected_spans(src).spans.is_empty());
        assert_eq!(
            mask_protected_spans("将“旧名称”改为“新名称”").spans,
            ["“旧名称”", "“新名称”"]
        );
        assert!(mask_protected_spans("请把按钮文案“立即体验”翻译成日文")
            .spans
            .is_empty());
    }

    #[test]
    fn preserves_structured_tokens_and_non_ascii_attachment_paths() {
        let tokens = [
            "@\"src/my 文件.rs\"",
            "$looklook-init",
            "ANTHROPIC_BASE_URL",
            "-p",
            "deadbeef01a2",
            "02b19fa0-c09d-47bd-b05e-35bfb5a02ffe",
            "ULTRATHINK",
            "$$x = 3\ny = 4$$",
            "[Attached file: /tmp/需求文档 [最终版].pdf]",
        ];
        let src = format!("请检查\n{}\r\n", tokens.join("\n"));
        let masked = mask_protected_spans(&src);
        assert_eq!(masked.spans, tokens);
        assert_eq!(
            restore_protected_spans(&masked.masked, &masked).unwrap(),
            src
        );
        assert_eq!(
            mask_protected_spans("查看ANTHROPIC_BASE_URL的值").spans,
            ["ANTHROPIC_BASE_URL"]
        );
        assert_eq!(
            mask_protected_spans("未结束 $$ 这里不能隐藏").spans.len(),
            0
        );
    }

    #[test]
    fn only_unmasked_prose_determines_target_shortcut() {
        let needs =
            |text, target| needs_translation(&mask_protected_spans(text), target, Some("zh-CN"));
        assert!(needs("Please fix this bug", "ja"));
        assert!(needs("continue", "ko"));
        assert!(needs("Fix the login page", "de"));
        assert!(needs("ログインできません", "en"));
        assert!(needs("Hello", "zh-CN"));
        assert!(needs("切换简繁", "zh-TW"));
        assert!(!needs("Please find \"立即体验\" in @src/main.rs", "en"));
        assert!(!needs("运行完成", "zh-CN"));
        assert!(!needs("ログインできません", "ja"));
        assert!(!needs("확인", "ko"));
        assert!(!needs("`中文`，$$x=1$$", "ja"));
        assert!(needs("`code`中文`code`", "en"));
    }

    #[tokio::test]
    async fn translated_comment_restores_only_marked_source_lines() {
        let input = "> Retry three times.\n改成五次\n\n> 未匹配\n继续";
        let masked = mask_with_quotes(input, &[(0, 1)]).unwrap();
        assert_eq!(masked.masked, "<<LL_PH_0>>\n改成五次\n\n> 未匹配\n继续");
        let sent = translate_checked(&masked, |retry| async move {
            assert!(!retry);
            Ok("<<LL_PH_0>>\nChange to five.\n\n> Unmatched\nContinue".to_owned())
        })
        .await
        .unwrap();
        assert_eq!(
            sent,
            "> Retry three times.\nChange to five.\n\n> Unmatched\nContinue"
        );
    }

    #[tokio::test]
    async fn retries_only_placeholder_errors_once() {
        let masked = mask_protected_spans("检查 `src/main.rs`");
        let res = translate_checked(&masked, |retry| async move {
            Ok(if retry { "Check <<LL_PH_0>>" } else { "Check" }.to_owned())
        })
        .await;
        assert_eq!(res.unwrap(), "Check `src/main.rs`");
        let count = std::cell::Cell::new(0);
        assert!(translate_checked(&masked, |_| {
            count.set(count.get() + 1);
            async { Ok("Check <<LL_PH_04>>".into()) }
        })
        .await
        .is_err());
        assert_eq!(count.get(), 2);
        assert!(translate_checked(&masked, |retry| async move {
            assert!(!retry);
            bail!("network error")
        })
        .await
        .is_err());
        assert!(translate_checked(&masked, |retry| async move {
            assert!(!retry);
            Ok("<<LL_PH_0>>".into())
        })
        .await
        .is_err());
    }
}
