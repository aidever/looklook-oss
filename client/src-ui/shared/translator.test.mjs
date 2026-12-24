import test from 'node:test';
import assert from 'node:assert/strict';
import {
  textSig,
  isMostlyChinese,
  shortLangTag,
  utf8Bytes,
  stripInputWrappers,
  splitTranslatorBatches,
} from './translator.js';

test('textSig is deterministic and sensitive to content & length changes', () => {
  assert.equal(textSig('hello world'), textSig('hello world'));
  assert.notEqual(textSig('hello world'), textSig('hello world!'));
  assert.notEqual(textSig(''), textSig('a'));
});

test('isMostlyChinese distinguishes Chinese prose from English and code', () => {
  assert.equal(isMostlyChinese('这是一段完整的中文总结内容'), true);
  assert.equal(isMostlyChinese('This is an English reply with `src/main.rs`'), false);
  assert.equal(isMostlyChinese('Fix bug in auth.rs: 登录失败'), false);
  assert.equal(isMostlyChinese('   '), true);
});

test('shortLangTag normalizes zh variants and uppercases BCP-47 tags', () => {
  assert.equal(shortLangTag('zh-CN'), 'ZH');
  assert.equal(shortLangTag('zh-TW'), 'ZH');
  assert.equal(shortLangTag('en'), 'EN');
  assert.equal(shortLangTag('ja'), 'JA');
  assert.equal(shortLangTag('', 'EN'), 'EN');
});

test('stripInputWrappers removes Speaker header and orchestrator suffixes', () => {
  const wrapped = '[Speaker: Alice]\nFix the login bug\n\nYou are the Super Session orchestrator. Follow instructions.';
  assert.equal(stripInputWrappers(wrapped), 'Fix the login bug');
  const withRef = 'Check auth.rs\r\n\r\nThe following prior context is reference material only; do not answer it.';
  assert.equal(stripInputWrappers(withRef), 'Check auth.rs');
});

test('splitTranslatorBatches separates oversized items and bounds batch bytes', () => {
  const small = { key: 'k1', field: 'text', text: 'hello' };
  const huge = { key: 'k2', field: 'text', text: 'a'.repeat(40000) };
  const mid1 = { key: 'k3', field: 'text', text: 'b'.repeat(200) };
  const mid2 = { key: 'k4', field: 'text', text: 'c'.repeat(200) };
  const { batches, oversized } = splitTranslatorBatches([small, huge, mid1, mid2], 16, 32768, 250);
  assert.equal(oversized.length, 1);
  assert.equal(oversized[0].key, 'k2');
  assert.equal(batches.length, 2);
  assert.equal(utf8Bytes('中文'), 6);
});
