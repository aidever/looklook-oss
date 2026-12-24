import test from 'node:test';
import assert from 'node:assert/strict';

import {
  buildHardenedSrcdoc,
  buildHostContext,
  isValidSandboxMessage,
  resolveSandboxMode,
} from './workbenches.js';

test('同源配置强制降级为 opaque_srcdoc 且严禁 allow-same-origin', () => {
  const sameOrigin = 'https://looklook.local:1234';
  const m = resolveSandboxMode({
    hostOrigin: sameOrigin,
    sandboxOrigin: sameOrigin,
  });
  assert.equal(m.mode, 'opaque_srcdoc');
  assert.equal(m.sandboxAttr, 'allow-scripts');
  assert.ok(!m.sandboxAttr.includes('allow-same-origin'));
});

test('独立不同源端口允许启用完整 SEP-1865 cross_origin_proxy', () => {
  const m = resolveSandboxMode({
    hostOrigin: 'https://looklook.local:1234',
    sandboxOrigin: 'https://sandbox.looklook.local:1235',
  });
  assert.equal(m.mode, 'cross_origin_proxy');
  assert.equal(m.origin, 'https://sandbox.looklook.local:1235');
});

test('srcdoc 强制在 head 首位前置不可覆盖 CSP', () => {
  const out = buildHardenedSrcdoc('<html><head><title>App</title></head><body>hi</body></html>');
  assert.ok(out.includes("default-src 'none'; connect-src 'none'"));
  assert.ok(out.indexOf('Content-Security-Policy') < out.indexOf('<title>'));
});

test('postMessage 校验同时验证 event.source 与 nonce，拒绝仅凭 null origin 伪造', () => {
  const winA = { id: 'a' };
  const winB = { id: 'b' };
  assert.equal(
    isValidSandboxMessage({
      event: { source: winB, origin: 'null', data: { nonce: 'n1' } },
      expectedWindow: winA,
      expectedNonce: 'n1',
      expectedOrigin: 'null',
    }),
    false
  );
  assert.equal(
    isValidSandboxMessage({
      event: { source: winA, origin: 'null', data: { nonce: 'wrong' } },
      expectedWindow: winA,
      expectedNonce: 'n1',
      expectedOrigin: 'null',
    }),
    false
  );
  assert.equal(
    isValidSandboxMessage({
      event: { source: winA, origin: 'null', data: { nonce: 'n1' } },
      expectedWindow: winA,
      expectedNonce: 'n1',
      expectedOrigin: 'null',
    }),
    true
  );
});

test('hostContext 正确区分移动端与桌面端并注入亮色设计 Token', () => {
  const mob = buildHostContext({ width: 390, height: 844 });
  assert.equal(mob.platform, 'mobile');
  assert.equal(mob.theme, 'light');
  assert.equal(mob.cssVars['--brand'], '#4f46e5');
  assert.ok(mob.safeAreaInsets.bottom > 0);

  const dark = buildHostContext({ width: 1280, height: 800, theme: 'dark' });
  assert.equal(dark.theme, 'dark');
  assert.equal(dark.cssVars['--bg'], '#0f1117');
});

test('srcdoc 阻止 <header> 与注释伪造 <head> 及 meta refresh/csp 绕过（UI-01）', () => {
  const tricky =
    '<!--<head>--><html><header>hdr</header><head><meta http-equiv="refresh" content="0;url=https://evil.example"><meta http-equiv="Content-Security-Policy" content="default-src *"><title>OK</title></head><body>x</body></html>';
  const out = buildHardenedSrcdoc(tricky);
  assert.ok(!out.includes('evil.example'));
  assert.ok(!out.includes('default-src *'));
  assert.ok(out.indexOf('<head>') < out.indexOf('Content-Security-Policy'));
  assert.ok(out.indexOf('Content-Security-Policy') < out.indexOf('<title>'));
});

test('postMessage 拒绝空 nonce 与错误 origin（UI-06）', () => {
  const win = { id: 'w' };
  assert.equal(
    isValidSandboxMessage({
      event: { source: win, origin: 'null', data: { nonce: '' } },
      expectedWindow: win,
      expectedNonce: '',
      expectedOrigin: 'null',
    }),
    false
  );
  assert.equal(
    isValidSandboxMessage({
      event: { source: win, origin: 'https://evil.example', data: { nonce: 'n1' } },
      expectedWindow: win,
      expectedNonce: 'n1',
      expectedOrigin: 'null',
    }),
    false
  );
});

test('srcdoc 阻止 <script> 内伪造 <head>、<base> 劫持与带空白 http-equiv 绕过（R2-UI-01）', () => {
  const payload =
    '<script>const x = "<head>";</script><base href="https://evil.example/"><meta http-equiv=" refresh " content="0;url=https://evil.example"><meta http-equiv="Content-Security-Policy-Report-Only" content="default-src *"><div>ok</div>';
  const out = buildHardenedSrcdoc(payload);
  assert.ok(!out.includes('<base'));
  assert.ok(!out.includes('0;url=https://evil.example'));
  assert.ok(!out.includes('Content-Security-Policy-Report-Only'));
  // CSP 必须注入在真正的 <head> 中，位于 <script> 之前
  assert.ok(out.indexOf('Content-Security-Policy') > -1);
  assert.ok(out.indexOf('Content-Security-Policy') < out.indexOf('<script>'));
});
