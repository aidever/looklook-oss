import test from 'node:test';
import assert from 'node:assert/strict';
import { operateProfile, viewerResolution } from '../../src-ui/shared/browserSession.js';

const profile = { id: 'notes', server: 'pc', status: 'running' };
function setup({initial = profile, latest = initial, caps = {}, servers = [{id:'pc',online:true}], reply} = {}) {
  const writes = [];
  const state = { profiles:[initial], servers, capabilities:{web_view:true,...caps} };
  const fresh = { ...state, profiles:latest ? [latest] : [] };
  let active = true;
  const operate = (action='view', options={}) => operateProfile({
    state, profile:initial, action, valid:()=>active, read:async()=>fresh,
    viewerRoot:()=>'/api/browser/peer/target',
    post:async(path, body)=>{
      writes.push({path,body});
      if (reply) return reply(path, fresh);
      return {session_id:'one', web_base:'/api/browser/profiles/notes/web/'};
    },
    ...options,
  });
  return { writes, operate, cancel:()=>{active=false} };
}

test('opening an active or starting browser never requests launch, even with stale stopped state',async()=>{
  for(const status of ['running','starting']) {
    for(const attach_running of [true,false]) {
      const latest={...profile,status,generation:4};
      const {writes,operate}=setup({initial:{...profile,status:'stopped'},latest,caps:{attach_running}});
      assert.equal((await operate()).session.webBase,'/api/browser/peer/target/profiles/notes/web/');
      assert.equal(writes.length,1);
      assert.equal(writes[0].body.expected_server,'pc');
      assert.equal(writes[0].body.expected_generation,4);
      assert.equal(writes[0].body.auto_start,false);
      assert.equal((await operate('start')).message,'浏览器已在运行');
      assert.equal(writes.length,1);
    }
  }
});

test('a stale selection, changed run, offline server, or old Windows window receives no write',async()=>{
  for(const opts of [
    {latest:null}, {latest:{...profile,server:'other'}}, {latest:{...profile,status:'stopped'}},
    {initial:{...profile,status:'stopped',server:''}},
    {latest:{...profile,status:'unknown'}}, {servers:[{id:'pc',online:false}]},
    {caps:{native_window:true}}, {caps:{web_view:false}},
  ]){
    const {writes,operate}=setup(opts);
    await assert.rejects(operate());
    assert.deepEqual(writes,[]);
  }
  for(const action of ['restart','stop']){
    const {writes,operate}=setup({initial:{...profile,generation:4},latest:{...profile,generation:5}});
    await assert.rejects(operate(action),/状态已变更/);
    assert.deepEqual(writes,[]);
  }
  const {writes,operate}=setup({caps:{native_window:true,attach_running:true},reply:()=>({native:true})});
  assert.match((await operate()).message,/Facet/);
  assert.equal(writes[0].body.auto_start,false);
});

test('only an explicitly stopped profile can start, and a legacy web viewer rechecks before attaching',async()=>{
  const initial={...profile,status:'stopped'};
  const old=setup({initial,reply:(path,fresh)=>{
    if(path.endsWith('/start')){fresh.profiles=[profile];return {ok:true}}
    return {session_id:'one'};
  }});
  assert.ok((await old.operate()).session);
  assert.deepEqual(old.writes.map(w=>[w.path.split('/').pop(),w.body.auto_start]),[['start',undefined],['web-session',false]]);
  const current=setup({initial,caps:{attach_running:true}});
  await current.operate();
  assert.deepEqual(current.writes.map(w=>[w.path.split('/').pop(),w.body.auto_start]),[['web-session',true]]);
  const failed=setup({initial});
  await assert.rejects(failed.operate(),/刷新核对/);
  assert.equal(failed.writes.length,1);
  const unbound=setup({initial});
  await assert.rejects(unbound.operate('view',{viewerRoot:()=>{throw Error('invalid route')}}),/invalid route/);
  assert.equal(unbound.writes.length,0);
});

test('a window leaving during a query, launch, or viewer response cannot continue the operation',async()=>{
  const a=setup();
  assert.equal(await a.operate('view',{read:()=>{a.cancel();return {}}}),undefined);
  assert.equal(a.writes.length,0);
  for(const status of ['stopped','running']){
    const b=setup({initial:{...profile,status},reply:()=>{b.cancel();return {session_id:'late'}}});
    assert.equal(await b.operate(),undefined);
    assert.equal(b.writes.length,1);
  }
  const c=setup({reply:()=>{throw Error('no receipt')}});
  await assert.rejects(c.operate(),/no receipt/);
  assert.equal(c.writes.length,1);
});

test('a viewer cannot override its designated origin or profile in a response',async()=>{
  for (const web_base of ['https://example.test/','//example.test/', '/api/browser/profiles/other/web/']) {
    const bad=setup({reply:()=>({session_id:'one',web_base})});
    await assert.rejects(bad.operate(),/不匹配/);
  }
});

test('portrait viewers use a bounded even size and desktop viewers retain the desktop resolution',()=>{
  assert.deepEqual(viewerResolution(1260,860), {width:1280,height:800});
  assert.deepEqual(viewerResolution(390,812), {width:720,height:1280});
  assert.deepEqual(viewerResolution(320,9999), {width:720,height:1280});
  assert.equal(viewerResolution(412,720).height%16,0);
});
