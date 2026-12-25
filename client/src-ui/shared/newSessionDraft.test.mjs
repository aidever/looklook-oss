import test from 'node:test';
import assert from 'node:assert/strict';
import { formKey, readForm, saveForm } from './newSessionDraft.js';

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
    saveForm(key, null, 'a');
    assert.deepEqual(readForm(key, 'a'), {});
    values.set(key, '{');
    assert.deepEqual(readForm(key), {});
  } finally {
    delete globalThis.localStorage;
  }
});

test('session drafts survive switching when browser storage is unavailable', () => {
  const key = formKey('me', 'p', 'custom');
  saveForm(key, { text: 'echo draft' });
  assert.equal(readForm(key).text, 'echo draft');
  saveForm(key, null);
  assert.deepEqual(readForm(key), {});
});
