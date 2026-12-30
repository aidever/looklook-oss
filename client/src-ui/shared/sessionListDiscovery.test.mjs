import test from 'node:test';
import { buildProjectEntries } from './projectEntries.js';
import assert from 'node:assert/strict';
import { canFoldSession, foldListRest, resumeBoundSession, stopThenCloseListTab, sessionQuery, sessionRank, rankListEntry, orderMatches, visitedSession, visibleFilterReset, focusSessions, focusWarmSources, recordSessionVisit } from './sessionListDiscovery.js';

test('literal Unicode tokens match visible and contextual fields without regexp or history fetch', () => {
  const row = { inst: { id: 'a', chat: { title: '修复 [ＦOO]' }, name: 'old', tool: 'codex' } };
  assert.equal(sessionQuery('  \t　 '), null);
  assert.equal(rankListEntry(sessionQuery('修复 [foo]'), row, {}, '', ''), 0);
  assert.equal(rankListEntry(sessionQuery('mac foo codex'), row, { workdir: '/repo/ttyd' }, 'Mac Mini', ''), 3);
  assert.equal(rankListEntry(sessionQuery('branch xyz'), row, {}, '', ''), null);
  assert.equal(rankListEntry(sessionQuery('feature/登录 latest'), { conv: { branch: 'feature/登录', last: 'latest log' } }, {}, '', ''), 3);
  assert.equal(rankListEntry(sessionQuery('repo released'), { conv: { workdir: '/tmp/released' } }, { name: 'repo' }, '', ''), 3);
  assert.equal(sessionRank(sessionQuery('a b'), 'b and a', []), 2);
});
test('exact hits win; offline cache and old timestamps are not priority signals', () => {
  const rows = [[3,999,false,'d'],[0,10,true,'out'],[0,1,false,'a'],[0,9,false,'b']].map(([rank,at,offline,key]) => ({rank,at,key,m:{key:'p',offline}}));
  assert.deepEqual(orderMatches(rows).map(r=>r.key), ['b','a','out','d']);
  assert.equal(rows[0].key, 'd');
});
test('match only actual session route shapes', () => {
  assert.equal(visitedSession('/s/abc?pane=chat'), 'abc');
  assert.equal(visitedSession('/t/123'), '123');
  for (const p of ['/', '/new', '/project?c=x', '/s/', '/t/id/settings']) assert.equal(visitedSession(p), null);

});

test('search and filter resets preserve temporarily unavailable device and member preferences', () => {
  const saved = { devFilter: ['desktop','server'], onlineOnly: true, by: 'teammate', status: 'all' };
  const single = { ...saved, multi: false, picked: [], by: '' }; // solo / one device
  assert.deepEqual(visibleFilterReset(single), {});
  assert.deepEqual({ ...saved, ...visibleFilterReset({ ...single, status: 'rest' }) }, saved);
  const back = { ...saved, multi: true, picked: ['desktop'], by: 'teammate' };
  assert.deepEqual(visibleFilterReset(back), { by: '', devFilter: ['server'], onlineOnly: false });
});


test('focus shelf orders genuine actionable signals, leaves idle out, and never promotes unavailable work', () => {
  const opts = { currentId: 'here', stateOf: i => i.state, atOf: i => i.at, available: i => !i.offline && !i.ssh, recentIds: ['here', 'gone', 'offline', 'old'] };
  const row = (id, state, at, rest = {}) => ({id, state, at, ...rest});
  const items = [row('idle','idle',200), row('done','done',104), row('job','working',110), row('failed','failed',4), row('here','attn',1),
    row('offline','attn',22,{offline:true}), row('ssh','attn',23,{ssh:true}), row('arch','attn',33,{archived_at:'y'}),
    row('a','attn',2), row('b','attn',2), row('bg','background',45), row('old','stopped',90), row('duplicate','unknown',1), row('a','attn',2)];
  const out = focusSessions(items,opts);
  assert.deepEqual(out.review.map(v=>v.inst.id), ['a','b','failed','done']);
  assert.deepEqual(out.working.map(v=>v.inst.id), ['job','bg']);
  assert.equal(out.recent.id, 'old');
  assert.equal(focusSessions([], opts).recent,null);
});
test('bounded recent IDs support immediate switch-back without resurrecting hidden sessions', () => {
  assert.deepEqual(recordSessionVisit('legacy', 'a'), ['a']);
  assert.deepEqual(recordSessionVisit(['b','c','a',null,42], 'a'), ['a','b','c']);
  assert.deepEqual(recordSessionVisit(Array.from({length:15}, (_,i)=>String(i)), 'first'), ['first','0','1','2','3','4','5','6']);
});

test('an old route with a reused ID does not resume a different resource or member', () => {
  const instance={id:'same', key:'member:B,host:B,created:2'};
  const opts={available:()=>true, stateOf:()=> 'idle',atOf:()=>0, recentKeyOf:i=>i.key};
  assert.equal(focusSessions([instance], {...opts,recentIds:['same','member:A,host:A,created:1']}).recent,null);
  assert.equal(focusSessions([instance], {...opts,recentIds:[instance.key]}).recent,instance);
});

test('warm reads only distinct candidate computers, recent first, and never scans all devices', () => {
  const queue={recent:{id:'one'}, review:[{inst:{id:'same'}},{inst:{id:'unknown'}},{inst:{id:'two'}}],
    working:[{inst:{id:'three'}},{inst:{id:'four'}}]};
  const devices={one:null,same:null,two:'linux',three:'windows',four:'never'};
  assert.deepEqual(focusWarmSources(queue, id=>devices[id]),[null,'linux','windows']);
  assert.deepEqual(focusWarmSources({recent:null,review:[],working:[]},()=>{throw Error('scanned')}),[]);
});

test('bulk fold only accepts positively stopped, quiet rows, never pending, paused, failed, unread, or unknown', () => {
  const stopped = {running:false,task_alive:false};
  assert.equal(canFoldSession(stopped), true);
  for (const patch of [{running:true},{running:undefined},{task_alive:null},{task_alive:true},{busy:true},{error:'START'},
    {chat:{board:'attn'}},{chat:{board:'ended'}},{chat:{pending:'approval'}},{chat:{phase:'running'}},
    {chat:{phase:'tui'}},{chat:{background:[{}]}},{archived_at:'yesterday'}]) assert.equal(canFoldSession({...stopped,...patch}), false);
});

function closeCase(options={}) {
  const row={id:'a',created_at:'birth',started_at:'run',running:true,task_alive:true}, target={id:'a',member:'m',device:'dev',scope:Symbol(),createdAt:'birth',row};
  const stopped={...row,running:false,task_alive:false};
  const events=[]; let now=target, reads=0;
  const revoke=()=>{now=null};
  const client={get:async (path)=>{events.push('GET '+path);++reads;
    if (reads===1) {if(options.onPre) now=options.onPre(target); return options.pre ?? row;}
    if(options.onAfter) now=options.onAfter(target); if(options.badAfter) throw Error('read timeout'); return options.after ?? stopped;},
    post:async path=>{events.push('POST '+path);if(options.badPost) throw Error('unknown outcome');if(options.revokeDuringPost) revoke(); return {}; }};
  const run=()=>stopThenCloseListTab(target, {current:()=>now,writable:i=>!!i&&!i.denied,confirm:async()=>{events.push('confirm');
    if(options.onConfirm)now=options.onConfirm(target);return options.ok!==false;},client,close:()=>events.push('close')});
  return {events,run};
}

test('stop and close requires one explicit confirmation, a matching active source and positive separate readback',async()=>{
  const x=closeCase();assert.equal(await x.run(),'closed');
  assert.deepEqual(x.events,['confirm','GET /instances/a','POST /instances/a/stop','GET /instances/a','close']);
});
test('stale confirmation never stops a replacement, other member/device, changed permissions or restarted run',async()=>{
  for(const f of [()=>null,t=>({...t,scope:Symbol()}),t=>({...t,member:'other'}),t=>({...t,device:'elsewhere'}),
    t=>({...t,row:{...t.row,created_at:'next'}}),t=>({...t,row:{...t.row,started_at:'next'}}),
    t=>({...t,row:{...t.row,denied:true}})]) {
    const x=closeCase({onConfirm:f});assert.equal(await x.run(),'changed');assert.deepEqual(x.events,['confirm']);
  }
  const x=closeCase({ok:false});assert.equal(await x.run(),'cancelled');assert.deepEqual(x.events,['confirm']);
  for(const z of [{pre:{id:'a',created_at:'new',running:true}},{pre:{id:'a',created_at:'birth',started_at:'run',running:true,denied:true}},{onPre:()=>null}]) {
    const v=closeCase(z);assert.equal(await v.run(),'changed');assert.deepEqual(v.events,['confirm','GET /instances/a']);
  }
});
test('a stop acknowledgment does not close a still-active, unknown, replaced, forbidden or revoked tab',async()=>{
  for(const z of [{after:{id:'a',created_at:'birth',running:true,task_alive:true}},
    {after:{id:'a',created_at:'birth',running:false,task_alive:null}},
    {after:{id:'a',created_at:'other',running:false,task_alive:false}},
    {after:{id:'a',created_at:'birth',running:false,task_alive:false,denied:true}},{onAfter:()=>null},{onAfter:t=>({...t,row:{...t.row,started_at:'restarted'}})},{revokeDuringPost:true}]) {
    const x=closeCase(z);assert.notEqual(await x.run(),'closed');assert.equal(x.events.filter(e=>e.startsWith('POST')).length,1);assert.ok(!x.events.includes('close'));
  }
  for(const z of [{badAfter:true},{badPost:true}]) {const x=closeCase(z);await assert.rejects(x.run());assert.equal(x.events.filter(e=>e.startsWith('POST')).length,1);assert.ok(!x.events.includes('close'));}
});

test('fold counts only actual visible instance rows, never an instance already represented by a transcript', () => {
  const same={id:'same',launch:'codex',running:false,task_alive:false}, quiet={...same,id:'quiet'};
  const conv={id:'c',instance_id:'same',agent:'codex'};
  const entries=buildProjectEntries({items:[same,quiet],persistent:true,total:1},[conv],{
    agents:['codex'],isActive:i=>i.running||i.task_alive,dedupeByConv:x=>x,sessionConv:()=>null,inputAt:()=>0});
  const fold=foldListRest(entries.rest,canFoldSession,true);
  assert.deepEqual([...fold.ids],['quiet']);assert.deepEqual(fold.rows.map(r=>r.kind),['conv']);assert.equal(entries.count-fold.ids.size,1);
  assert.deepEqual(foldListRest(entries.rest,canFoldSession,false).rows,entries.rest);
});

test('a bound chat reuses the original instance, including when a cached stop conflicts with a live directory', async () => {
  const stopped = { id: 'i', created_at: 'birth', running: false, task_alive: false };
  const running = { ...stopped, running: true, task_alive: true };
  const conv = { instance_id: 'i', running: true };
  const calls = [];
  const client = {
    get: async path => { calls.push('GET ' + path); return running; },
    post: async path => calls.push('POST ' + path),
  };
  const opts = { client, current: () => true, fresh: true };
  for (const inst of [undefined, stopped, running]) {
    const result = await resumeBoundSession(conv, { ...opts, inst });
    assert.deepEqual(result, { row: running, started: false });
  }
  assert.deepEqual(calls.splice(0), ['GET /instances/i', 'GET /instances/i']);
  client.get = async path => { calls.push('GET ' + path); return stopped; };
  const result = await resumeBoundSession({ ...conv, running: false }, { ...opts, inst: stopped, fresh: false });
  assert.equal(result.started, true);
  assert.deepEqual(calls, ['GET /instances/i', 'POST /instances/i/start']);
});

test('a delayed, replaced, archived or unreadable instance is never started on the strength of a history row', async () => {
  const inst = { id: 'i', created_at: 'birth', running: false, task_alive: false };
  const conv = { instance_id: 'i', running: false };
  const post = () => assert.fail('unexpected start');
  const check = (row, current = true) => resumeBoundSession(conv, {
    inst, fresh: false, current: () => current, client: { get: async () => row, post },
  });
  for (const row of [null, { ...inst, id: 'other' }, { ...inst, created_at: 'new' }, { ...inst, archived_at: 1 }, { ...inst, running: null }]) {
    assert.equal(await check(row), null);
  }
  assert.equal(await check(inst, false), null);
  await assert.rejects(check(Promise.reject(new Error('disconnected'))), /disconnected/);
});

test('recheck the connection and rights at the moment a queued start would be sent', async () => {
  const row = {id:'call',running:false,created_at:'then'};
  let online = true;
  const client = {
    get: async () => row,
    post: async (path, body, {canSend}) => {
      assert.equal(path,'/instances/call/start');
      assert.equal(canSend(),true);
      online = false;
      assert.equal(canSend(),false);
      throw Error('not sent');
    },
  };
  await assert.rejects(resumeBoundSession({instance_id:row.id},
    {fresh:false,client,current: value => value === row && online}),/not sent/);
});
