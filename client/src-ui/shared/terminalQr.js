// 识别终端输出中的 Unicode 半块字符二维码（▀ ▄ █ 空格）和 ANSI 背景色块二维码，
// 还原为标准 0/1 矩阵以便用 Crisp SVG 白底黑码重新渲染，彻底避免 CSS 行高/折行/暗色反色导致扫不出来。

const HALF_BLOCK_RE = /^[▀▄█\s]+$/;
const HAS_BLOCK_RE = /[▀▄█]/;
const ANSI_BG_RE = /\x1b\[[0-9;]*m/;
const URL_RE = /https?:\/\/[^\s"'<>)\]`]+/g;

// 行号/文件匹配（rg/grep/nl 输出）或统一 diff 块
const GREP_LINE_RE = /^\s*(?:\d+[:\-](?:\s|$)|[^\s:]{1,240}:\d+[:\-])/;
const DIFF_DUMP_RE = /^(?:diff --git |@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@)/m;
// 源码/注释/HTML/JSON 行：不可能是交互式 CLI 登录提示
const CODE_LINE_RE =
  /^\s*(?:\/\/|\/\*|\*\/|\*\s|import\s|export\s|const\s|let\s|var\s|function\s|class\s|return\s|if\s*\(|def\s|from\s|use\s|<[a-zA-Z!/]|"[a-zA-Z0-9_.-]+"\s*:)/;
// URL 紧邻源码赋值、属性、JSON 值或 Markdown 链接语法
const CODE_URL_PREFIX_RE = /(?:\]\(|=\s*['"]|['"]\s*:\s*['"])$/;
const EXCLUDED_URL_EXT_RE =
  /\.(?:apk|ipa|dmg|exe|msi|deb|rpm|zip|tar|gz|tgz|7z|rar|png|jpe?g|gif|webp|svg|ico|pdf|mp4|mp3|wav|woff2?|ttf|eot|css|js|mjs|cjs|ts|tsx|jsx|json|xml|yaml|yml|md|txt|map)$/i;
const LOCAL_HOST_RE = /^(?:localhost|127\.\d+\.\d+\.\d+|0\.0\.0\.0|\[::1\])$/i;
const AUTH_HOST_RE = /^(?:accounts|auth|login|oauth|sso|id|passport)\./i;
const AUTH_URL_RE =
  /(?:\/(?:oauth2?|auth(?:orize|en|enticate)?|login|log-in|signin|sign-in|sso|device(?:login)?|activate|qr(?:code)?|connect\/authorize|verify|consent|passport)(?:[/?#]|$)|[?&](?:client_id|redirect_uri|response_type|device_code|user_code|login_token|qr_token|qrcode|oauth_token|auth_code|state)=)/i;
// 明确的交互式扫码/登录提示（中文或英文）
const STRONG_LOGIN_PROMPT_RE =
  /(?:请(?:使用[^\n]{0,12})?(?:扫码|扫一扫)|请(?:在浏览器中?)?(?:打开|访问)[^\n]{0,24}(?:登录|授权|认证|验证)|扫码(?:登录|授权|认证|绑定)|二维码(?:登录|授权)|(?:登录|授权|认证|扫码)(?:链接|地址|网址)\s*[:：]|scan\s+(?:the\s+|this\s+)?qr(?:\s*code)?|(?:open|visit|go\s+to|navigate\s+to|click)\s+(?:this\s+|the\s+)?(?:url|link|page)?[^\n]{0,48}(?:to\s+)?(?:log\s*in|sign\s*in|auth(?:enticate|orize)?|verify|activate|approve)|(?:to\s+)?(?:log\s*in|sign\s*in|auth(?:enticate|orize)?)\s*,?\s*(?:please\s+)?(?:open|visit|go\s+to|use\s+a\s+(?:web\s+)?browser)|(?:log\s*in|sign\s*in|auth(?:orization|entication)?|oauth|verification)\s+(?:url|link)\s*[:：]|enter\s+(?:the\s+)?(?:one-time\s+)?code\s+[A-Z0-9]{3,}(?:-[A-Z0-9]{3,})?)/i;
// 较宽泛的打开链接提示，仅当 URL 本身具备登录/OAuth/设备认证特征时才采纳
const WEAK_LOGIN_PROMPT_RE =
  /(?:(?:please\s+)?(?:open|visit|go\s+to|click)\s+(?:this\s+|the\s+)?(?:url|link|page)|(?:open|visit)\s+in\s+(?:your\s+)?browser|请(?:打开|访问)|浏览器打开|授权登录|设备码|验证码|one-time\s+code|enter\s+(?:the\s+)?code)/i;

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
  const trimmed = norm.slice(top, bottom + 1).map((row) => row.slice(left, right + 1));
  const normRows = trimmed.length;
  const normCols = trimmed[0]?.length ?? 0;
  // 标准 QR 码为正方形（允许半块字符折行带来少量偏差），且三个 7×7 定位角应高度匹配
  if (Math.abs(normRows - normCols) > Math.max(2, Math.round(Math.max(normRows, normCols) * 0.1))) {
    return null;
  }
  const finderTotal =
    finderScore(trimmed, 0, 0, true) +
    finderScore(trimmed, 0, normCols - 7, true) +
    finderScore(trimmed, normRows - 7, 0, true);
  if (finderTotal < 120) return null;
  return trimmed;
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

function isExcludedUrl(rawUrl) {
  try {
    const u = new URL(rawUrl);
    if (LOCAL_HOST_RE.test(u.hostname)) return true;
    if (EXCLUDED_URL_EXT_RE.test(u.pathname)) return true;
    return false;
  } catch {
    return true;
  }
}

function isAuthUrl(rawUrl) {
  try {
    const u = new URL(rawUrl);
    return AUTH_HOST_RE.test(u.hostname) || AUTH_URL_RE.test(`${u.pathname}${u.search}`);
  } catch {
    return false;
  }
}

function isCodeOrGrepLine(line) {
  return GREP_LINE_RE.test(line) || CODE_LINE_RE.test(line);
}

/** 识别三方 CLI 交互式扫码/登录提示中的登录链接，避免把 grep/代码/长输出里的普通链接误判为登录码 */
export function extractLoginUrl(text) {
  if (!text || typeof text !== 'string') return null;
  const clean = stripAnsi(text);
  if (!/https?:\/\//i.test(clean)) return null;
  if (DIFF_DUMP_RE.test(clean)) return null;

  const lines = clean.split(/\r?\n/);
  // rg / grep / nl 带行号的输出块直接排除
  let grepLines = 0;
  for (const line of lines) {
    if (GREP_LINE_RE.test(line)) {
      grepLines++;
      if (grepLines >= 3) return null;
    }
  }

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!line || isCodeOrGrepLine(line)) continue;
    URL_RE.lastIndex = 0;
    let m;
    while ((m = URL_RE.exec(line)) !== null) {
      const prefix = line.slice(Math.max(0, m.index - 16), m.index);
      if (CODE_URL_PREFIX_RE.test(prefix)) continue;
      const url = m[0].replace(/[.,;:!?)]+$/, '');
      if (isExcludedUrl(url)) continue;

      // 仅收集 URL 所在行及紧邻的少量非空提示行，防止长输出里远处的无关词误触发
      const prev = [];
      for (let j = i - 1; j >= 0 && prev.length < 2; j--) {
        const t = lines[j].trim();
        if (!t) continue;
        if (isCodeOrGrepLine(lines[j])) break;
        prev.unshift(t);
      }
      const next = [];
      for (let j = i + 1; j < lines.length && next.length < 1; j++) {
        const t = lines[j].trim();
        if (!t) continue;
        if (isCodeOrGrepLine(lines[j])) break;
        next.push(t);
      }
      const lineWithoutUrl = `${line.slice(0, m.index)} ${line.slice(m.index + m[0].length)}`.trim();
      const context = [...prev, lineWithoutUrl, ...next].join('\n');

      if (STRONG_LOGIN_PROMPT_RE.test(context)) return url;
      if (isAuthUrl(url) && WEAK_LOGIN_PROMPT_RE.test(context)) return url;
    }
  }
  return null;
}

/** 是否包含终端二维码或扫码登录链接（供 ToolCallCard 自动展开使用） */
export function hasQrOrLogin(text) {
  if (!text || typeof text !== 'string') return false;
  return Boolean(parseTerminalQr(text) || extractLoginUrl(text));
}

/** 清洗实时终端输出：剥离 ANSI 转义序列，并按行内回车（\r）覆盖语义保留进度条最新状态 */
export function cleanTerminalOutput(text) {
  if (!text || typeof text !== 'string') return '';
  const noAnsi = text
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
    .replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '')
    .replace(/\x1b[()][A-Z0-9]/g, '');
  const lines = noAnsi
    .replace(/\r\n/g, '\n')
    .split('\n')
    .map((line) => {
      if (!line.includes('\r')) return line;
      let cur = '';
      for (const part of line.split('\r')) {
        if (part) cur = part;
      }
      return cur;
    });
  return lines.join('\n').replace(/\s+$/, '');
}
