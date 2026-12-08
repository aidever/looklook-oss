// 识别终端输出中的 Unicode 半块字符二维码（▀ ▄ █ 空格）和 ANSI 背景色块二维码，
// 还原为标准 0/1 矩阵以便用 Crisp SVG 白底黑码重新渲染，彻底避免 CSS 行高/折行/暗色反色导致扫不出来。

const HALF_BLOCK_RE = /^[▀▄█\s]+$/;
const HAS_BLOCK_RE = /[▀▄█]/;
const ANSI_BG_RE = /\x1b\[[0-9;]*m/;
const LOGIN_HINT_RE = /(?:scan|qr[\s_-]*code|qrcode|login|oauth|authorize|verify|opencli|douyin|feishu|wechat|抖音|扫码|二维码|登录)/i;
const URL_RE = /https?:\/\/[^\s"'<>)\]]+/g;

/** 剥离 ANSI 转义序列 */
function stripAnsi(s) {
  return s.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '');
}

/** 评估 7×7 区域与标准 QR 码定位角（外黑框 + 中白环 + 内 3×3 黑心）的匹配度 */
function finderScore(matrix, r0, c0, darkVal) {
  let score = 0;
  for (let dr = 0; dr < 7; dr++) {
    for (let dc = 0; dc < 7; dc++) {
      const wantDark = dr === 0 || dr === 6 || dc === 0 || dc === 6 || (dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4);
      const cell = matrix[r0 + dr]?.[c0 + dc];
      if (cell === (wantDark ? darkVal : !darkVal)) score++;
    }
  }
  return score;
}

/** 根据静区或三个 7×7 定位角判断是否为反色（白码黑底），保证还原为“白底(false)黑码(true)” */
function normalizePolarity(matrix) {
  const rows = matrix.length;
  const cols = matrix[0]?.length ?? 0;
  if (rows < 15 || cols < 15) return matrix;
  let borderDark = 0;
  let borderTotal = 0;
  for (let c = 0; c < cols; c++) {
    borderTotal += 2;
    if (matrix[0][c]) borderDark++;
    if (matrix[rows - 1][c]) borderDark++;
  }
  for (let r = 1; r < rows - 1; r++) {
    borderTotal += 2;
    if (matrix[r][0]) borderDark++;
    if (matrix[r][cols - 1]) borderDark++;
  }
  const ratio = borderDark / Math.max(1, borderTotal);
  // 若有清晰静区（外圈 >= 85% 同色），直接按静区色判断；否则（无静区 QR 码）用三个 7×7 定位角比对极性，避免误翻
  let inverted = false;
  if (ratio > 0.85) {
    inverted = true;
  } else if (ratio >= 0.15) {
    const normal =
      finderScore(matrix, 0, 0, true) +
      finderScore(matrix, 0, cols - 7, true) +
      finderScore(matrix, rows - 7, 0, true);
    const rev =
      finderScore(matrix, 0, 0, false) +
      finderScore(matrix, 0, cols - 7, false) +
      finderScore(matrix, rows - 7, 0, false);
    inverted = rev > normal;
  }
  const norm = inverted ? matrix.map((row) => row.map((v) => !v)) : matrix;
  // 裁掉多余的全白外边，后续由 SVG 统一加 4-module 静区
  let top = 0;
  let bottom = rows - 1;
  let left = 0;
  let right = cols - 1;
  while (top <= bottom && norm[top].every((v) => !v)) top++;
  while (bottom >= top && norm[bottom].every((v) => !v)) bottom--;
  while (left <= right && norm.every((row) => !row[left])) left++;
  while (right >= left && norm.every((row) => !row[right])) right--;
  if (bottom - top < 14 || right - left < 14) return null;
  return norm.slice(top, bottom + 1).map((row) => row.slice(left, right + 1));
}

function parseHalfBlockLines(lines) {
  const cleaned = lines.map((l) => stripAnsi(l).replace(/\r$/, ''));
  let start = -1;
  let end = -1;
  for (let i = 0; i < cleaned.length; i++) {
    const line = cleaned[i];
    const ok = line.length >= 17 && HALF_BLOCK_RE.test(line) && HAS_BLOCK_RE.test(line);
    if (ok) {
      if (start < 0) start = i;
      end = i;
    } else if (start >= 0 && end - start + 1 >= 9) {
      break;
    } else if (start >= 0) {
      start = -1;
      end = -1;
    }
  }
  if (start < 0 || end - start + 1 < 9) return null;
  const block = cleaned.slice(start, end + 1);
  const minIndent = Math.min(...block.map((l) => l.match(/^\s*/)[0].length));
  const trimmed = block.map((l) => l.slice(minIndent).replace(/\s+$/, ''));
  const width = Math.max(...trimmed.map((l) => l.length));
  if (width < 17 || width > 180) return null;

  const matrix = [];
  for (const line of trimmed) {
    const topRow = [];
    const botRow = [];
    for (let c = 0; c < width; c++) {
      const ch = line[c] ?? ' ';
      if (ch === '█') {
        topRow.push(true);
        botRow.push(true);
      } else if (ch === '▀') {
        topRow.push(true);
        botRow.push(false);
      } else if (ch === '▄') {
        topRow.push(false);
        botRow.push(true);
      } else {
        topRow.push(false);
        botRow.push(false);
      }
    }
    matrix.push(topRow, botRow);
  }
  const norm = normalizePolarity(matrix);
  if (!norm) return null;
  return {
    matrix: norm,
    rows: norm.length,
    cols: norm[0].length,
    before: lines.slice(0, start).join('\n').replace(/\s+$/, ''),
    after: lines.slice(end + 1).join('\n').replace(/^\s+/, ''),
  };
}

function parseAnsiBgLine(line) {
  if (!ANSI_BG_RE.test(line)) return null;
  const cells = [];
  let dark = false;
  let inv = false;
  let i = 0;
  while (i < line.length) {
    if (line[i] === '\x1b' && line[i + 1] === '[') {
      const m = line.slice(i).match(/^\x1b\[([0-9;]*)m/);
      if (m) {
        const codes = (m[1] || '0').split(';').map(Number);
        for (const c of codes) {
          if (c === 0) {
            dark = false;
            inv = false;
          } else if (c === 7) {
            inv = true;
          } else if (c === 27) {
            inv = false;
          } else if (c === 40 || c === 100) {
            dark = true;
          } else if (c === 47 || c === 107) {
            dark = false;
          } else if (c === 49) {
            dark = false;
          }
        }
        i += m[0].length;
        continue;
      }
    }
    if (line[i] === ' ') {
      cells.push(inv ? !dark : dark);
    } else if (line[i] !== '\r') {
      return null;
    }
    i++;
  }
  if (cells.length < 34) return null;
  // 终端 ANSI 二维码通常用两个空格表示 1 个 module
  const row = [];
  for (let k = 0; k + 1 < cells.length; k += 2) row.push(cells[k]);
  return row.some(Boolean) && row.some((v) => !v) ? row : null;
}

function parseAnsiBgLines(lines) {
  let start = -1;
  let end = -1;
  const rows = [];
  for (let i = 0; i < lines.length; i++) {
    const parsed = parseAnsiBgLine(lines[i]);
    if (parsed) {
      if (start < 0) start = i;
      end = i;
      rows.push(parsed);
    } else if (start >= 0 && rows.length >= 17) {
      break;
    } else if (start >= 0) {
      start = -1;
      end = -1;
      rows.length = 0;
    }
  }
  if (start < 0 || rows.length < 17) return null;
  const width = Math.max(...rows.map((r) => r.length));
  const padded = rows.map((r) => (r.length < width ? [...r, ...Array(width - r.length).fill(false)] : r));
  const norm = normalizePolarity(padded);
  if (!norm) return null;
  return {
    matrix: norm,
    rows: norm.length,
    cols: norm[0].length,
    before: lines.slice(0, start).join('\n').replace(/\s+$/, ''),
    after: lines.slice(end + 1).join('\n').replace(/^\s+/, ''),
  };
}

/** 从终端输出文本中解析二维码矩阵 */
export function parseTerminalQr(text) {
  if (!text || typeof text !== 'string' || text.length < 120) return null;
  const lines = text.split('\n');
  if (lines.length < 9) return null;
  return parseHalfBlockLines(lines) || parseAnsiBgLines(lines);
}

/** 识别扫码/登录提示文本中的登录链接 */
export function extractLoginUrl(text) {
  if (!text || typeof text !== 'string' || !LOGIN_HINT_RE.test(text)) return null;
  const clean = stripAnsi(text);
  const urls = clean.match(URL_RE);
  if (!urls?.length) return null;
  return urls[0].replace(/[.,;:!?]+$/, '');
}

/** 是否包含终端二维码或扫码登录链接（供 ToolCallCard 自动展开使用） */
export function hasQrOrLogin(text) {
  if (!text || typeof text !== 'string') return false;
  return Boolean(parseTerminalQr(text) || extractLoginUrl(text));
}
