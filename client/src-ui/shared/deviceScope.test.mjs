import assert from 'node:assert/strict';
import test from 'node:test';

import { LEGACY_FILTER_KEY, pathDevice, pickDraftDefault, readStoredScope, resolveDraftTarget, resolveAssistantDevice, resolveDeviceScope, SCOPE_KEY, writeStoredScope } from './deviceScope.js';

test('an explicit path never falls back to a different computer', () => {
  assert.deepEqual(pathDevice({ multi: false, def: 'A' }, 'B'), { blocked: true });
  assert.deepEqual(pathDevice({ multi: false, def: 'A' }, 'A'), { device: null });
  assert.deepEqual(pathDevice({ multi: false, pinned: 'A', def: 'B' }, 'B'), { blocked: true });
  assert.deepEqual(pathDevice({ multi: false, pinned: 'B', def: 'A' }, 'B'), { device: null });
  assert.deepEqual(pathDevice({ multi: false, items: [] }, 'B'), { blocked: true });
  const state = { multi: true, selected: 'A', items: [{ id: 'A', online: true }, { id: 'B', online: false }] };
  assert.deepEqual(pathDevice(state, 'B'), { device: 'B', offline: true });
  assert.deepEqual(pathDevice(state, 'C'), { blocked: true });
  assert.deepEqual(pathDevice(state, null), { device: 'A' });
});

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

test('quick chats never inherit recent projects, containers or a different online computer', () => {
  const projects = [{ device: 'a', workdir: '/repo' }, { device: 'a', container: { name: 'box' }, used: 10 }];
  const resolve = (scope, want = { quick: true }) => resolveDraftTarget({ projects, scope, selected: 'a', multi: true, want });
  assert.deepEqual(resolve('all'), { device: 'a', quick: true, workdir: '', container: null });
  assert.deepEqual(resolve('offline'), { device: 'offline', quick: true, workdir: '', container: null });
  assert.deepEqual(resolve('b', { device: 'a', workdir: '/repo' }), { device: 'a', workdir: '/repo', container: null });
  assert.equal(resolve('b', { quick: true, device: 'a' }).device, 'a');
});
