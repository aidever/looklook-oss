import assert from 'node:assert/strict';
import { test } from 'node:test';

import { claudeSpinnerText, sharedThinkingSpinnerText } from './spinner.js';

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
