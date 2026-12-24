// Codex 桌面端 "swarm it" 彩蛋的触发检测与光标编队几何计算（纯逻辑，无 DOM 依赖，便于单测）。

const SWARM_END_RE = /(?:^|[^\p{L}\p{N}_])(swarm[ \t]+it)$/iu;

/**
 * 检测输入文本在当前光标处是否“刚刚补全”了一个新的 `swarm it`。
 * - 仅在文本变长（输入/粘贴）时触发，避免退格删掉后面的字时误触发。
 * - 要求光标紧跟在 `swarm it` 末尾，且前一个词边界合法（排除 `unswarm it`、`swarm item`）。
 * - 若上一次文本在同一位置已匹配过，则不重复触发。
 *
 * @param {string} prevText
 * @param {string} nextText
 * @param {number} [caret]
 * @returns {{ start: number, end: number, text: string } | null}
 */
export function detectSwarmItTrigger(prevText, nextText, caret = nextText.length) {
  if (typeof prevText !== 'string' || typeof nextText !== 'string') return null;
  if (nextText.length <= prevText.length) return null;

  const end = Math.max(0, Math.min(Number.isFinite(caret) ? caret : nextText.length, nextText.length));
  const prefix = nextText.slice(0, end);
  const match = SWARM_END_RE.exec(prefix);
  if (!match) return null;

  const phrase = match[1];
  const start = end - phrase.length;

  // 若光标后紧跟字母/数字/下划线（例如在单词中间插入），说明并不是完整词
  const nextChar = nextText[end];
  if (nextChar && /[\p{L}\p{N}_]/u.test(nextChar)) return null;

  // 避免在末尾其他位置编辑或重复通知同一段匹配
  const prevPrefix = prevText.slice(0, Math.min(end, prevText.length));
  if (prevPrefix.length === end && prevPrefix.slice(start, end).toLowerCase() === phrase.toLowerCase()) {
    return null;
  }

  return { start, end, text: phrase };
}

/**
 * 根据 "swarm it" 文本矩形与光标位置，生成 7 个指针的出生点、散开点、点击落点与旋转角度。
 * 复刻 Codex 桌面端效果：上方 3 个指针朝下俯冲，下方 4 个指针朝上围攻。
 *
 * @param {{ left: number, top: number, width: number, height: number }} wordRect
 * @param {{ x: number, y: number }} caretPos
 */
export function buildSwarmCursors(wordRect, caretPos) {
  const w = Math.max(wordRect.width, 48);
  const h = Math.max(wordRect.height, 18);
  const spawnX = caretPos.x;
  const spawnY = caretPos.y + h * 0.55;

  const specs = [
    // 上排 3 个：箭头朝下指向文字上沿
    { u: 0.18, row: 'top', arcDx: -12, arcDy: -22, targetDy: -1, rotArc: 158, rotHit: 148, delay: 0 },
    { u: 0.50, row: 'top', arcDx: 0, arcDy: -25, targetDy: -1, rotArc: 145, rotHit: 142, delay: 18 },
    { u: 0.84, row: 'top', arcDx: 14, arcDy: -21, targetDy: -1, rotArc: 132, rotHit: 138, delay: 8 },
    // 下排 4 个：经典朝左上箭头，从下方围攻文字下沿
    { u: 0.08, row: 'bottom', arcDx: -14, arcDy: 19, targetDy: 1, rotArc: -12, rotHit: -6, delay: 12 },
    { u: 0.35, row: 'bottom', arcDx: -4, arcDy: 22, targetDy: 1, rotArc: -6, rotHit: -2, delay: 24 },
    { u: 0.63, row: 'bottom', arcDx: 6, arcDy: 21, targetDy: 1, rotArc: 4, rotHit: 2, delay: 6 },
    { u: 0.92, row: 'bottom', arcDx: 16, arcDy: 18, targetDy: 1, rotArc: 12, rotHit: 6, delay: 28 },
  ];

  return specs.map((s, index) => {
    const baseX = wordRect.left + w * s.u;
    const baseY = s.row === 'top' ? wordRect.top : wordRect.top + h;
    return {
      id: index,
      row: s.row,
      sx: spawnX,
      sy: spawnY,
      ax: baseX + s.arcDx,
      ay: baseY + s.arcDy,
      tx: baseX,
      ty: baseY + s.targetDy,
      rotArc: s.rotArc,
      rotHit: s.rotHit,
      delay: s.delay,
    };
  });
}

const MIRROR_PROPS = [
  'boxSizing',
  'width',
  'fontFamily',
  'fontSize',
  'fontWeight',
  'fontStyle',
  'fontVariant',
  'letterSpacing',
  'wordSpacing',
  'lineHeight',
  'textTransform',
  'textIndent',
  'tabSize',
  'paddingTop',
  'paddingRight',
  'paddingBottom',
  'paddingLeft',
  'borderTopWidth',
  'borderRightWidth',
  'borderBottomWidth',
  'borderLeftWidth',
];

/**
 * 通过镜像 div 精确测量 textarea 内 [start, end) 文本段在视口中的矩形与光标坐标。
 *
 * @param {HTMLTextAreaElement | null} textarea
 * @param {number} start
 * @param {number} end
 * @returns {{ wordRect: { left: number, top: number, width: number, height: number }, caretPos: { x: number, y: number } } | null}
 */
export function measureTextareaSpan(textarea, start, end) {
  if (!textarea || typeof window === 'undefined' || typeof document === 'undefined') return null;
  const rect = textarea.getBoundingClientRect();
  if (!rect || (rect.width === 0 && rect.height === 0)) return null;

  const cs = window.getComputedStyle(textarea);
  const mirror = document.createElement('div');
  mirror.setAttribute('aria-hidden', 'true');
  mirror.style.position = 'fixed';
  mirror.style.top = '-9999px';
  mirror.style.left = '-9999px';
  mirror.style.visibility = 'hidden';
  mirror.style.pointerEvents = 'none';
  mirror.style.whiteSpace = 'pre-wrap';
  mirror.style.wordWrap = 'break-word';
  mirror.style.overflowWrap = 'break-word';
  mirror.style.borderStyle = 'solid';

  for (const prop of MIRROR_PROPS) {
    mirror.style[prop] = cs[prop];
  }
  mirror.style.width = `${textarea.clientWidth + parseFloat(cs.borderLeftWidth || '0') + parseFloat(cs.borderRightWidth || '0')}px`;

  const value = textarea.value || '';
  const before = document.createTextNode(value.slice(0, start));
  const word = document.createElement('span');
  word.textContent = value.slice(start, end) || 'swarm it';
  const caret = document.createElement('span');
  caret.textContent = '\u200b';

  mirror.appendChild(before);
  mirror.appendChild(word);
  mirror.appendChild(caret);
  document.body.appendChild(mirror);

  try {
    const scrollLeft = textarea.scrollLeft || 0;
    const scrollTop = textarea.scrollTop || 0;
    const wordLeft = rect.left + word.offsetLeft - scrollLeft;
    const wordTop = rect.top + word.offsetTop - scrollTop;
    const wordWidth = word.offsetWidth || 64;
    const wordHeight = word.offsetHeight || parseFloat(cs.lineHeight) || 22;

    const caretX = rect.left + caret.offsetLeft - scrollLeft;
    const caretY = rect.top + caret.offsetTop - scrollTop;

    return {
      wordRect: { left: wordLeft, top: wordTop, width: wordWidth, height: wordHeight },
      caretPos: { x: caretX, y: caretY },
    };
  } finally {
    mirror.remove();
  }
}
