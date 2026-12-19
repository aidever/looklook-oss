/**
 * 中文/全角标点不该被并进裸网址（如 `（https://a.com/1）`、`见 https://a.com/1，后文`）：
 * marked 自带的 GFM autolink 只退回 ASCII 标点，遇到全角 `）` 会连同后面的中文一起吃进链接，
 * 点开后浏览器再把 `）` 编码成 `%EF%BC%89`。
 */
export const CJK_URL_STOP_CHARS = '，。、；：！？（）【】「」『』《》〈〉〔〕〖〗［］｛｝＜＞“”‘’〝〞＂＇…';
export const CJK_URL_STOP = new RegExp(`[${CJK_URL_STOP_CHARS}]`);

/** 生成带中文/全角标点截断的 Marked 实例（保持 marked 按需动态导入） */
export function createMarked(Marked) {
  return new Marked({
    gfm: true,
    breaks: false,
    tokenizer: {
      url(src) {
        const cap = this.rules.inline.url.exec(src);
        if (!cap) return;
        let text;
        let href;
        if (cap[2] === '@') {
          text = cap[0];
          href = `mailto:${text}`;
        } else {
          let raw = cap[0];
          const cut = raw.search(CJK_URL_STOP);
          if (cut >= 0) raw = raw.slice(0, cut);
          let prev;
          do {
            prev = raw;
            raw = this.rules.inline._backpedal.exec(raw)?.[0] ?? '';
          } while (prev !== raw);
          if (!raw) return;
          text = raw;
          href = cap[1] === 'www.' ? `http://${raw}` : raw;
        }
        return { type: 'link', raw: text, text, href, tokens: [{ type: 'text', raw: text, text }] };
      },
    },
  });
}

const FENCE_RE = /^ {0,3}(`{3,}|~{3,})/;
const LINK_REF_OR_FOOTNOTE_RE = /^ {0,3}\[\^?[^\]]+\]:\s/;
const INDENTED_CODE_RE = /^(?: {4}|\t)/;
const DISPLAY_MATH_RE = /^ {0,3}\$\$/;

/**
 * 流式输出时，把 Markdown 在最后一个“安全的顶层空行边界”拆成 `{ settled, tail }`：
 * - `settled` 已经定型，可被 React.memo 长期复用，不再随每个新 token 重新 marked/DOMPurify 解析、重载图片或重画 Mermaid；
 * - `tail` 仅包含当前仍在追加的末尾块，每帧只重解析这一小段；
 * - 遇到未闭合围栏代码块、数学块、引用链接定义（可能跨段引用）或正文过短时不拆分，回退为整段解析。
 */
export function splitSettledMarkdownPrefix(text, minSettled = 64) {
  if (typeof text !== 'string' || text.length < minSettled + 32) return { settled: '', tail: text || '' };
  if (LINK_REF_OR_FOOTNOTE_RE.test(text) || /\n {0,3}\[\^?[^\]]+\]:\s/.test(text)) {
    return { settled: '', tail: text };
  }
  let fenceChar = '';
  let fenceLen = 0;
  let inMath = false;
  let offset = 0;
  let lastSafeSplit = -1;
  const len = text.length;
  while (offset < len) {
    const nl = text.indexOf('\n', offset);
    const lineEnd = nl === -1 ? len : nl + 1;
    const line = nl === -1 ? text.slice(offset) : text.slice(offset, nl);
    const trimmed = line.replace(/\r$/, '');

    if (fenceChar) {
      const closeMatch = FENCE_RE.exec(trimmed);
      if (closeMatch && closeMatch[1][0] === fenceChar && closeMatch[1].length >= fenceLen && trimmed.slice(closeMatch[0].length).trim() === '') {
        fenceChar = '';
        fenceLen = 0;
      }
    } else if (inMath) {
      if (DISPLAY_MATH_RE.test(trimmed)) inMath = false;
    } else {
      const openMatch = FENCE_RE.exec(trimmed);
      if (openMatch) {
        const ch = openMatch[1][0];
        const rest = trimmed.slice(openMatch[0].length);
        // CommonMark: backtick info strings cannot contain backticks
        if (ch !== '`' || !rest.includes('`')) {
          fenceChar = ch;
          fenceLen = openMatch[1].length;
        }
      } else if (DISPLAY_MATH_RE.test(trimmed)) {
        // Single-line `$$ ... $$` does not open a multi-line block
        const rest = trimmed.replace(DISPLAY_MATH_RE, '');
        if (!rest.includes('$$')) inMath = true;
      } else if (trimmed.trim() === '' && lineEnd < len && lineEnd >= minSettled) {
        // Peek next non-blank line: don't split right before an indented code block or HTML tag block
        let peek = lineEnd;
        while (peek < len && (text[peek] === '\n' || text[peek] === '\r')) peek++;
        if (peek < len) {
          const nextNl = text.indexOf('\n', peek);
          const nextLine = nextNl === -1 ? text.slice(peek) : text.slice(peek, nextNl);
          if (!INDENTED_CODE_RE.test(nextLine)) {
            lastSafeSplit = lineEnd;
          }
        }
      }
    }
    offset = lineEnd;
  }
  if (lastSafeSplit < minSettled || lastSafeSplit >= len) return { settled: '', tail: text };
  return { settled: text.slice(0, lastSafeSplit), tail: text.slice(lastSafeSplit) };
}
