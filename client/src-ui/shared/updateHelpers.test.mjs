import assert from 'node:assert/strict';
import test from 'node:test';

import { fmtBytes, fmtDuration, fmtEta, fmtSpeed, isActiveJob, parseInline, parseReleaseNotes, stageIndex } from './updateHelpers.js';

test('stageIndex maps all update phases to 4-step pipeline', () => {
  assert.equal(stageIndex('checking'), 0);
  assert.equal(stageIndex('downloading'), 0);
  assert.equal(stageIndex('verifying'), 1);
  assert.equal(stageIndex('extracting'), 2);
  assert.equal(stageIndex('installing'), 2);
  assert.equal(stageIndex('rolling_back'), 2);
  assert.equal(stageIndex('restarting'), 3);
  assert.equal(stageIndex('idle'), -1);
  assert.equal(isActiveJob('verifying'), true);
  assert.equal(isActiveJob('idle'), false);
});

test('formats byte sizes, speeds, ETA and durations', () => {
  assert.equal(fmtBytes(0), '');
  assert.equal(fmtBytes(512), '512 B');
  assert.equal(fmtBytes(2048), '2 KB');
  assert.equal(fmtBytes(5 * 1024 * 1024), '5.0 MB');
  assert.equal(fmtSpeed(2.5 * 1024 * 1024), '2.5 MB/s');
  assert.equal(fmtEta(12, false), '剩余约 12 秒');
  assert.equal(fmtEta(75, true), '1m 15s left');
  assert.equal(fmtDuration(450, false), '<1 秒');
  assert.equal(fmtDuration(65_000, true), '1m 5s');
});

test('parseReleaseNotes splits headings, lists, paragraphs and inline formatting', () => {
  const md = `## 新功能
- 支持 **断点续传** 与 \`SHA-256\` 校验
- 后台预下载

普通说明段落`;
  const blocks = parseReleaseNotes(md);
  assert.equal(blocks.length, 3);
  assert.deepEqual(blocks[0], { type: 'heading', level: 2, text: '新功能' });
  assert.equal(blocks[1].type, 'list');
  assert.equal(blocks[1].items.length, 2);
  assert.deepEqual(blocks[2], { type: 'paragraph', text: '普通说明段落' });

  const tokens = parseInline(blocks[1].items[0]);
  assert.deepEqual(tokens, [
    { type: 'text', value: '支持 ' },
    { type: 'bold', value: '断点续传' },
    { type: 'text', value: ' 与 ' },
    { type: 'code', value: 'SHA-256' },
    { type: 'text', value: ' 校验' },
  ]);
});
