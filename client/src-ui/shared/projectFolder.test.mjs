import test from 'node:test';
import assert from 'node:assert/strict';
import { ensureProjectFolder } from './projectFolder.js';

test('creates each missing component on the selected device and uses its returned path', async () => {
  const writes = [];
  const client = {
    get: async () => ({ exists: false, os: 'windows', home: 'D:\\用户', path: 'D:\\用户' }),
    post: async (url, body) => {
      assert.equal(url, '/fs/mkdir');
      writes.push(body);
      return { path: body.path + '\\' + body.name };
    },
  };
  assert.equal(await ensureProjectFolder(client, '~/new folder/test'), 'D:\\用户\\new folder\\test');
  assert.deepEqual(writes, [{ path: 'D:\\用户', name: 'new folder' }, { path: 'D:\\用户\\new folder', name: 'test' }]);
});

test('leaves existing directories alone and rejects denied or ambiguous paths before writing', async () => {
  const client = { get: async () => ({ path: '/work', exists: true }) };
  assert.equal(await ensureProjectFolder(client, '/work'), '/work');
  client.get = async () => ({ path: '/work', exists: false, denied: true });
  await assert.rejects(ensureProjectFolder(client, '/work/x'), { code: 'WORKDIR_DENIED' });
  client.get = async () => ({ path: '/work', exists: false });
  for (const path of ['/work/x/../y', '/work2/x']) {
    await assert.rejects(ensureProjectFolder(client, path), { code: 'WORKDIR_NOT_FOUND' });
  }
});

test('only accepts a name collision if the directory now exists', async () => {
  let exists = false;
  const client = {
    get: async () => ({ path: '/', exists: false }),
    post: async () => {
      client.get = async () => ({ path: '/x', exists });
      throw Object.assign(new Error(), { code: 'FILE_EXISTS' });
    },
  };
  await assert.rejects(ensureProjectFolder(client, '/x'), { code: 'FILE_EXISTS' });
  exists = true;
  assert.equal(await ensureProjectFolder(client, '/x'), '/x');
});
