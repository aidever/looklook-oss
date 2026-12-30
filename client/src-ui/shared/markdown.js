import remend from 'remend';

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
const LINK_REF_OR_FOOTNOTE_RE = /^ {0,3}\[\^?[^\]\r\n]+\]:\s/;
const INDENTED_CODE_RE = /^(?: {4}|\t)/;
const DISPLAY_MATH_RE = /^ {0,3}\$\$/;
const HTML_OPEN_RE = /^ {0,3}<(details|div|pre|table|blockquote|section|article)\b[^>]*>/i;
const HTML_CLOSE_RE = /^ {0,3}<\/(details|div|pre|table|blockquote|section|article)\s*>/i;

function endsWithUnescapedDollars(trimmed) {
  const s = trimmed.trimEnd();
  if (!s.endsWith('$$')) return false;
  let bs = 0;
  for (let i = s.length - 3; i >= 0 && s[i] === '\\'; i--) bs++;
  return bs % 2 === 0;
}

/**
 * 流式输出时，把 Markdown 在最后一个“安全的顶层空行边界”拆成 `{ settled, tail }`：
 * - `settled` 已经定型，可被 React.memo 长期复用，不再随每个新 token 重新 marked/DOMPurify 解析、重载图片或重画 Mermaid；
 * - `tail` 仅包含当前仍在追加的末尾块，每帧只重解析这一小段；
 * - 遇到未闭合围栏代码块、数学块、HTML 容器块、引用链接定义（可能跨段引用）或正文过短时不拆分，回退为整段解析。
 */
export function splitSettledMarkdownPrefix(text, minSettled = 64) {
  if (typeof text !== 'string' || text.length < minSettled + 32) return { settled: '', tail: text || '' };
  let fenceChar = '';
  let fenceLen = 0;
  let inMath = false;
  let htmlDepth = 0;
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
      if (DISPLAY_MATH_RE.test(trimmed) || endsWithUnescapedDollars(trimmed)) inMath = false;
    } else {
      if (LINK_REF_OR_FOOTNOTE_RE.test(trimmed)) {
        return { settled: '', tail: text };
      }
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
      } else {
        const htmlOpen = HTML_OPEN_RE.exec(trimmed);
        if (htmlOpen && !new RegExp(`</${htmlOpen[1]}\\s*>`, 'i').test(trimmed)) htmlDepth++;
        else if (HTML_CLOSE_RE.test(trimmed) && htmlDepth > 0) htmlDepth--;
        if (htmlDepth === 0 && trimmed.trim() === '' && lineEnd < len && lineEnd >= minSettled) {
          // Peek next non-blank line: don't split right before an indented code block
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
    }
    offset = lineEnd;
  }
  if (lastSafeSplit < minSettled || lastSafeSplit >= len) return { settled: '', tail: text };
  return { settled: text.slice(0, lastSafeSplit), tail: text.slice(lastSafeSplit) };
}

const TABLE_PIPE_ROW_RE = /^ {0,3}\|/;
const TABLE_DELIM_CELL_RE = /^\s*:?-+:?\s*$/;

function splitTableRowCells(line) {
  let trimmed = line.trim();
  if (trimmed.startsWith('|')) trimmed = trimmed.slice(1);
  // 仅剥离末尾未转义的 `|`
  if (trimmed.endsWith('|')) {
    let bs = 0;
    for (let i = trimmed.length - 2; i >= 0 && trimmed[i] === '\\'; i--) bs++;
    if (bs % 2 === 0) trimmed = trimmed.slice(0, -1);
  }
  if (!trimmed) return [];
  const cells = [];
  let cur = '';
  let bs = 0;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (ch === '|' && bs % 2 === 0) {
      cells.push(cur);
      cur = '';
    } else {
      cur += ch;
    }
    bs = ch === '\\' ? bs + 1 : 0;
  }
  cells.push(cur);
  return cells;
}

function hasTableHeaderShape(line) {
  const trimmed = line.trim();
  if (!trimmed.startsWith('|')) return false;
  let pipes = 0;
  let bs = 0;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (ch === '|' && bs % 2 === 0) pipes++;
    bs = ch === '\\' ? bs + 1 : 0;
  }
  // 至少包含两个未转义竖线（如 `| col1 | col2` 或 `| col1 |`），避免误吞 TS 联合类型 `| 'a'` 或 shell `| grep`
  return pipes >= 2;
}

function isTableDelimiterRow(line) {
  const trimmed = line.trim();
  if (!trimmed.includes('|') || !trimmed.includes('-')) return false;
  const cells = splitTableRowCells(trimmed);
  return cells.length >= 1 && cells.every((c) => TABLE_DELIM_CELL_RE.test(c));
}

function countTableCells(line) {
  return splitTableRowCells(line).length;
}

/**
 * 流式输出中如果末尾刚刚收到 GFM 表格表头行（以 `|` 开头）但分隔行尚未收全，
 * marked 会暂时把它当普通段落闪出一排原始竖线。这里在非代码块/数学块场景下暂缓渲染这段未成型的表头。
 */
function stripIncompleteTrailingTable(text) {
  const lines = text.split('\n');
  let fenceChar = '';
  let fenceLen = 0;
  let inMath = false;
  let lastTableStart = -1;
  let hasCompleteDelim = false;
  let headerCells = 0;

  for (let i = 0; i < lines.length; i++) {
    const trimmed = lines[i].replace(/\r$/, '');
    if (fenceChar) {
      const closeMatch = FENCE_RE.exec(trimmed);
      if (closeMatch && closeMatch[1][0] === fenceChar && closeMatch[1].length >= fenceLen && trimmed.slice(closeMatch[0].length).trim() === '') {
        fenceChar = '';
        fenceLen = 0;
      }
      lastTableStart = -1;
      continue;
    }
    if (inMath) {
      if (DISPLAY_MATH_RE.test(trimmed) || endsWithUnescapedDollars(trimmed)) inMath = false;
      lastTableStart = -1;
      continue;
    }
    const openMatch = FENCE_RE.exec(trimmed);
    if (openMatch) {
      const ch = openMatch[1][0];
      const rest = trimmed.slice(openMatch[0].length);
      if (ch !== '`' || !rest.includes('`')) {
        fenceChar = ch;
        fenceLen = openMatch[1].length;
        lastTableStart = -1;
        continue;
      }
    }
    if (DISPLAY_MATH_RE.test(trimmed)) {
      const rest = trimmed.replace(DISPLAY_MATH_RE, '');
      if (!rest.includes('$$')) inMath = true;
      lastTableStart = -1;
      continue;
    }
    if (TABLE_PIPE_ROW_RE.test(trimmed)) {
      if (lastTableStart === -1) {
        if (hasTableHeaderShape(trimmed)) {
          lastTableStart = i;
          hasCompleteDelim = false;
          headerCells = countTableCells(trimmed);
        }
      } else if (i === lastTableStart + 1 && isTableDelimiterRow(trimmed) && countTableCells(trimmed) === headerCells) {
        hasCompleteDelim = true;
      }
    } else {
      // 空行或其他非表格行都会终止 GFM 表头，避免把已结束的单行管道文本误删
      lastTableStart = -1;
      hasCompleteDelim = false;
    }
  }

  if (fenceChar || inMath || lastTableStart === -1 || hasCompleteDelim) return text;
  // 仅当末尾确实是“最多两行且未形成合法分隔行”的半截表头时暂缓
  if (lines.length - lastTableStart > 2) return text;
  return lines.slice(0, lastTableStart).join('\n').replace(/\n+$/, '');
}

const STREAM_REMEND_OPTIONS = {
  cjkAutolinkBoundary: true,
  katex: false,
  inlineKatex: false,
  linkMode: 'text-only',
  pendingInlineMarkers: true,
  singleTilde: true,
};

/**
 * 预处理流式输出中的未闭合 Markdown 尾段：
 * 1. 暂缓尚未收到分隔行的半截 GFM 表格表头；
 * 2. 通过 remend 自动补全未闭合的粗体、斜体、行内代码、删除线、链接与单波浪号，避免逐 token 闪烁。
 */
export function prepareStreamingMarkdown(text) {
  if (typeof text !== 'string' || !text) return '';
  const buffered = stripIncompleteTrailingTable(text);
  if (!buffered) return '';
  return remend(buffered, STREAM_REMEND_OPTIONS);
}
