import test from 'node:test';
import assert from 'node:assert/strict';
import { attachmentKey, clearForm, formKey, formRevision, formSnapshot, readForm, readFormFiles, saveForm } from './newSessionDraft.js';

test('session drafts isolate users, projects and tools and migrate only one old prompt', () => {
  const values = new Map([['looklook.new-drafts', JSON.stringify({ a: 'first', b: 'second' })]]);
  globalThis.localStorage = {
    getItem: key => values.get(key),
    setItem: (key, value) => values.set(key, value),
    removeItem: key => values.delete(key),
  };
  try {
    const key = formKey('me', 'a', 'codex');
    const form = { ...readForm(key, 'a'), fullAccess: false, profile: 'work', models: { work: { model: '', effort: 'high' } } };
    assert.equal(form.text, 'first');
    saveForm(key, form, 'a');
    assert.deepEqual(readForm(key), form);
    assert.deepEqual(readForm(formKey('me', 'a', 'claude'), 'a'), {});
    assert.deepEqual(readForm(formKey('other', 'a', 'codex')), {});
    assert.equal(readForm(formKey('me', 'b', 'codex'), 'b').text, 'second');
    const submitted = formRevision(key);
    saveForm(key, { ...form }, 'a');
    assert.equal(clearForm(key, 'a', submitted), false);
    assert.deepEqual(readForm(key), form);
    assert.equal(clearForm(key, 'a', formRevision(key)), true);
    assert.deepEqual(readForm(key, 'a'), {});
    values.set(key, '{');
    assert.deepEqual(readForm(key), {});
  } finally {
    delete globalThis.localStorage;
  }
});

test('current form, revision and file reference form a single snapshot with a distinct legacy state', async () => {
  const values = new Map();
  globalThis.localStorage = {
    getItem: key => values.get(key), setItem: (k,v) => values.set(k,v), removeItem: k => values.delete(k),
  };
  try {
    const key = formKey('A', '/work', 'codex');
    values.set(key, JSON.stringify({ text: 'legacy' }));
    assert.equal(formSnapshot(key).filesRevision, undefined);
    assert.equal(saveForm(key, { text: 'first' }, null, 'r1', 'v1'), true);
    const first = formSnapshot(key);
    saveForm(key, { text: 'second' }, null, 'r2', null);
    assert.deepEqual(first, { form: { text: 'first' }, revision: 'r1', filesRevision: 'v1' });
    assert.notEqual(attachmentKey(key, 'v1'), attachmentKey(key, 'v2'));
    assert.notEqual(attachmentKey(key, 'v1'), attachmentKey(key, undefined));
    assert.equal(clearForm(key, null, first.revision), false);
    assert.deepEqual(formSnapshot(key), { form: { text: 'second' }, revision: 'r2', filesRevision: null });
    assert.equal(await readFormFiles(key, null), null);
  } finally { delete globalThis.localStorage; }
});

test('session drafts survive switching when browser storage is unavailable', () => {
  const key = formKey('me', 'p', 'custom');
  assert.equal(saveForm(key, { text: 'echo draft' }), false);
  assert.equal(formSnapshot(key).memoryOnly, true);
  assert.equal(readForm(key).text, 'echo draft');
  saveForm(key, null);
  assert.deepEqual(readForm(key), {});
});
