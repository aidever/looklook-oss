import assert from 'node:assert/strict';
import test from 'node:test';

import { commandSeconds, elapsedTier, extractErrorPreview, extractExitCode, parseCommandSummary } from './commandSummary.js';

test('parseCommandSummary cleans heredoc and counts lines', () => {
  const raw = "cd looklook-client; cat >/tmp/ll-group-test.rs <<'EOF'\n#[tokio::test]\nasync fn offline() {}\nEOF\n";
  const res = parseCommandSummary(raw);
  assert.equal(res.summary, 'cd looklook-client; cat >/tmp/ll-group-test.rs');
  assert.equal(res.lineCount, 4);
  assert.equal(res.isMultiLine, true);
  assert.equal(res.isHeredoc, true);
});

test('parseCommandSummary handles single-line command', () => {
  const res = parseCommandSummary('git status -sb');
  assert.equal(res.summary, 'git status -sb');
  assert.equal(res.lineCount, 1);
  assert.equal(res.isMultiLine, false);
  assert.equal(res.isHeredoc, false);
});

test('parseCommandSummary handles empty input', () => {
  const res = parseCommandSummary('   \n  ');
  assert.equal(res.summary, '');
  assert.equal(res.lineCount, 0);
  assert.equal(res.isMultiLine, false);
});

test('elapsedTier classifies seconds into normal/mid/long', () => {
  assert.equal(elapsedTier(0), 'normal');
  assert.equal(elapsedTier(29), 'normal');
  assert.equal(elapsedTier(30), 'mid');
  assert.equal(elapsedTier(119), 'mid');
  assert.equal(elapsedTier(120), 'long');
  assert.equal(elapsedTier(281), 'long');
});

test('extractErrorPreview prefers error line over trailing noise', () => {
  const out = [
    'Compiling looklook-client v1.111.3',
    'error[E0308]: mismatched types in src/chat/codex_app.rs:412',
    'note: expected `String`, found `Option<String>`',
  ].join('\n');
  assert.equal(extractErrorPreview(out), 'error[E0308]: mismatched types in src/chat/codex_app.rs:412');
});

test('extractErrorPreview falls back to last non-empty line', () => {
  assert.equal(extractErrorPreview('line 1\nline 2\n\n'), 'line 2');
  assert.equal(extractErrorPreview(''), '');
});

test('extractExitCode reads extra or parses output text', () => {
  assert.equal(extractExitCode({ extra: { exit_code: 101 }, content: '' }), 101);
  assert.equal(extractExitCode({ extra: { exitCode: 2 }, content: '' }), 2);
  assert.equal(extractExitCode({ content: 'Command failed with exit code 127' }), 127);
  assert.equal(extractExitCode({ content: 'all good' }), null);
});

test('only the current command can trigger the long-running warning', () => {
  const status = { turn_started_ms: 1000, cmd_name: 'pwd', activity: 'pwd', cmd_started_ms: 3121000 };
  assert.equal(commandSeconds(status, 3123000), 2);
  assert.equal(elapsedTier(commandSeconds(status, 3240999)), 'mid');
  assert.equal(elapsedTier(commandSeconds(status, 3241000)), 'long');
  assert.equal(commandSeconds({ ...status, activity: 'ls' }, 3241000), 0);
  assert.equal(commandSeconds({ ...status, cmd_started_ms: null }, 3241000), 0);
  assert.equal(commandSeconds(status, 1000), 0);
});
