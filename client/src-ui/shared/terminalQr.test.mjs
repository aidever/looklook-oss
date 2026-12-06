import assert from 'node:assert/strict';
import test from 'node:test';
import { extractLoginUrl, hasQrOrLogin, parseTerminalQr } from './terminalQr.js';

function makeHalfBlockQr(size = 21, invert = false) {
  const mat = Array.from({ length: size }, (_, r) =>
    Array.from({ length: size }, (_, c) => {
      const dark = (r < 7 && c < 7) || (r === c) || ((r + c) % 3 === 0);
      return invert ? !dark : dark;
    }),
  );
  // 加 2 格静区
  const pad = 2;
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

test('extractLoginUrl extracts url when login/scan keywords present', () => {
  const text = 'OpenCLI: 请扫码登录 https://open.douyin.com/oauth/qrcode?token=abc123.';
  assert.equal(extractLoginUrl(text), 'https://open.douyin.com/oauth/qrcode?token=abc123');
  assert.equal(hasQrOrLogin(text), true);
  assert.equal(extractLoginUrl('Visit https://example.com for docs'), null);
});
