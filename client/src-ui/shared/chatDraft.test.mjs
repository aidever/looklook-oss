import test from 'node:test';
import assert from 'node:assert/strict';
import { createChatDraftStore } from './chatDraft.js';

function windows() {
  const values = new Map();
  const storage = {
    full: false,
    getItem: key => values.get(key) ?? null,
    setItem(key, value) {
      if (this.full) throw new Error('QuotaExceededError');
      values.set(key, value);
    },
    removeItem: key => values.delete(key),
  };
  return { a: createChatDraftStore(() => storage), b: createChatDraftStore(() => storage), storage };
}

test('storage recovery cannot overwrite a new draft or a later edit during confirmation', () => {
  const { a, b, storage } = windows();
  storage.full = true;
  const editor = a.open('copy');
  assert.equal(editor.save('local').kind, 'memory');
  storage.full = false;
  const other = b.open('copy');
  other.save('newer');
  const retry = a.open('copy');
  assert.equal(retry.notice.kind, 'conflict');
  assert.equal(retry.notice.saved.text, 'newer');
  assert.equal(retry.text, 'local');
  const warning = retry.save('local');
  assert.equal(warning.kind, 'conflict');
  assert.equal(b.open('copy').text, 'newer');
  other.save('edited again');
  assert.equal(retry.save('local', [], warning).kind, 'conflict');
  assert.equal(b.open('copy').text, 'edited again');
  assert.equal(retry.save('local', [], retry.notice).kind, 'saved');
  assert.equal(b.open('copy').text, 'local');
});

test('a stale pagehide or late receipt cannot restore a cleared draft or clear its replacement', () => {
  const { a, b } = windows();
  const editor = a.open('session');
  editor.save('question');
  const other = b.open('session');
  other.save('');
  editor.save('question');
  assert.equal(b.open('session').text, '');
  other.save('question');
  editor.save('');
  assert.equal(b.open('session').text, 'question');
  assert.equal(a.open('session').text, 'question');
});

test('a clear from another tab wins over fallback autosave and is visible to the editor', () => {
  const { a, b, storage } = windows();
  const editor = a.open('copy');
  editor.save('question');
  storage.full = true;
  editor.save('local edit');
  storage.full = false;
  b.open('copy').save('');
  const notice = editor.save('local edit');
  assert.equal(notice.kind, 'conflict');
  assert.equal(notice.saved.text, '');
  assert.equal(b.open('copy').text, '');
  assert.equal(editor.accept(notice).text, '');
  assert.equal(a.open('copy').text, '');
});

test('a failed branch draft recovers its skills, then clears from memory when deleted', () => {
  const { a, b, storage } = windows();
  storage.full = true;
  const skills = [{name:'review', source:'project_skill', identity:'test'}];
  a.open('copy').save('edit', skills);
  const copy = a.open('copy');
  assert.deepEqual(copy.skills, skills);
  storage.full = false;
  assert.equal(copy.save(copy.text, copy.skills).kind, 'saved');
  assert.deepEqual(b.open('copy').skills, skills);
  storage.full = true;
  copy.save('edit again');
  a.remove('copy');
  assert.equal(a.open('copy').text, '');
});

test('creating then clearing a draft does not revive an earlier unsaved version', () => {
  const { a, b, storage } = windows();
  const earlier = a.open('copy');
  storage.full = true;
  earlier.save('unsaved');
  storage.full = false;
  const other = b.open('copy');
  other.save('replacement');
  other.save('');
  assert.equal(earlier.save('unsaved').kind, 'conflict');
  assert.equal(b.open('copy').text, '');
});

test('a failed clear keeps its version until the browser can persist the removal', () => {
  const { a, b, storage } = windows();
  const earlier = a.open('copy');
  storage.full = true;
  earlier.save('unsaved');
  storage.full = false;
  const other = b.open('copy');
  other.save('replacement');
  storage.full = true;
  assert.equal(other.save('').kind, 'memory');
  assert.equal(b.open('copy').text, '');
  storage.full = false;
  assert.equal(earlier.save('unsaved').kind, 'conflict');
  assert.equal(other.save('').kind, 'saved');
  assert.equal(earlier.save('unsaved').kind, 'conflict');
  assert.equal(b.open('copy').text, '');
});
