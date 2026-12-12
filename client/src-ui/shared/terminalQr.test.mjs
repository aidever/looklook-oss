import assert from 'node:assert/strict';
import test from 'node:test';
import { cleanTerminalOutput, extractLoginUrl, hasQrOrLogin, parseTerminalQr } from './terminalQr.js';

function makeHalfBlockQr(size = 21, invert = false, pad = 2) {
  const isFinder = (r, c) => {
    const inCorner = (rr, cc) => rr >= 0 && rr < 7 && cc >= 0 && cc < 7;
    const check = (rr, cc) => rr === 0 || rr === 6 || cc === 0 || cc === 6 || (rr >= 2 && rr <= 4 && cc >= 2 && cc <= 4);
    if (inCorner(r, c)) return check(r, c);
    if (inCorner(r, c - (size - 7))) return check(r, c - (size - 7));
    if (inCorner(r - (size - 7), c)) return check(r - (size - 7), c);
    return null;
  };
  const mat = Array.from({ length: size }, (_, r) =>
    Array.from({ length: size }, (_, c) => {
      const f = isFinder(r, c);
      const dark = f !== null ? f : (r === 0 || r === size - 1 || c === 0 || c === size - 1 ? true : (r + c) % 3 === 0);
      return invert ? !dark : dark;
    }),
  );
  const full = Array.from({ length: size + pad * 2 }, (_, r) =>
    Array.from({ length: size + pad * 2 }, (_, c) => {
      if (r < pad || c < pad || r >= size + pad || c >= size + pad) return invert;
      return mat[r - pad][c - pad];
    }),
  );
  const lines = [];
  for (let r = 0; r < full.length; r += 2) {
    let line = '';
    for (let c = 0; c < full[r].length; c++) {
      const t = full[r][c];
      const b = full[r + 1]?.[c] ?? invert;
      line += t && b ? '█' : t ? '▀' : b ? '▄' : ' ';
    }
    lines.push(line);
  }
  return lines.join('\n');
}

test('parseTerminalQr parses unicode half-block QR and normalizes polarity', () => {
  const raw = `请使用抖音扫码登录\n${makeHalfBlockQr(21, true)}\n等待扫码中...`;
  const parsed = parseTerminalQr(raw);
  assert.ok(parsed);
  assert.equal(parsed.cols, 21);
  assert.equal(parsed.rows, 21);
  assert.equal(parsed.before, '请使用抖音扫码登录');
  assert.equal(parsed.after, '等待扫码中...');
  assert.equal(parsed.matrix[0][0], true);
});

test('parseTerminalQr preserves polarity for borderless QR without quiet zone', () => {
  const normal = parseTerminalQr(makeHalfBlockQr(21, false, 0));
  assert.ok(normal);
  assert.equal(normal.matrix[0][0], true);
  assert.equal(normal.matrix[1][1], false);
  assert.equal(normal.matrix[3][3], true);

  const inverted = parseTerminalQr(makeHalfBlockQr(21, true, 0));
  assert.ok(inverted);
  assert.equal(inverted.matrix[0][0], true);
  assert.equal(inverted.matrix[1][1], false);
  assert.equal(inverted.matrix[3][3], true);
});

test('parseTerminalQr rejects non-QR block art without finder patterns', () => {
  const bar = Array.from({ length: 12 }, () => '██████████████████████████').join('\n');
  assert.equal(parseTerminalQr(bar), null);
});

test('extractLoginUrl extracts url for real CLI login prompts', () => {
  const opencli = 'OpenCLI: 请扫码登录 https://open.douyin.com/oauth/qrcode?token=abc123.';
  assert.equal(extractLoginUrl(opencli), 'https://open.douyin.com/oauth/qrcode?token=abc123');
  assert.equal(hasQrOrLogin(opencli), true);

  const ghDevice = '! First copy your one-time code: 1234-5678\nPress Enter to open https://github.com/login/device in your browser...';
  assert.equal(extractLoginUrl(ghDevice), 'https://github.com/login/device');

  const multiLineOauth = 'Open this URL in your browser to log in:\n  https://accounts.google.com/o/oauth2/v2/auth?client_id=123';
  assert.equal(extractLoginUrl(multiLineOauth), 'https://accounts.google.com/o/oauth2/v2/auth?client_id=123');

  const feishu = '请打开链接完成授权：\nhttps://open.feishu.cn/open-apis/authen/v1/index?app_id=cli_xxx';
  assert.equal(extractLoginUrl(feishu), 'https://open.feishu.cn/open-apis/authen/v1/index?app_id=cli_xxx');
});

test('extractLoginUrl rejects rg/grep outputs, source code, diffs, downloads and unrelated URLs', () => {
  assert.equal(extractLoginUrl('Visit https://example.com for docs'), null);

  // 复现用户截图场景：rg -n -C 8 输出中包含 login/verify 关键字与普通链接
  const rgOutput = [
    "The tool's output was truncated due to being too long.",
    'Command exited with code 0.',
    '',
    'Command output:',
    '/root/role/app/NATIVE.md',
    '10-',
    '11-Every production upgrade must verify signing key and login state.',
    '12-',
    '18:  - Download URL: https://cdn.example.com/android/latest',
  ].join('\n');
  assert.equal(extractLoginUrl(rgOutput), null);
  assert.equal(hasQrOrLogin(rgOutput), false);

  // 源码赋值、注释、Markdown 链接不应触发
  assert.equal(extractLoginUrl('const loginUrl = "https://open.douyin.com/oauth/qrcode?token=abc";'), null);
  assert.equal(extractLoginUrl('// 请扫码登录 https://open.douyin.com/oauth/qrcode?token=abc'), null);
  assert.equal(extractLoginUrl('详见 [扫码登录](https://open.douyin.com/oauth/qrcode?token=abc)'), null);

  // git diff 不应触发
  const diff = [
    'diff --git a/auth.js b/auth.js',
    '@@ -1,2 +1,2 @@',
    '-// old',
    '+// 请扫码登录 https://open.douyin.com/oauth/qrcode?token=abc',
  ].join('\n');
  assert.equal(extractLoginUrl(diff), null);

  // 本地地址与安装包/静态文件下载链接不应触发
  assert.equal(extractLoginUrl('请打开浏览器登录 http://localhost:5173/login'), null);
  assert.equal(extractLoginUrl('请登录后下载 https://cdn.example.com/app-release.apk'), null);

  // 远隔多行的无关关键词 + 普通链接不应触发
  const farApart = 'wechat sdk initialized\nline 2\nline 3\nline 4\nhttps://example.com/docs';
  assert.equal(extractLoginUrl(farApart), null);
});

test('cleanTerminalOutput strips ANSI sequences and collapses carriage-return progress updates', () => {
  const raw = '\x1b[32mCompiling\x1b[0m foo v0.1.0\r\n   Building [=> ] 10%\r   Building [==>] 100%\r\n\x1b]8;;https://example.com\x07link\x1b]8;;\x07\n\n';
  assert.equal(cleanTerminalOutput(raw), 'Compiling foo v0.1.0\n   Building [==>] 100%\nlink');
});
