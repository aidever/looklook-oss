import assert from 'node:assert/strict';
import test from 'node:test';
import { aiProbeInfo } from './aiProbe.js';

const info = (item) => aiProbeInfo(item, (key) => key);
test('anonymous responses keep API and web evidence separate', () => {
  assert.equal(info({ status: 'ok', http_status: 403 }).cls, 'ok');
  assert.equal(info({ status: 'challenge' }).cls, 'muted');
  assert.equal(info({ status: 'unknown', http_status: 403 }).cls, 'muted');
  assert.equal(info({ status: 'ok', provider: 'gemini', kind: 'web' }).text, 'ai_net.status_home');
  assert.equal(info({ status: 'ok', domain: 'gemini.google.com' }).text, 'ai_net.status_home');
  assert.equal(info({ status: 'ok', provider: 'gemini', kind: 'api' }).text, 'ai_net.status_ok');
});

test('distinguishes explicit blocking, limits and ambiguous legacy responses', () => {
  assert.equal(info({ status: 'blocked_cf', reason: 'cf_ip_ban' }).cls, 'danger');
  assert.equal(info({ status: 'blocked_region' }).cls, 'danger');
  assert.equal(info({ status: 'rate_limited' }).text, 'ai_net.status_rate');
  assert.equal(info({ status: 'blocked_risk', reason: 'http_403' }).cls, 'muted');
  assert.equal(info({ status: 'blocked_cf', reason: 'cf-mitigated: challenge' }).cls, 'muted');
});
