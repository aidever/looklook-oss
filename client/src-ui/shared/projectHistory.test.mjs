import assert from 'node:assert/strict';
import test from 'node:test';
import { mergeProjectHistory, readProjectHistory } from './projectHistory.js';

const main = '/repo';
const linked = '/tmp/work tree&1';
const project = { workdir: main, workdirs: [main, linked, linked] };
const row = (id, at, workdir) => ({ id, agent: 'codex', updated_at: new Date(at).toISOString(), workdir });

test('page boundary includes ties across worktrees and preserves original execution paths', async () => {
  const rows = {
    [main]: [row('1', 5, main), row('2', 4, main), row('4', 2, main)],
    [linked]: [row('3', 4, linked), row('5', 1, linked)],
  };
  const get = async url => {
    const args = new URL(url, 'http://local').searchParams;
    const items = rows[args.get('workdir')].filter(c => !args.has('before') || Date.parse(c.updated_at) < +args.get('before'));
    return { items: items.slice(0, +args.get('limit')), marks: { 'codex:2': { hide: true } } };
  };
  const first = await readProjectHistory(get, project, { limit: 2 });
  assert.deepEqual(first.items.map(c => c.id), ['1', '2', '3']);
  assert.equal(first.items[2].workdir, linked);
  assert.equal(first.done, false);
  assert.equal(first.marks['codex:2'].hide, true);
  const next = await readProjectHistory(get, project, { limit: 2, before: Date.parse(first.items.at(-1).updated_at) });
  assert.deepEqual(next.items.map(c => c.id), ['4', '5']);
  assert.equal(next.done, true);
});

test('partial failure remains visible and full-text queries reach each distinct folder', async () => {
  const queried = [];
  const failure = new Error('offline');
  const result = await readProjectHistory(async url => {
    const params = new URL(url, 'http://local').searchParams;
    queried.push([params.get('workdir'), params.get('q'), params.get('deep')]);
    if (params.get('workdir') === main) throw failure;
    return { items: [row('match', 10)] };
  }, project, { q: 'a&b' });
  assert.deepEqual(queried, [[main, 'a&b', 'true'], [linked, 'a&b', 'true']]);
  assert.equal(result.error, failure);
  assert.equal(result.items[0].workdir, linked);
});

test('single-folder projects remain supported and malformed replies cannot erase history', async () => {
  const one = { workdir: main };
  const page = await readProjectHistory(async () => ({ items: [row('1', 9, main)] }), one);
  assert.equal(page.done, true);
  assert.equal(page.items[0].workdir, main);
  assert.ok((await readProjectHistory(async () => ({}), one)).error);
});

test('partial pages retry the same cursor without skipping the failed folder or dropping history', () => {
  const first = { items: [row('1', 10, main)], done: false };
  const partial = { items: [row('late', 2, main)], error: new Error('offline') };
  const failed = mergeProjectHistory(first, partial, 10);
  assert.deepEqual(failed.items, first.items);
  assert.equal(failed.before, 10);
  const retry = mergeProjectHistory(failed, { items: [row('2', 9, linked)], done: false }, failed.before);
  assert.deepEqual(retry.items.map(c => c.id), ['1', '2']);
  const refreshed = mergeProjectHistory(retry, { items: [row('1', 11, main)], done: false });
  assert.deepEqual(refreshed.items.map(c => c.id), ['1', '2']);
  const changed = mergeProjectHistory(refreshed, { items: [row('3', 15, main)], done: false });
  assert.deepEqual(changed.items.map(c => c.id), ['3']);
});

test('duplicate native conversation ids are scoped by tool and resolve to the newest record', async () => {
  const page = await readProjectHistory(async url => {
    const workdir = new URL(url, 'http://local').searchParams.get('workdir');
    if (workdir === main) return { items: [row('a', 1, main), { ...row('a', 9, main), agent: 'claude' }] };
    return { items: [row('a', 3, linked)] };
  }, project);
  assert.deepEqual(page.items.map(c => [c.agent, c.workdir]), [['claude', main], ['codex', linked]]);
});
