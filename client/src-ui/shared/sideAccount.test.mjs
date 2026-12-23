import assert from 'node:assert/strict';
import test from 'node:test';
import { formatPlanLabel, resolveSessionAccount } from './sideAccount.js';

const labels = {
  builtinLabel: '本机默认账号',
  unnamedLabel: '官方账号（未登录）',
  apiLabel: '第三方接口',
};

test('resolves Claude official account with masked email and org', () => {
  const out = resolveSessionAccount({
    ...labels,
    profile: { id: 'official', name: '', kind: 'official', email: 'alice@example.com' },
    usageProfileId: 'official',
    usageAccount: { id: 'official', name: '', kind: 'official', email: 'alice@example.com', org: "alice@example.com's Org" },
  });
  assert.equal(out.kind, 'official');
  assert.equal(out.label, 'al***@ex***.com');
  assert.equal(out.fullLabel, 'alice@example.com');
  assert.equal(out.rawEmail, 'alice@example.com');
  assert.equal(out.org, "alice@example.com's Org");
  assert.equal(out.showSeparateEmail, false);
  assert.equal(out.hasAccount, true);
});

test('resolves custom profile name separately from email', () => {
  const out = resolveSessionAccount({
    ...labels,
    profile: { id: 'work', name: '主力号', kind: 'official' },
    usageProfileId: 'work',
    usageAccount: { id: 'work', name: '主力号', kind: 'official', email: 'bob@openai.com', plan: 'plus' },
  });
  assert.equal(out.label, '主力号');
  assert.equal(out.fullLabel, '主力号');
  assert.equal(out.rawEmail, 'bob@openai.com');
  assert.equal(out.maskedEmail, 'bo***@op***.com');
  assert.equal(out.showSeparateEmail, true);
  assert.equal(out.plan, 'plus');
  assert.equal(formatPlanLabel(out.plan), 'Plus');
});

test('masks email when profile name itself is an email address', () => {
  const out = resolveSessionAccount({
    ...labels,
    profile: { id: 'acc-2', name: 'carol@example.com', kind: 'official' },
  });
  assert.equal(out.label, 'ca***@ex***.com');
  assert.equal(out.fullLabel, 'carol@example.com');
  assert.equal(out.rawEmail, 'carol@example.com');
  assert.equal(out.showSeparateEmail, false);
});

test('resolves Codex official account from limits or builtin fallback when usage account is absent', () => {
  const fromLimits = resolveSessionAccount({
    ...labels,
    builtinLabel: '本机默认',
    profile: { id: 'official', name: '', kind: 'official' },
    limitsAccount: { type: 'chatgpt', email: 'dave@openai.com', plan: 'pro' },
  });
  assert.equal(fromLimits.label, 'da***@op***.com');
  assert.equal(fromLimits.plan, 'pro');

  const fallback = resolveSessionAccount({
    ...labels,
    builtinLabel: '本机默认',
    profile: { id: 'official', name: '', kind: 'official' },
  });
  assert.equal(fallback.label, '本机默认');
  assert.equal(fallback.hasAccount, true);
});

test('resolves API profiles and unlogged isolated profiles cleanly', () => {
  const api = resolveSessionAccount({
    ...labels,
    profile: { id: 'p1', name: 'DeepSeek', kind: 'api' },
    usageProfileId: 'p1',
    usageAccount: { id: 'p1', name: 'DeepSeek', kind: 'api' },
  });
  assert.equal(api.kind, 'api');
  assert.equal(api.label, 'DeepSeek');

  const unnamed = resolveSessionAccount({
    ...labels,
    profile: { id: 'p2', name: '', kind: 'official' },
  });
  assert.equal(unnamed.label, '官方账号（未登录）');
});

test('ignores stale usage metadata when profile id has already switched', () => {
  const out = resolveSessionAccount({
    ...labels,
    profile: { id: 'acc-new', name: '备用号', kind: 'official' },
    usageProfileId: 'acc-old',
    usageAccount: { id: 'acc-old', name: '旧号', kind: 'official', email: 'old@example.com', org: 'Old Org', plan: 'max' },
    limitsAccount: { type: 'chatgpt', email: 'old@example.com', plan: 'max' },
    limitsPlan: 'max',
  });
  assert.equal(out.id, 'acc-new');
  assert.equal(out.label, '备用号');
  assert.equal(out.rawEmail, null);
  assert.equal(out.org, null);
  assert.equal(out.plan, null);
});
