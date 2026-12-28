import test from 'node:test';
import assert from 'node:assert/strict';
import { actorFrom, sessionScope, recoveryStore, unknownReceipt } from '../studio/recovery.js';
import { changeRange, timeline } from '../studio/timeline.js';
import { classicLocation } from '../studio/catalog.js';

class Storage {
  data=new Map();
  get length(){return this.data.size}
  key(i){return Array.from(this.data.keys())[i]}
  getItem(k){return this.data.get(k)??null}
  setItem(k,v){this.data.set(k,v)}
  removeItem(k){this.data.delete(k)}
}
const account=actorFrom({role:'member',user_id:'user',team_id:'A',org_id:'org'}).nextAccount;
const row={id:'abcdefgh',created_at:'2026-12-24'};
const scope=sessionScope(account,'pc',row);

test('attachment and quotation receipts block an empty resend after a lost acknowledgement',()=>{
  for(const quote of [false,true]){
    const storage=new Storage();
    const store=recoveryStore({storage});
    const receipt=store.open(scope).sending('x','',quote?[]:[{name:'a.png'}],[],quote);
    receipt.fail({code:'CHAT_RECEIPT_UNKNOWN',status:504});
    assert.equal(!!store.list(scope)[0].quoted,quote);
    assert.equal(recoveryStore({storage}).open(scope).blocked(''),true);
    assert.equal(store.open(scope).blocked('different'),false);
    receipt.finish({delivered:true});
    assert.equal(store.open(scope).blocked(''),false);
  }
  assert.equal(unknownReceipt({status:504,code:'REQUEST_NOT_SENT'}),false);
});

test('a returned copy can prefill only an empty draft without any pending receipt',()=>{
  const storage=new Storage();
  const a=recoveryStore({storage});
  const b=recoveryStore({storage});
  assert.equal(a.prefill('', 'never'),false);
  assert.equal(a.prefill(scope,'first question'),true);
  const opened=b.open(scope);
  assert.equal(opened.initial.text,'first question');
  opened.save('edited in B');
  assert.equal(a.prefill(scope,'first question'),false);
  assert.equal(b.open(scope).initial.text,'edited in B');
  opened.save('',[{name:'original skill'}]);
  assert.equal(a.prefill(scope,'first question'),false);
  assert.equal(b.open(scope).initial.skills[0].name,'original skill');
  opened.save('');
  const pending=b.receipt(scope,'still-checking','unknown','typed');
  assert.equal(a.prefill(scope,'first question'),false);
  assert.equal(b.open(scope).initial.text,'');
  pending.discard();
  assert.equal(a.prefill(scope,'first question'),true);
});

test('current and legacy identities do not grant implicit administrator rights',()=>{
  assert.equal(actorFrom({user_id:'x',org_id:'tenant',role:'viewer'}).actor.role,'viewer');
  assert.equal(actorFrom({member:{id:'owner',role:'admin'}}).actor.id,'owner');
  assert.equal(actorFrom({user_id:'x',role:'member',actor:{id:'owner',role:'admin'}}).actor.id,'x');
  assert.equal(actorFrom({user_id:'x'}),null);
  assert.equal(actorFrom({}),null);
  assert.equal(sessionScope('', 'pc',row),'');
  assert.equal(sessionScope(account, '',row),'');
  assert.notEqual(sessionScope(account,'pc',row),sessionScope(account,'pc',{...row,created_at:'later'}));
  for(const extra of [{user_id:'y'},{org_id:'another'},{team_id:'B'}]) {
    assert.notEqual(actorFrom({role:'member',user_id:'user',team_id:'A',org_id:'org',...extra}).nextAccount,account);
  }
});

test('the seven-day sweep covers Next new-session attachments and leaves other clients alone',()=>{
  const storage=new Storage();
  const form='looklook.new-form:';
  const next='looklook.next.'+form;
  const old=JSON.stringify({filesRevision:'r1',at:Date.now()-8*86400000});
  storage.setItem(next+'expired',old);
  storage.setItem(next+'recent',JSON.stringify({filesRevision:'r2',at:Date.now()}));
  storage.setItem(form+'classic',old);
  recoveryStore({storage}).sweep();
  assert.equal(storage.getItem(next+'expired'),null);
  assert.ok(storage.getItem(next+'recent'));
  assert.equal(storage.getItem(form+'classic'),old);
});

test('a project stays on the device named by its route, even under a different selection',()=>{
  const loc=search=>classicLocation({path:'/project',search},'global');
  assert.equal(loc('?w=%2Fhome%2Fa&d=pc-2&tab=memory&secret=x'),'/project?w=%2Fhome%2Fa&d=pc-2&tab=memory');
  assert.equal(loc('?d=&w=same'),'/project?w=same');
  assert.equal(loc('?d=bad%2Fid&w=abc'),'/');
});

test('an uncertain receipt survives reload, stays separate from newer work and never replays',()=>{
  const storage=new Storage();
  const store=recoveryStore({storage});
  const draft=store.open(scope);
  draft.save('request');
  const ticket=draft.sending('client-1','request',[{file:{name:'/folder/a.txt',data:'not-for-storage'}}]);
  ticket.fail({code:'CHAT_RECEIPT_UNKNOWN',status:502});
  draft.save('new draft');
  const after=recoveryStore({storage});
  assert.ok(after.open(scope).blocked(' request '));
  assert.ok(!after.open(scope).blocked('different text'));
  assert.equal(after.open(scope).initial.text,'new draft');
  assert.equal(after.list(scope)[0].kind,'unknown');
  assert.deepEqual(after.list(scope)[0].files,['a.txt']);
  assert.equal(after.list(sessionScope(account,'pc-2',row)).length,0);
  assert.equal(after.list(sessionScope('other','pc',row)).length,0);
  assert.ok(!JSON.stringify([...storage.data]).includes('not-for-storage'));
  ticket.finish({delivered:true});
  assert.equal(after.list(scope).length,0);
  assert.equal(after.open(scope).initial.text,'new draft');
});

test('dismissing a backup in another window cannot re-enable retry after a lost acknowledgement',()=>{
  const storage=new Storage();
  const a=recoveryStore({storage});
  const b=recoveryStore({storage});
  const first=a.receipt(scope,'start','waiting','a',[],true);
  b.discard(first.key);
  first.start();
  assert.equal(first.uncertain,true);
  first.fail({status:500,code:'INTERNAL'});
  assert.equal(first.uncertain,true);
  assert.deepEqual(a.list(scope),[]);
  assert.deepEqual(b.list(scope),[]);
});

test('stale unmounts and a delayed acknowledgement cannot erase a different window’s draft',()=>{
  const storage=new Storage();
  const store=recoveryStore({storage});
  const a=store.open(scope);
  const idleTab=store.open(scope);
  a.save('x');
  const ticket=a.sending('id','x',[]);
  const b=store.open(scope);
  b.save('x');
  ticket.finish({delivered:true});
  a.save('');
  idleTab.save('');
  assert.equal(store.open(scope).initial.text,'x');
  idleTab.save('parallel');
  assert.equal(store.list(scope)[0].text,'parallel');
  assert.equal(store.open(scope).initial.text,'x');
});

test('waiting, sending, confirmation, interrupted and rejected first inputs stay distinguishable',()=>{
  const storage=new Storage();
  const store=recoveryStore({storage});
  assert.equal(store.receipt(scope,'model','waiting','',[],true),undefined);
  const first=store.receipt(scope,'first','waiting','hello',[],true);
  assert.equal(store.list(scope)[0].kind,'waiting');
  first.start();
  assert.equal(recoveryStore({storage}).list(scope)[0].kind,'pending');
  first.fail({name:'AbortError'});
  first.drop();
  assert.ok(first.uncertain);
  assert.equal(store.list(scope)[0].kind,'unknown');
  first.finish({send_now:'unconfirmed'});
  assert.equal(store.list(scope)[0].kind,'unknown');
  first.finish({delivered:false});
  assert.equal(store.list(scope)[0].kind,'unsent');
  first.drop();
  assert.equal(store.list(scope).length,0);
  assert.ok(unknownReceipt({status:503}));
  assert.ok(!unknownReceipt({status:403,code:'FORBIDDEN'}));
});

test('private browsing stays usable, records expire without touching classic preferences',()=>{
  const store=recoveryStore();
  const draft=store.open(scope);
  draft.save('text');
  assert.equal(store.open(scope).initial.text,'text');
  draft.sending('c','text',[]);
  assert.equal(store.list(scope)[0].volatile,true);
  const storage=new Storage();
  storage.setItem('looklook.chat-draft.'+row.id, 'classic');
  storage.setItem('looklook.next.receipt.old','{"text":"past","at":123}');
  recoveryStore({storage}).sweep();
  assert.deepEqual([...storage.data.values()],['classic']);
});

test('reader keeps image-only questions and joins empty tool runs with the next reply',()=>{
  const run={k:'assistant',blocks:[{t:'tool_use',input:{url:'private'}}]};
  const result=timeline([{k:'user',images:2},run,run,{k:'assistant',blocks:[{t:'text',text:'complete'}]}],null);
  assert.equal(result.rows.length,2);
  assert.equal(result.rows[0].images,2);
  assert.equal(result.rows[1].text,'complete');
  assert.equal(result.rows[1].tools,2);
  assert.ok(!JSON.stringify(result).includes('private'));
});

test('reader omits raw command arguments and reasoning and reports truncation',()=>{
  const items=[
    {k:'user',key:'a',text:'hi'},
    {k:'assistant',key:'b',blocks:[{t:'thinking',text:'private'},{t:'tool_use',input:{command:'secret'}},{t:'text',text:'answer'}]},
  ];
  const result=timeline(items,null);
  assert.deepEqual(result.rows.map(r=>r.text),['hi','answer']);
  assert.equal(result.rows[1].tools,1);
  assert.equal(timeline(items,null,6).capped,true);
  for(const [a,b] of [['中文内容','中🚀文内容'],['abc',''],['','abc'],['😀🫶','😁🫶'],['abc\nx','abc\ny']]){
    const change=changeRange(a,b);
    assert.equal(a.slice(0,change.from)+change.insert+a.slice(change.to),b);
  }
  assert.equal(changeRange('a','a'),null);
})
