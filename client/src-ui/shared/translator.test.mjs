import test from 'node:test';
import assert from 'node:assert/strict';
import {
  textSig,
  translationKey,
  matchingTranslation,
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
  assert.equal(shortLangTag('zh-CN'), 'ZH-CN');
  assert.equal(shortLangTag('zh-TW'), 'ZH-TW');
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

import catalog from '../../src/translator/languages.json' with { type: 'json' };
import { languageIndex, searchLanguages } from './translatorLanguages.js';

test('language search includes Chinese variants, names, country codes and region matches', () => {
  const index = languageIndex(catalog.languages, catalog.regions);
  assert.equal(searchLanguages(index, '').length, catalog.languages.length);
  for (const q of ['TW', 'twn', '台湾', '臺灣', 'Taiwa', '繁体', '繁體中文', 'Traditional Chinese', 'zh_tw', 'zh-Hant']) {
    assert.equal(searchLanguages(index, q)[0].code, 'zh-TW', q);
  }
  for (const [q, code] of [['JPN', 'ja'], ['巴西', 'pt'], ['Brazil', 'pt'], ['de', 'de'], ['瑞士 法语', 'fr'], ['阿拉伯语', 'ar']]) {
    assert.ok(searchLanguages(index, q).some(l => l.code === code), q);
  }
  assert.deepEqual(searchLanguages(index, 'no-such-language'), []);
});

import { joinPreview, alignMarkdown, streamParts, renderStream, indexInputs, translatedText } from './translationView.js';

test('identical translations retain distinct originals, including after incremental refresh', () => {
  const first = { msg_uuid: 'a', orig_text: '好的', sent_text: 'OK' };
  const second = { msg_uuid: 'b', orig_text: '行', sent_text: 'OK' };
  const inputs = indexInputs([second], indexInputs([first]));
  assert.equal(inputs.uuids.get('a').orig_text, '好的');
  assert.equal(inputs.uuids.get('b').orig_text, '行');
  assert.equal(inputs.texts.has('OK'), false);
  assert.equal(indexInputs([{ ...first, msg_uuid: null }, { ...second, msg_uuid: null }]).texts.get('OK'), null);
});

test('bilingual preview keeps one copy of diagrams, formulas and code and all unmatched prose', () => {
  const code = '~~~mermaid\ngraph LR\nA-->B\n~~~\n\n$$\nx+y\n$$\n\n```rs\nfn main() {}\n```';
  const source = 'One\n\nTwo\n\n' + code;
  const translation = '一和二\n\n' + code;
  const result = translatedText(source, translation, 'bilingual');
  assert.equal(result, '一和二\n\n' + source);
  assert.deepEqual(alignMarkdown(source, '只有文字'), [{ source, translation: '只有文字' }]);
});

test('streaming keeps incomplete code private, respects sentence boundaries and handles a replaced window', () => {
  const first = streamParts('First.\n\n```js\nsecret();');
  assert.equal(first.tail, '```js\nsecret();');
  assert.equal(first.parts[0].raw, 'First.\n');
  const next = streamParts('First.\n\n```js\nsecret();\n```\nLast. Wait', 'First.\n\n', true);
  assert.deepEqual(next.parts.map(p => p.kind), ['literal', 'prose']);
  assert.equal(next.tail, ' Wait');
  assert.equal(streamParts('New. Wait', 'First.', true).parts[0].raw, 'New.');
  assert.equal(streamParts('Use `a. b', '', true).parts.length, 0);
  assert.equal(streamParts('a'.repeat(120) + '. Wait').tail, ' Wait');
});

test('out of order preview translations wait for earlier prose and release on error', () => {
  const parts = [{ raw: 'One.\n', key: 'a' }, { raw: 'Two.', key: 'b' }];
  const cache = { b: { text: { text: '二。' } } };
  assert.equal(renderStream(parts, '...', cache, {}, 'translated'), 'One.\nTwo....');
  assert.equal(renderStream(parts, '...', cache, { 'a::text': 'offline' }, 'translated'), 'One.\n二。...');
  cache.a = { text: { text: '一。' } };
  assert.equal(renderStream(parts, '...', cache, {}, 'translated'), '一。\n二。...');
});

test('sliding windows are joined only on verified UTF-16 overlap', () => {
  assert.equal(joinPreview('🪴abc', 'abcde', 2), '🪴abcde');
  assert.equal(joinPreview('🪴abc', 'different', 2), '');
  assert.equal(joinPreview('', 'code without opening fence', 4000), '');
  assert.equal(joinPreview('previous', 'new', 0), 'new');
});

import { alignQuote, quoteBlock, selectionQuote } from './quoteAlignment.js';
import { composeMessage } from './chat.js';

test('translated selection uses only its source sentence or a literal token', () => {
  const source = 'Start. Retry three times.\n\nEdit `src/main.rs` at line 42.';
  const translated = '开始。重试三次。\n\n编辑 `src/main.rs` 的第 42 行。';
  assert.deepEqual(alignQuote(source, translated, '三次'), { kind: 'sentence', source: 'Retry three times.' });
  for (const token of ['src/main.rs', '42']) {
    assert.deepEqual(alignQuote(source, translated, token), { kind: 'exact', source: token });
  }
  assert.equal(alignQuote(source, translated, '2').kind, 'sentence');
  assert.equal(alignQuote(source, translated, '开始。重试').kind, 'paragraph');
  assert.equal(alignQuote('One. Two.', '一和二。', '一').kind, 'paragraph');
});

test('ambiguous, merged, stale and oversized paragraphs keep selected text', () => {
  for (const [src, dst, selection] of [
    ['One\n\nTwo', '同样\n\n同样', '同样'],
    ['One\n\nTwo', '合并', '合并'],
    ['Use 2.', '使用 3。', '使用'],
    ['Old', '旧', '新'],
    ['a'.repeat(2001), '很长。', '很长'],
  ]) assert.deepEqual(alignQuote(src, dst, selection), { kind: 'selection' });
});

test('only one translated block may resolve a range, original mode preserves the selection', () => {
  const a = { closest: () => a };
  const b = { closest: () => b };
  quoteBlock('Retry.', '重试。')(a);
  quoteBlock('Original text.')(b);
  assert.equal(selectionQuote(a, a, '重试').source, 'Retry.');
  assert.equal(selectionQuote(a, b, '重试 Original').kind, 'selection');
  assert.equal(selectionQuote(b, b, 'Original').source, 'Original');
  assert.equal(selectionQuote({ closest: () => null }, { closest: () => null }, 'x'), null);
});

test('source ranges count multiline comments and unmatched quotes, independent of Unicode length', () => {
  const quotes = [
    { quote: '重试', alignment: { source: 'Retry.\nAgain.' }, note: '改成五次😀\n谢谢' },
    { quote: '未匹配', alignment: { kind: 'selection' } },
    { quote: '下一步', alignment: { source: 'Next.' }, note: '继续' },
  ];
  const ranges = [];
  assert.equal(composeMessage('完成', quotes, [], ranges), '> Retry.\n> Again.\n改成五次😀\n谢谢\n\n> 未匹配\n\n> Next.\n继续\n\n完成');
  assert.deepEqual(ranges, [[0, 2], [7, 1]]);
  assert.match(composeMessage('', quotes), /^> 重试\n/);
});

test('reused pending IDs never show stale options, even with legacy or mismatched cache entries', () => {
  const id = 'pending:1';
  const field = 'q_0_opt_0_label';
  const current = 'Delete all files';
  const key = translationKey(id, current);
  assert.notEqual(key, translationKey(id, 'Keep all files'));
  const cached = { text: '保留所有文件', source: 'Keep all files' };
  const blocks = { [id]: { [field]: { text: cached.text } }, [key]: { [field]: cached } };
  assert.equal(matchingTranslation(blocks, id, field, current), null);
  assert.equal(matchingTranslation(blocks, key, field, current), null);
  blocks[key][field] = { text: '删除全部文件', source: current };
  assert.equal(matchingTranslation(blocks, key, field, current).text, '删除全部文件');
  assert.equal(translationKey('a:reply:0', current), 'a:reply:0');
});
