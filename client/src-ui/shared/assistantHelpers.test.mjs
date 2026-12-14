import assert from 'node:assert/strict';
import test from 'node:test';
import {
  assistantPulse,
  buildCommandPaletteItems,
  filterPaletteItems,
  filterTasks,
  formatElapsed,
  greetingPeriod,
  parseAssistantEventBody,
} from './assistantHelpers.js';

test('greetingPeriod maps hours accurately', () => {
  assert.equal(greetingPeriod(7), 'morning');
  assert.equal(greetingPeriod(14), 'afternoon');
  assert.equal(greetingPeriod(20), 'evening');
  assert.equal(greetingPeriod(2), 'night');
});

test('formatElapsed formats seconds, minutes, and hours', () => {
  assert.equal(formatElapsed(0), '0:00');
  assert.equal(formatElapsed(65_000), '1:05');
  assert.equal(formatElapsed(3_720_000), '1h 02m');
});

test('assistantPulse prioritizes waiting > working > queued > ready', () => {
  assert.equal(assistantPulse({ tasks: [], queue: [], waits: [] }).level, 'ready');
  assert.equal(assistantPulse({ tasks: [], queue: [{ dispatch: 'd1' }], waits: [] }).level, 'queued');
  const working = assistantPulse({
    tasks: [{ state: 'working', errand: true }, { state: 'turn_finished', signal: 'done' }],
    queue: [{ dispatch: 'd1' }],
    pending_memory: 2,
    shared_pending: 1,
  });
  assert.equal(working.level, 'working');
  assert.equal(working.errands, 1);
  assert.equal(working.done, 1);
  assert.equal(working.pendingMem, 3);
  assert.equal(assistantPulse({ tasks: [{ state: 'working' }, { state: 'waiting_for_user' }] }).level, 'waiting');
});

test('parseAssistantEventBody extracts summary, commits, uncommitted files, branch and diffstat', () => {
  const raw = [
    '它最后说的（最多 1500 字，更早的看会话或调 session_inspect）：',
    '已经修复了支付回调验签并补齐单测。',
    '',
    '看看从 git 看到的（事实，以这个为准）：',
    '- 新提交 2 个：',
    '  - a1b2c3d fix(pay): verify RSA signature',
    '  - e4f5g6h test(pay): cover invalid token',
    '- 没提交的改动：src/pay.rs、tests/pay_test.rs',
    '- 分支：feat/pay-fix · 工作区统计：2 files changed, 45 insertions(+), 10 deletions(-)',
  ].join('\n');
  const parsed = parseAssistantEventBody(raw);
  assert.equal(parsed.summary, '已经修复了支付回调验签并补齐单测。');
  assert.deepEqual(parsed.commits, ['a1b2c3d fix(pay): verify RSA signature', 'e4f5g6h test(pay): cover invalid token']);
  assert.deepEqual(parsed.uncommitted, ['src/pay.rs', 'tests/pay_test.rs']);
  assert.equal(parsed.branch, 'feat/pay-fix');
  assert.equal(parsed.diffstat, '2 files changed, 45 insertions(+), 10 deletions(-)');
});

test('filterTasks and command palette filtering work cleanly', () => {
  const tasks = [
    { session: 's1', title: '修登录', project: '/repo/auth', state: 'working', errand: false },
    { session: 's2', title: '查报错日志', project: '/repo/pay', state: 'working', errand: true },
    { session: 's3', title: '补单测', project: '/repo/auth', state: 'turn_finished', signal: 'done', errand: false },
  ];
  assert.equal(filterTasks(tasks, 'errands').length, 1);
  assert.equal(filterTasks(tasks, 'done').length, 1);
  assert.equal(filterTasks(tasks, 'all', 'pay').length, 1);

  const t = (k, opts) => (opts?.name ? `${k}:${opts.name}` : k);
  const items = buildCommandPaletteItems({ tasks, queue: [{ dispatch: 'd9', title: '部署', project: '/repo/ops', after: 's1', after_title: '修登录' }], projects: [{ path: '/repo/auth', name: 'auth' }] }, t);
  assert.ok(items.some((x) => x.id === 'sess:s1'));
  assert.ok(items.some((x) => x.id === 'queue:d9'));
  assert.ok(items.some((x) => x.id === 'proj:/repo/auth'));
  assert.equal(filterPaletteItems(items, '报错').length, 1);
});

import { acceptsReply, replyAnchor, replyKey, replyState } from './assistantReplies.js';

test('一个回复只关联同一段对话中的同一条消息，不关联思考和工具事件', () => {
  const item = { key: 'r:2:0', k: 'assistant', blocks: [{ t: 'thinking', text: 'private' }, { t: 'text', text: '答案' }] };
  const a = replyAnchor(item, 'session-1');
  assert.equal(a.preview, '答案');
  assert.notEqual(replyKey(a), replyKey(replyAnchor(item, 'session-2')));
  assert.notEqual(replyKey(a), replyKey({ ...a, ts: 'later' }));
  assert.notEqual(replyKey(a), replyKey({ ...a, preview: '编辑后的答案' }));
  assert.equal(replyAnchor({ k: 'user', key: 'e', text: '<looklook-event type="wake">' }, 's'), null);
  assert.equal(replyAnchor({ k: 'tool_result', key: 't' }, 's'), null);
  assert.equal(replyAnchor(item, ''), null);
  assert.equal(replyAnchor({ k: 'user', key: 'img', text: '', images: 1 }, 's').preview, '');
  assert.equal(replyAnchor({ k: 'user', key: 'u', text: '🌟'.repeat(102) }, 's').preview, '🌟'.repeat(100));
});

test('支线不能回落到主聊天，错误的返回目标和迟到的其他消息都要拒绝', () => {
  const anchor = replyAnchor({ key: 'u', k: 'user', text: 'hello' }, 's');
  const result = { parent: 'main', id: 'child', anchor };
  assert.ok(acceptsReply({ parent: 'main', anchor }, result));
  assert.ok(acceptsReply({ parent: 'main', child: 'child' }, result));
  assert.equal(acceptsReply({ parent: 'other', anchor }, result), false);
  assert.equal(acceptsReply({ parent: 'main', anchor }, { ...result, id: 'main' }), false);
  assert.equal(acceptsReply({ parent: 'main', child: 'other' }, result), false);
  assert.equal(acceptsReply({ parent: 'main', child: 'child', anchor: { ...anchor, key: 'u2' } }, result), false);
  assert.equal(acceptsReply({ parent: 'main', anchor: { ...anchor, key: 'u2' } }, result), false);
  assert.equal(replyState({ phase: 'approval', board: 'working' }), 'waiting');
  assert.equal(replyState({ phase: 'running' }), 'working');
  assert.equal(replyState({ board: 'ended' }), 'new');
});
