import test from 'node:test';
import assert from 'node:assert/strict';
import { droppedFiles, pickedFiles, prepareUpload } from './folderUpload.js';

test('folder picker preserves duplicate basenames and uses server paths for each parent', async () => {
  const files = ['a.txt', 'photos/a.txt', 'photos/sub/a.txt', 'photos/sub/b.txt'].map((path) => ({
    name: path.split('/').pop(), webkitRelativePath: path.includes('/') ? path : '',
  }));
  const calls = [];
  const dirs = await prepareUpload(pickedFiles(files), 'D:', async ({ path, name }) => {
    calls.push(name);
    return { path: path + '\\' + name };
  }, new AbortController().signal);
  assert.deepEqual(calls, ['photos', 'sub']);
  assert.deepEqual(files.map((file) => dirs.get(file)), ['D:', 'D:\\photos', 'D:\\photos\\sub', 'D:\\photos\\sub']);
});

test('rejects unsafe components before creating anything', async () => {
  for (const part of ['..', '.', '', 'a\\b', ' / ']) {
    let created = false;
    await assert.rejects(prepareUpload([{ parents: ['ok', part] }], '/', () => { created = true; }, new AbortController().signal));
    assert.equal(created, false);
  }
});

test('existing folders and cancellation stop descent', async () => {
  const items = [{ parents: ['one', 'two'] }];
  const controller = new AbortController();
  await assert.rejects(prepareUpload(items, '/', async () => { throw new Error('FILE_EXISTS'); }, controller.signal), /FILE_EXISTS/);
  const calls = [];
  await assert.rejects(prepareUpload(items, '/', async ({ name }) => {
    calls.push(name);
    controller.abort();
    return { path: '/one' };
  }, controller.signal), { name: 'AbortError' });
  assert.deepEqual(calls, ['one']);
});

test('folder drops read every batch, including empty directories and loose files', async () => {
  const dir = (name, batches) => ({ isDirectory: true, name, createReader: () => ({ readEntries: (resolve) => resolve(batches.shift() ?? []) }) });
  const file = (name) => ({ isFile: true, file: (resolve) => resolve({ name }) });
  const entries = [dir('root', [[dir('empty', [])], [file('nested')]]), file('loose')];
  const items = await droppedFiles({ items: entries.map((entry) => ({ webkitGetAsEntry: () => entry })) });
  assert.deepEqual(items, [
    { parents: ['root'] }, { parents: ['root', 'empty'] },
    { parents: ['root'], file: { name: 'nested' } }, { parents: [], file: { name: 'loose' } },
  ]);
});
