import assert from 'node:assert/strict';
import test from 'node:test';
import { pickDroppedFiles } from './uploader.js';

test('pickDroppedFiles filters out dropped directories and counts them', () => {
  const f1 = { name: 'a.txt', size: 10 };
  const f2 = { name: 'b.png', size: 20 };
  const dirPlaceholder = { name: 'my-folder', size: 0 };
  const dt = {
    items: [
      { kind: 'file', webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => f1 },
      { kind: 'file', webkitGetAsEntry: () => ({ isDirectory: true }), getAsFile: () => dirPlaceholder },
      { kind: 'string', getAsFile: () => null },
      { kind: 'file', webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => f2 },
    ],
    files: [f1, dirPlaceholder, f2],
  };
  const res = pickDroppedFiles(dt);
  assert.deepEqual(res.files, [f1, f2]);
  assert.equal(res.skippedFolders, 1);
});

test('pickDroppedFiles returns empty files when only folders are dropped', () => {
  const dirPlaceholder = { name: 'folder', size: 0 };
  const dt = {
    items: [{ kind: 'file', webkitGetAsEntry: () => ({ isDirectory: true }), getAsFile: () => dirPlaceholder }],
    files: [dirPlaceholder],
  };
  const res = pickDroppedFiles(dt);
  assert.deepEqual(res.files, []);
  assert.equal(res.skippedFolders, 1);
});

test('pickDroppedFiles falls back to dt.files when dt.items is unavailable', () => {
  const f1 = { name: 'c.pdf', size: 123 };
  const res = pickDroppedFiles({ files: [f1] });
  assert.deepEqual(res.files, [f1]);
  assert.equal(res.skippedFolders, 0);
});
