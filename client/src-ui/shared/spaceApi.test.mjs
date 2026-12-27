import assert from 'node:assert/strict';
import test from 'node:test';

import { computeShowSwitcher, expandsAccess, mainSpaceLink, projectChoice, resolveSpaceBase, selectedSpace, spaceApi, teamGrants } from './spaceApi.js';
import { PERSONAL_SPACE, archiveSupported, artifactView, belongsToTeam, canPublish, publishArtifact } from './artifactFlow.js';

test('Next RTC uses the personal session, and only links to the same site’s team management', () => {
  assert.equal(resolveSpaceBase({ rtcMode: true, next: true }), '/_ll/web/space');
  assert.equal(resolveSpaceBase({ rtcMode: true, next: false }), '/_ll/web');
  assert.equal(resolveSpaceBase({ rtcMode: false, next: true, hostname: 'localhost' }), '/api/cloud');
  const site = new URL('https://me.looklook.test');
  const root = 'https://looklook.test';
  const org = { public_id: 'org_A', slug: 'renamed' };
  const team = { id: 'team_B' };
  assert.equal(mainSpaceLink(root, org, team, site), root + '/o/org_A/t/team_B');
  assert.equal(mainSpaceLink(root, null, null, site), root + '/o');
  for (const origin of ['http://looklook.test', 'https://elsewhere.test', root + ':9443', root + '/redirect', 'https://user@looklook.test']) {
    assert.equal(mainSpaceLink(origin, org, team, site), '');
  }
  assert.equal(mainSpaceLink(root, { id: '..' }, team, site), '');
  assert.equal(mainSpaceLink(root, org, { slug: 'team?other' }, site), '');
});

test('a personal site publication is a single operation with no blind retries or extra version calls', async () => {
  const draft = { org: 'org', teamId: 'team', title: '提案', kind: 'doc', content: '你好' };
  const capabilities = { private_work: true, console_publish: true, max_upload_bytes: 12, version_max_bytes: 120 };
  const ack = { id: 'a', visibility: 'private', version_id: 'v1', version: { id: 'v1', version_no: 1, status: 'published' } };
  const writes = [];
  const api = {
    base: PERSONAL_SPACE,
    async publishDocument(org, value) { writes.push([org, value]); return ack; },
    async uploadBlob(org, file, options) { writes.push([org, file, options]); return ack; },
  };
  const send = (opts) => publishArtifact(api, { ...draft, capabilities, ...opts }, () => true);
  for (const caps of [null, {}, { device_artifact_versions: true }, { console_publish: true }, { private_work: true, console_publish: 'yes' }]) {
    assert.equal((await send({ capabilities: caps })).failed, 'unsupported');
  }
  assert.equal((await send({ content: '大'.repeat(41) })).failed, 'textSize');
  assert.equal((await send({ file: { size: 13 } })).failed, 'size');
  assert.equal((await send({ file: { size: 0 } })).failed, 'empty');
  assert.equal(writes.length, 0);
  assert.deepEqual(await send({}), ack);
  const file = { name: '提案.html', size: 12 };
  assert.deepEqual(await send({ file }), ack);
  assert.deepEqual(writes, [
    ['org', { team_id: 'team', title: '提案', kind: 'doc', visibility: 'private', content: '你好' }],
    ['org', file, { teamId: 'team' }],
  ]);
  api.uploadBlob = async () => { writes.push('timeout'); throw new Error('connection lost'); };
  assert.equal((await send({ file })).failed, 'upload');
  assert.equal(writes.length, 3);
  api.publishDocument = async () => ({ id: 'a' });
  assert.equal((await send({})).failed, 'create');
});

test('personal upload sends bytes plus the team, download requires the exact published version', async (t) => {
  const file = new Blob(['<p/>'], { type: 'text/html' });
  const stub = t.mock.method(globalThis, 'fetch', async () => Response.json({ id: 'a' }, { status: 201 }));
  const name = 'index #1.html';
  const result = await spaceApi.uploadBlob('acme', file, { name, base: PERSONAL_SPACE, teamId: 't1' });
  assert.equal(result.id, 'a');
  assert.equal(stub.mock.callCount(), 1);
  const [url, options] = stub.mock.calls[0].arguments;
  assert.equal(url, '/_ll/web/space/orgs/acme/files?name=index+%231.html&team_id=t1&visibility=private');
  assert.equal(options.method, 'POST');
  assert.equal(options.headers['X-Looklook-Client'], '1');
  assert.equal(options.credentials, 'same-origin');
  assert.equal(options.body, file);
  const sha = 'b'.repeat(64);
  const href = (item) => spaceApi.blobUrl('acme', sha, name, PERSONAL_SPACE, item);
  assert.equal(href({ id: 'a', current_version_public_id: 'v1' }),
    '/_ll/web/space/orgs/acme/blobs/' + sha + '?artifact=a&version=v1');
  for (const item of [null, { id: 'a' }, { current_version_public_id: 'v1' }]) assert.equal(href(item), '');
});

test('a missing team or organization needs a new choice, including a single remaining team', () => {
  const team = { id: 't1', slug: 'east', is_default: true };
  const org = { id: 'o1', slug: 'design', teams: [team] };
  assert.equal(selectedSpace([org], {}).currentTeam, team);
  assert.equal(selectedSpace([org], { orgId: 'design', teamId: 'east' }).currentTeam, team);
  assert.equal(selectedSpace([org], { orgId: 'o1', teamId: 't1' }).currentTeam, team);
  for (const saved of [{ orgId: 'old' }, { orgId: 'o1', teamId: 't2' }]) {
    assert.equal(selectedSpace([org], saved).unavailable, true);
    assert.equal(selectedSpace([org], saved).currentTeam, null);
    assert.equal(selectedSpace([org], saved, false).currentTeam, team);
  }
  assert.equal(selectedSpace([org], { orgId: 'o1', mode: 'todos' }).unavailable, false);
  assert.equal(selectedSpace([], { orgId: 'o1' }).unavailable, false);
});

test('only a compatible signed gateway may start a device upload, even for an empty cabinet', async () => {
  const draft = { org: 'org', teamId: 'team', title: 'notes', kind: 'doc' };
  for (const capabilities of [undefined, {}, { device_artifact_versions: true }, { private_work: 'true', device_artifact_versions: true },
    { private_work: true, device_artifact_versions: false }, { private_work: true, device_artifact_versions: 'true' }]) {
    assert.equal(archiveSupported('/api/cloud', capabilities), false);
    const result = await publishArtifact({ base: '/api/cloud' }, { ...draft, capabilities }, () => true);
    assert.deepEqual(result, { failed: 'unsupported' });
  }
  for (const base of ['/api/web/v1', '/_ll/web', '/api/cloud']) {
    const capabilities = { private_work: true, device_artifact_versions: base === '/api/cloud' };
    const api = { base, publishDocument: async () => ({ id: 'art1', visibility: 'private' }) };
    const result = await publishArtifact(api, { ...draft, capabilities }, () => true);
    assert.equal(result.id, 'art1');
  }
});

test('size checks happen before creating a file or item and use the encoded version body', async () => {
  const capabilities = { private_work: true, device_artifact_versions: true, device_max_upload_bytes: 100, version_max_bytes: 190 };
  const draft = { org: 'org', teamId: 'team', title: 'notes', kind: 'doc', capabilities };
  const send = (fields) => publishArtifact({ base: '/api/cloud' }, { ...draft, ...fields }, () => true);
  assert.equal((await send({ file: { size: 101 } })).failed, 'size');
  assert.equal((await send({ file: { size: 0 } })).failed, 'empty');
  assert.equal((await send({ content: '甲'.repeat(45) })).failed, 'textSize');
  let payload;
  const api = {
    base: '/api/cloud',
    async publishDocument(_org, data) {
      payload = data;
      return { id: 'art', visibility: 'private', version_id: 'v1', version: { id: 'v1', version_no: 1, status: 'published' } };
    },
  };
  const content = 'x'.repeat(119) + '🧭标题';
  const ok = await publishArtifact(api, { ...draft, content, capabilities: { ...capabilities, version_max_bytes: 350 } }, () => true);
  assert.equal(ok.id, 'art');
  assert.equal(payload.content, content);
  assert.equal(payload.visibility, 'private');
});

test('archive rows use the selected team and publishing needs membership in that team', () => {
  const team = { id: 'team_1', numeric_id: '301', my_role: 'member' };
  for (const team_id of [301, '301', team.id]) assert.ok(belongsToTeam({ team_id }, team));
  for (const team_id of [302, undefined, null, 'team_2']) assert.ok(!belongsToTeam({ team_id }, team));
  for (const my_role of ['admin', 'member']) assert.ok(canPublish({ my_role }));
  for (const my_role of ['viewer', null, undefined]) assert.ok(!canPublish({ my_role }));
});

test('old list receipts require a matching version and never override the server or reconstruct a URL', () => {
  const receipt = { id: 'v1', numeric_id: '31', version_no: 1, preview_url: 'https://v-v1.example.test/' };
  const row = { kind: 'prototype', current_version_id: '31', meta: { blob_sha256: 'a'.repeat(64) } };
  assert.equal(artifactView(row, receipt).preview, receipt.preview_url);
  assert.equal(artifactView({ ...row, current_version_id: '33' }, receipt).preview, '');
  assert.equal(artifactView({ ...row, preview_url: null }, receipt).preview, '');
  assert.equal(artifactView({ ...row, current_version_id: null }, receipt).preview, '');
  assert.equal(artifactView(row).preview, '');
  const modern = { ...row, version_no: 2, current_version_public_id: 'v2', static_preview: true, preview_url: 'https://v-v2.example.test/' };
  assert.equal(artifactView(modern, receipt).preview, modern.preview_url);
  assert.equal(artifactView(modern, receipt).staticVersion, 'v2');
  for (const preview_url of ['javascript:alert(1)', 'data:text/html,test', 'https://a:b@example.test/', '/api/status']) {
    assert.equal(artifactView({ ...modern, preview_url }).preview, '');
  }
  const withheld = artifactView({ ...modern, current_version_public_id: null }, receipt);
  assert.equal(withheld.staticVersion, '');
  assert.equal(withheld.preview, '');
  assert.equal(withheld.sha, '');
});

test('a private submission has one request, and no retry after an uncertain, stale or conflicting receipt', async () => {
  const capabilities = { private_work: true, device_artifact_versions: true };
  const draft = { org: 'design', teamId: 'team_1', kind: 'prototype', title: 'trial', capabilities };
  for (const kind of ['text','file']) {
    for (const scenario of ['incomplete', 'version', 'visibility', 'account', 'offline', 'before', 'ok']) {
      let active = scenario !== 'before', count = 0;
      const submit = async () => {
        count++;
        if (scenario === 'account') active = false;
        if (scenario === 'offline') throw new Error('connection interrupted');
        if (scenario === 'incomplete') return { id: 'art_123', visibility: 'private' };
        return {
          id: 'art_123', visibility: scenario === 'visibility' ? 'team' : 'private',
          version_id: scenario === 'version' ? 'other' : 'v_456',
          version: { id: 'v_456', status: 'published', version_no: 1 },
        };
      };
      const api = { base: '/api/cloud', uploadBlob: submit, publishDocument: submit };
      const item = kind === 'text' ? { content: 'Body' } : { file: { name: 'trial.html', size: 31 } };
      const result = await publishArtifact(api, { ...draft, ...item }, () => active);
      assert.equal(count, scenario === 'before' ? 0 : 1, scenario);
      assert.equal(Boolean(result.failed), scenario !== 'ok', scenario);
    }
  }
});

test('new tasks are private unless a project was selected, and dispatch requires a queued computer receipt', async (t) => {
  const calls = [];
  let reply = { id: 't1', visibility: 'private' }, status = 201;
  t.mock.method(globalThis, 'fetch', async (_url, options) => {
    calls.push(JSON.parse(options.body));
    return Response.json(reply, { status });
  });
  const task = { team_id: 'dev', title: 'Review', project_id: undefined };
  assert.equal((await spaceApi.createTask('acme', task)).id, 't1');
  assert.equal(Object.hasOwn(calls[0], 'project_id'), false);
  reply = { id: 't2', visibility: 'team' };
  await assert.rejects(spaceApi.createTask('acme', task), { code: 'WORK_RESULT_UNKNOWN' });
  await spaceApi.createTask('acme', { ...task, project_id: 'p2' });
  assert.equal(calls[2].project_id, 'p2');
  reply = { id: 'r1', status: 'running' };
  await assert.rejects(spaceApi.dispatchTask('acme','t1'), { code: 'WORK_RESULT_UNKNOWN' });
  assert.equal(calls[3].require_device, true);
  reply = { id: 'r2', status: 'queued', device_public_id: 'pc2' };
  await assert.rejects(spaceApi.dispatchTask('acme', 't1', {device_id:'pc1'}), { code: 'WORK_RESULT_UNKNOWN' });
  await spaceApi.dispatchTask('acme', 't1', {device_id:'pc2'});
  status = 409;
  reply = { error: { code: 'CONFLICT', params: {reason: 'no_available_device'} } };
  await assert.rejects(spaceApi.dispatchTask('acme', 't1'), { code: 'WORK_NO_DEVICE' });
  assert.equal(calls.length, 7);
});

test('a team grant mirrors current server permissions and cannot turn stale UI data into access', () => {
  const grants = teamGrants([12, { team_id: '13', permission: 'edit' }, { team_id: 14, permission: 'write' },
    { team_id: '14', permission: 'read' }, { team_id: 'tm_old', permission: 'edit' }, 0, false, null, {}, 1.5]);
  assert.deepEqual(grants, [
    {team_id:'12',permission:'write'}, {team_id:'13',permission:'read'}, {team_id:'14',permission:'write'},
  ]);
  const before = {visibility:'team',shared_teams:grants};
  assert.equal(expandsAccess(before, 'private', []),false);
  assert.equal(expandsAccess(before, 'team', grants),false);
  assert.equal(expandsAccess(before, 'team', [{team_id:'12',permission:'read'}]),false);
  assert.equal(expandsAccess(before, 'team', [{team_id:'13',permission:'write'}]),true);
  assert.equal(expandsAccess(before, 'team', [{team_id:'17',permission:'read'}]),true);
  assert.equal(expandsAccess(before, 'org', []),true);
  assert.equal(expandsAccess({visibility:'private',shared_teams:[]}, 'team', []),true);
  assert.notEqual(projectChoice({id:'a',version:1}), projectChoice({id:'a',version:2}));
});

test('project access and task dispatch reject a changed version or a mismatched acknowledgement', async (t) => {
  let reply = {items:[{id:'pa',visibility:'team',shared_teams:[{team_id:22,permission:'read'}],version:4}]};
  let status = 200;
  const calls = [];
  t.mock.method(globalThis, 'fetch', async (url, init) => {
    calls.push({url,method:init.method,body:init.body && JSON.parse(init.body)});
    return Response.json(reply, {status});
  });
  const project = await spaceApi.getProjectAccess('acme','pa');
  assert.equal(project.version,4);
  assert.deepEqual(project.shared_teams,[{team_id:'22',permission:'read'}]);
  await assert.rejects(spaceApi.getProjectAccess('acme','pb'), {code:'WORK_CHANGED'});
  await assert.rejects(spaceApi.saveProjectAccess('acme','pa',{visibility:'org'}), {code:'WORK_CHANGED'});
  assert.equal(calls.length,2);
  reply = {ok:true,version:5};
  await spaceApi.saveProjectAccess('acme','pa',project);
  assert.equal(calls[2].body.version,4);
  reply = {task_pub:'ta',device_public_id:'pc2',name:'Machine'};
  await assert.rejects(spaceApi.taskTarget('acme','ta','pc1'), {code:'WORK_CHANGED'});
  assert.equal(calls[3].url,'/api/cloud/orgs/acme/tasks/ta/run-target?device_id=pc1');
  assert.equal(calls[3].method,'GET');
  assert.equal((await spaceApi.taskTarget('acme','ta')).name,'Machine');
  reply={id:'ra',task_pub:'tb',device_public_id:'pc2',status:'queued'};
  await assert.rejects(spaceApi.dispatchTask('acme','ta',{task_version:1,project_version:4,device_id:'pc2'}),{code:'WORK_RESULT_UNKNOWN'});
  reply={error:{code:'CONFLICT',params:{reason:'project_changed'}}};
  status=409;
  await assert.rejects(spaceApi.saveProjectAccess('acme','pa',project), {code:'WORK_CHANGED'});
  await assert.rejects(spaceApi.createTask('acme',{project_id:'pa',project_version:4,title:'review'}), {code:'WORK_CHANGED'});
});

test('device subscriptions only deliver invalidations, never a dispatched payload', (t) => {
  const previous = globalThis.EventSource;
  let stream;
  globalThis.EventSource = class {
    constructor(url) { this.url=url; stream=this; }
    close() { this.closed=true; }
  };
  t.after(()=>{ if (previous) globalThis.EventSource=previous; else delete globalThis.EventSource; });
  const seen=[];
  const off=spaceApi.subscribeEvents('acme', { teamId:'dev', onEvent:value=>seen.push(value) });
  assert.equal(stream.url,'/api/cloud/orgs/acme/changes?team_id=dev');
  stream.onmessage({data:'{"prompt":"hidden"}'});
  off();
  stream.onmessage({data:'{}'});
  assert.equal(stream.closed,true);
  assert.deepEqual(seen,[{}]);
});

test('resolveSpaceBase picks /_ll/web in rtcMode or remote user/org host', () => {
  assert.equal(resolveSpaceBase({ rtcMode: true, hostname: 'localhost' }), '/_ll/web');
  assert.equal(resolveSpaceBase({ rtcMode: false, hostname: 'org--acme.looklook.dev', pathname: '/' }), '/_ll/web');
  assert.equal(resolveSpaceBase({ rtcMode: false, hostname: 'u--alice.looklook.dev', pathname: '/' }), '/_ll/web');
});

test('resolveSpaceBase picks /api/web/v1 on main site and /api/cloud on local desktop', () => {
  assert.equal(resolveSpaceBase({ rtcMode: false, hostname: 'looklook.dev', pathname: '/o/acme/t/dev', csrf: 'tok' }), '/api/web/v1');
  assert.equal(resolveSpaceBase({ rtcMode: false, hostname: 'looklook.dev', pathname: '/home', csrf: 'tok' }), '/api/web/v1');
  assert.equal(resolveSpaceBase({ rtcMode: false, hostname: '127.0.0.1', pathname: '/', csrf: '' }), '/api/cloud');
  assert.equal(resolveSpaceBase({ rtcMode: false, hostname: 'localhost', pathname: '/space', csrf: '' }), '/api/cloud');
});

test('computeShowSwitcher hides chrome for solo 1-person 1-team space and expands on team growth', () => {
  assert.equal(computeShowSwitcher([]), false);
  assert.equal(
    computeShowSwitcher([{ slug: 'me', member_count: 1, shared_node_count: 0, teams: [{ slug: 'default' }] }]),
    false,
  );
  // 1 组织多团队 → 展开
  assert.equal(
    computeShowSwitcher([{ slug: 'me', member_count: 1, shared_node_count: 0, teams: [{ slug: 'a' }, { slug: 'b' }] }]),
    true,
  );
  // 1 组织多人 → 展开
  assert.equal(
    computeShowSwitcher([{ slug: 'acme', member_count: 2, shared_node_count: 0, teams: [{ slug: 'default' }] }]),
    true,
  );
  // 1 组织接入共享云机 → 展开
  assert.equal(
    computeShowSwitcher([{ slug: 'me', member_count: 1, shared_node_count: 1, teams: [{ slug: 'default' }] }]),
    true,
  );
  // 多组织 → 展开
  assert.equal(
    computeShowSwitcher([
      { slug: 'me', member_count: 1, shared_node_count: 0, teams: [{ slug: 'default' }] },
      { slug: 'acme', member_count: 1, shared_node_count: 0, teams: [{ slug: 'default' }] },
    ]),
    true,
  );
});

test('spaceApi.blobUrl encodes org, sha256 and optional download name', () => {
  const sha = 'a'.repeat(64);
  assert.equal(
    spaceApi.blobUrl('acme', sha, 'demo proto.html', '/api/web/v1'),
    `/api/web/v1/orgs/acme/blobs/${sha}?name=demo+proto.html`,
  );
  assert.equal(
    spaceApi.blobUrl('acme', sha, '', '/api/cloud'),
    `/api/cloud/orgs/acme/blobs/${sha}`,
  );
});

test('standalone artifacts start private, project scope is inherited and the first version is written once', async (t) => {
  const requests = [];
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    requests.push([url, JSON.parse(options.body)]);
    return Response.json({ id: 'art1', version_id: 'v1' }, { status: 201 });
  });
  await spaceApi.createArtifact('acme', { title: 'Notes', content: 'Draft' });
  await spaceApi.createArtifact('acme', { title: 'Team', project_id: 'p1', content: 'Shared' });
  assert.equal(requests.length, 2);
  assert.equal(requests[0][1].visibility, 'private');
  assert.equal(requests[0][1].content, 'Draft');
  assert.equal(requests[1][1].project_id, 'p1');
  assert.equal(Object.hasOwn(requests[1][1], 'visibility'), false);
});

test('a legacy server failing to save the first version does not report success', async (t) => {
  const calls = [];
  t.mock.method(globalThis, 'fetch', async (url) => {
    calls.push(url);
    if (url.endsWith('/versions')) return Response.json({ error: { code: 'FORBIDDEN' } }, { status: 403 });
    return Response.json({ id: 'art1' }, { status: 201 });
  });
  await assert.rejects(spaceApi.createArtifact('acme', { title: 'Notes', content: 'Draft' }), { code: 'FORBIDDEN' });
  assert.equal(calls.length, 2);
});

test('spaceApi.uploadBlob posts raw binary with Content-Type and client header', async () => {
  const origFetch = globalThis.fetch;
  let captured = null;
  globalThis.fetch = async (url, init) => {
    captured = { url, init };
    return new Response(JSON.stringify({ sha256: 'b'.repeat(64), size: 5, content_type: 'text/html' }), {
      status: 201,
      headers: { 'Content-Type': 'application/json' },
    });
  };
  try {
    const file = new Blob(['<p/>'], { type: 'text/html' });
    const out = await spaceApi.uploadBlob('acme', file, { name: 'index.html', base: '/_ll/web' });
    assert.equal(out.sha256, 'b'.repeat(64));
    assert.equal(captured.url, '/_ll/web/orgs/acme/blobs?name=index.html');
    assert.equal(captured.init.method, 'POST');
    assert.equal(captured.init.body, file);
    assert.equal(captured.init.headers['Content-Type'], 'text/html');
    assert.equal(captured.init.headers['X-Looklook-Client'], '1');
  } finally {
    globalThis.fetch = origFetch;
  }
});
