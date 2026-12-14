import assert from 'node:assert/strict';
import { test } from 'node:test';
import { codexWorkspaceState, projectLabel, sendActionKey } from './codexWorkspace.js';

test('connection loss cannot look like an idle or working model', () => {
  assert.equal(codexWorkspaceState({ phase: 'idle' }, { offline: true }), 'offline');
  assert.equal(codexWorkspaceState({ phase: 'running' }, { online: false }), 'connecting');
  assert.equal(codexWorkspaceState(null), 'connecting');
  assert.equal(codexWorkspaceState({ phase: 'detached', error: 'failed' }), 'disconnected');
});
test('quota, errors and questions take precedence over generic readiness', () => {
  assert.equal(codexWorkspaceState({ phase: 'idle', error: 'failed' }), 'error');
  assert.equal(codexWorkspaceState({ phase: 'idle', limit: { resume_at: 123 } }), 'limited');
  assert.equal(codexWorkspaceState({ phase: 'approval' }), 'attention');
  assert.equal(codexWorkspaceState({ phase: 'idle', loading: true }), 'loading');
  assert.equal(codexWorkspaceState({ phase: 'running' }), 'running');
  assert.equal(codexWorkspaceState({ phase: 'idle' }), 'ready');
});
test('button describes steering versus deferred delivery, including changed preference', () => {
  const running = { running: true, canLater: true };
  assert.equal(sendActionKey(running), 'chat.way_steer');
  assert.equal(sendActionKey({ ...running, queueFirst: true }), 'chat.way_later');
  assert.equal(sendActionKey({ ...running, waiting: true }), 'rlink.send_wait');
  assert.equal(sendActionKey({ running: true, canLater: false }), 'chat.way_queue');
  assert.equal(sendActionKey({ running: false, queueFirst: true }), 'chat.send');
});
test('project names support remote Windows and POSIX directories and roots', () => {
  for (const path of ['/home/me/project/', 'C:\\Users\\me\\project\\', '/project']) assert.equal(projectLabel(path), 'project');
  assert.equal(projectLabel('/'), '/');
  assert.equal(projectLabel('C:\\'), 'C:');
  assert.equal(projectLabel(null), '');
});
