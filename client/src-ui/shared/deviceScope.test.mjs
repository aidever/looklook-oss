import assert from 'node:assert/strict';
import test from 'node:test';

import { LEGACY_FILTER_KEY, pickDraftDefault, readStoredScope, resolveDraftTarget, resolveAssistantDevice, resolveDeviceScope, SCOPE_KEY, writeStoredScope } from './deviceScope.js';

function fakeStorage(init = {}) {
  const m = new Map(Object.entries(init));
  return {
    getItem: (k) => (m.has(k) ? m.get(k) : null),
    setItem: (k, v) => m.set(k, String(v)),
    removeItem: (k) => m.delete(k),
  };
}

test('readStoredScope migrates single-device legacy filter and prefers SCOPE_KEY', () => {
  assert.equal(readStoredScope(fakeStorage()), 'all');
  assert.equal(readStoredScope(fakeStorage({ [LEGACY_FILTER_KEY]: JSON.stringify(['dev-a']) })), 'dev-a');
  assert.equal(readStoredScope(fakeStorage({ [LEGACY_FILTER_KEY]: JSON.stringify(['dev-a', 'dev-b']) })), 'all');
  assert.equal(readStoredScope(fakeStorage({ [SCOPE_KEY]: 'dev-b', [LEGACY_FILTER_KEY]: JSON.stringify(['dev-a']) })), 'dev-b');

  const st = fakeStorage();
  writeStoredScope(st, 'dev-c');
  assert.equal(readStoredScope(st), 'dev-c');
  writeStoredScope(st, 'all');
  assert.equal(readStoredScope(st), 'all');
});

test('resolveDeviceScope respects localOnly, single-device, and stale IDs', () => {
  const items = [{ id: 'a', online: true }, { id: 'b', online: false }];
  assert.equal(resolveDeviceScope({ multi: true, localOnly: false, def: 'a', items, want: 'b' }), 'b');
  assert.equal(resolveDeviceScope({ multi: true, localOnly: false, def: 'a', items, want: 'missing' }), 'all');
  assert.equal(resolveDeviceScope({ multi: true, localOnly: true, pinned: 'a', def: 'b', items, want: 'b' }), 'a');
  assert.equal(resolveDeviceScope({ multi: false, localOnly: false, def: 'a', items: [items[0]], want: 'all' }), 'a');
});

test('resolveAssistantDevice follows single-device scope and falls back in all-devices mode', () => {
  const items = [{ id: 'a', online: true }, { id: 'b', online: true }];
  assert.equal(resolveAssistantDevice({ multi: true, scope: 'b', selected: 'a', def: 'a', items, want: 'a' }), 'b');
  assert.equal(resolveAssistantDevice({ multi: true, scope: 'all', selected: 'a', def: 'a', items, want: 'b' }), 'b');
  assert.equal(resolveAssistantDevice({ multi: true, scope: 'all', selected: 'a', def: 'a', items, want: 'gone' }), 'a');
});

test('pickDraftDefault honors single-device scope even when another device has newer projects', () => {
  const projects = [
    { device: 'a', workdir: '/repo-a', offline: false },
    { device: 'b', workdir: '/repo-b', offline: false },
  ];
  assert.deepEqual(pickDraftDefault({ projects, multi: true, scope: 'b', selected: 'a' }), {
    firstProject: projects[1],
    device: 'b',
  });
  assert.deepEqual(pickDraftDefault({ projects, multi: true, scope: 'c', selected: 'a' }), {
    firstProject: null,
    device: 'c',
  });
  assert.deepEqual(pickDraftDefault({ projects, multi: true, scope: 'all', selected: 'a' }), {
    firstProject: projects[0],
    device: 'a',
  });
});

test('draft resolves a complete target without crossing device boundaries', () => {
  const container = { name: 'box', dir: '/src' };
  const projects = [{ device: 'a', workdir: '/a' }, { device: 'b', workdir: '/b', offline: true }, { device: 'b', container }];
  const resolve = (want, scope = 'b') => resolveDraftTarget({ want, scope, projects, multi: true, selected: 'a' });
  assert.deepEqual(resolve({}), { device: 'b', workdir: '', container });
  assert.deepEqual(resolve({}, 'all'), { device: 'a', workdir: '/a', container: null });
  assert.deepEqual(resolve({}, 'c'), { device: 'c', workdir: '', container: null });
  assert.deepEqual(resolve({ device: null }), { device: null, workdir: '', container: null });
  assert.deepEqual(resolve({ device: 'a', workdir: '' }), { device: 'a', workdir: '', container: null });
  assert.deepEqual(resolve({ device: 'a', container }), { device: 'a', workdir: '', container });
});

test('recent project wins over an older pinned project', () => {
  const projects = [{ device: 'b', workdir: '/pinned', pinned: true, used: 1 }, { device: 'b', workdir: '/new', convAt: 10 }];
  assert.equal(resolveDraftTarget({ projects, multi: true, scope: 'b' }).workdir, '/new');
});
