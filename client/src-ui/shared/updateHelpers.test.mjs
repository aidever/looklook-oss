import assert from 'node:assert/strict';
import test from 'node:test';

import {
  fmtBytes,
  fmtDuration,
  fmtEta,
  fmtSpeed,
  formatDisplayVersion,
  isActiveJob,
  isPatchJob,
  needsPatchReload,
  parseInline,
  parseReleaseNotes,
  patchStageIndex,
  shortPatchTag,
  stageIndex,
} from './updateHelpers.js';

test('stageIndex and patchStageIndex map core and hot-patch phases cleanly', () => {
  assert.equal(stageIndex('checking'), 0);
  assert.equal(stageIndex('downloading'), 0);
  assert.equal(stageIndex('verifying'), 1);
  assert.equal(stageIndex('extracting'), 2);
  assert.equal(stageIndex('installing'), 2);
  assert.equal(stageIndex('rolling_back'), 2);
  assert.equal(stageIndex('restarting'), 3);
  assert.equal(stageIndex('idle'), -1);

  assert.equal(patchStageIndex('checking'), 0);
  assert.equal(patchStageIndex('downloading'), 0);
  assert.equal(patchStageIndex('verifying'), 1);
  assert.equal(patchStageIndex('patching'), 2);
  assert.equal(patchStageIndex('idle'), -1);

  assert.equal(isActiveJob('verifying'), true);
  assert.equal(isActiveJob('patching'), true);
  assert.equal(isActiveJob('idle'), false);

  assert.equal(isPatchJob({ state: 'patching' }), true);
  assert.equal(isPatchJob({ state: 'downloading', kind: 'patch' }), true);
  assert.equal(isPatchJob({ state: 'downloading', kind: 'core' }), false);
});

test('hot-patch tag formatting and reload detection', () => {
  assert.equal(shortPatchTag('1.107.0-p2', '1.107.0'), 'p2');
  assert.equal(shortPatchTag('1.107.0-p10', '1.107.1'), 'p10');
  assert.equal(shortPatchTag('hotfix-abc', '1.107.0'), 'hotfix-abc');
  assert.equal(formatDisplayVersion('1.107.0', '1.107.0-p2'), '1.107.0+p2');
  assert.equal(formatDisplayVersion('1.107.0', null), '1.107.0');

  assert.equal(needsPatchReload('', null), false);
  assert.equal(needsPatchReload('1.107.0-p1', '1.107.0-p1'), false);
  assert.equal(needsPatchReload('', '1.107.0-p1'), true);
  assert.equal(needsPatchReload('1.107.0-p1', '1.107.0-p2'), true);
  assert.equal(needsPatchReload('1.107.0-p1', null), true);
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
