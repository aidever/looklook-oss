import assert from 'node:assert/strict';
import { test } from 'node:test';

import { claudeSpinnerText, codexActivity, sharedThinkingSpinnerText, shortRetryDetail } from './spinner.js';
import zhCommon from '../locales/zh-CN/common.json' with { type: 'json' };
import enCommon from '../locales/en-US/common.json' with { type: 'json' };

function makeT(dict) {
  return (key, opts = {}) => {
    let cur = dict;
    for (const part of key.split('.')) cur = cur?.[part];
    if (typeof cur !== 'string') return key;
    return cur.replace(/\{\{(\w+)\}\}/g, (_, k) => String(opts[k] ?? ''));
  };
}

test('Codex and Antigravity share the same turn flavor in zh and en', () => {
  for (const agent of ['codex', 'agy']) {
    assert.deepEqual(sharedThinkingSpinnerText(agent, 'thinking', null, 'zh-CN', 'Sautéing'), {
      text: '猛火快炒…', detail: '思考中', orig: 'Sautéing',
    });
    assert.deepEqual(sharedThinkingSpinnerText(agent, '', null, 'en-US', 'Sautéing'), {
      text: 'Sautéing…', detail: '', orig: '',
    });
  }
});

test('explicit statuses and tool activity keep their existing display', () => {
  for (const agent of ['codex', 'agy']) {
    for (const activity of ['compacting', 'retrying', 'waiting_agents', 'Reconnecting... 1/5', 'Running a command']) {
      assert.equal(sharedThinkingSpinnerText(agent, activity, null, 'zh-CN', 'Sautéing'), null);
    }
    for (const tool of ['Bash', 'Edit', 'WebSearch', 'mcp']) {
      assert.equal(sharedThinkingSpinnerText(agent, '', tool, 'zh-CN', 'Sautéing'), null);
      assert.equal(sharedThinkingSpinnerText(agent, 'thinking', tool, 'zh-CN', 'Sautéing'), null);
    }
  }
  assert.equal(sharedThinkingSpinnerText('claude', 'thinking', null, 'zh-CN', 'Sautéing'), null);
  assert.equal(sharedThinkingSpinnerText('shell', '', null, 'zh-CN', 'Sautéing'), null);
});

test('Claude still prefers an active todo and translates native terminal activity', () => {
  assert.deepEqual(claudeSpinnerText('thinking', null, 'zh-CN', 'Sautéing', '核对日志'), {
    text: '核对日志…', detail: '思考中', orig: '',
  });
  assert.deepEqual(claudeSpinnerText('Sautéing… (8s · thinking)', null, 'zh-CN', 'Working'), {
    text: '猛火快炒…', detail: '思考中', orig: 'Sautéing',
  });
});

test('Codex reconnect shows network failure / HTTP response failure reasons and cleans noise', () => {
  const tZh = makeT(zhCommon);
  const tEn = makeT(enCommon);

  assert.equal(
    shortRetryDetail('unexpected status 503 Service Unavailable: Service temporarily unavailable, url: https://api.example.com/v1/responses, cf-ray: 123, request id: abc'),
    'unexpected status 503 Service Unavailable: Service temporarily unavailable',
  );
  assert.equal(
    shortRetryDetail('error sending request for url (https://api.openai.com/v1/responses): connection reset by peer'),
    'connection reset by peer',
  );

  // HTTP 503 + additionalDetails
  const r503 = codexActivity(tZh, 'Reconnecting... 1/5', null, {
    kind: 'responseStreamDisconnected',
    http_status: 503,
    detail: 'unexpected status 503 Service Unavailable: Service temporarily unavailable, url: https://api.example.com/v1/responses, cf-ray: 000',
  });
  assert.equal(r503.text, '正在重连（1/5）');
  assert.equal(r503.orig, '');
  assert.equal(r503.warn, true);
  assert.equal(r503.detail, '响应中断（HTTP 503） · unexpected status 503 Service Unavailable: Service temporarily unavailable');
  assert.ok(r503.title.includes('cf-ray: 000'));

  // Network connection failure without HTTP status code
  const rNet = codexActivity(tZh, 'Reconnecting... 2/5', null, {
    kind: 'httpConnectionFailed',
    detail: 'error sending request for url (https://api.openai.com/v1/responses): connection reset by peer',
  });
  assert.equal(rNet.text, '正在重连（2/5）');
  assert.equal(rNet.detail, '网络连接失败 · connection reset by peer');
  assert.equal(rNet.warn, true);

  // English locale with HTTP status only (no additionalDetails)
  const rEn = codexActivity(tEn, 'Reconnecting... 3/5', null, {
    kind: 'responseStreamConnectionFailed',
    http_status: 502,
  });
  assert.equal(rEn.text, 'Reconnecting (3/5)');
  assert.equal(rEn.detail, 'Response failed (HTTP 502)');
  assert.equal(rEn.orig, '');

  // Fallback when no retry info is present
  const rPlain = codexActivity(tZh, 'Reconnecting... 1/5', null, null);
  assert.equal(rPlain.text, '正在重连（1/5）');
  assert.equal(rPlain.detail, '');
  assert.equal(rPlain.orig, 'Reconnecting... 1/5');
  assert.equal(rPlain.warn, false);
});
