import assert from 'node:assert/strict';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { backDispatcher, edgeDismiss, inspectHistory } from '../shell/nativeNavigation.ts';
import { computers, computersScript, loginOrigin, selectedAddress } from '../shell/signIn.ts';
import { retryableLoad, retryDelay, statusOf } from '../shell/connectivity.ts';
import { backStep } from '../studio/back.js';
import { recoveryLoop, streamPolicy } from '../studio/reconnect.js';

test('login reads only a first-party device list and the selection is checked again',async()=>{
  const site='https://my-pc.looklook.dev';
  const row={name:'My\nPC',id:'pc_1',status:'active',online:true,remote_url:site+'/',client_version:'1.118.0',private:'hidden'};
  const win={};
  let count=0;
  const probe=(origin,path,top=win)=>runInNewContext(computersScript,{
    window:win, top, location:{origin,pathname:path},
    fetch:async(path,options)=>{
      count++;
      assert.equal(path,'/api/web/v1/devices');
      assert.equal(options.credentials,'same-origin');
      assert.equal(options.redirect,'error');
      return Response.json({items:[row,{...row,id:'old',status:'logged_out'}],secret:'ignore'});
    },
  });
  for(const args of [[site,'/devices'],[loginOrigin,'/login'],[loginOrigin,'/devices',{}]])
    assert.equal(await probe(...args),null);
  assert.equal(count,0);
  const list=computers(await probe(loginOrigin,'/devices'));
  assert.deepEqual(list,[{id:'pc_1',name:'MyPC',online:true,version:'1.118.0',site}]);
  assert.equal(selectedAddress(list,list[0]),site+'?d=pc_1');
  for(const replacement of [{online:false},{site:'https://another.looklook.dev'},{id:'pc2'}])
    assert.equal(selectedAddress([{...list[0],...replacement}],list[0]),'');
  for(const site of ['https://looklook.dev','https://org--team.looklook.dev','http://my.looklook.dev',
    'https://a.b.looklook.dev','https://abc.looklook.dev.evil.test','https://u@pc.looklook.dev','https://pc.looklook.dev/?ticket=1'])
    assert.equal(computers([{...list[0],site}]),null);
  assert.equal(computers([...list,...list]),null);
  assert.equal(computers([{...list[0],id:'a&ticket=payload'}]),null);
});

test('automatic boot retries are bounded, only on transport errors; failure notices are scoped',()=>{
  assert.equal(retryableLoad('load','net::ERR_INTERNET_DISCONNECTED'),true);
  assert.equal(retryableLoad('-1005'),true);
  assert.equal(retryableLoad('ERR_NSH_WEBVIEW_TERMINATED','',0),true);
  assert.equal(retryableLoad('ERR_NSH_WEBVIEW_TERMINATED','',1),false);
  assert.equal(retryableLoad('ERROR_CONNECT','',1),true);
  for(const code of ['ERR_ACCESS_DENIED','-11','load','403','-1200'])
    assert.equal(retryableLoad(code,'net::ERR_CERT_AUTHORITY_INVALID'),false);
  assert.deepEqual([0,1,2,3,4,5,50].map(retryDelay),[900,2300,5200,11000,22000,45000,45000]);
  assert.deepEqual([0,1,2,3,9,500].map(streamPolicy.retryMs),[400,800,1600,3200,30000,30000]);
  assert.equal(statusOf({network:'none',error:'load'}),'noNetwork');
  assert.equal(statusOf({network:'auth',slow:true}),'auth');
  assert.equal(statusOf({ready:true,slow:true}),'online');
  assert.equal(statusOf({network:'offline',cached:true}),'offline');
  assert.equal(statusOf({network:'online',cached:true}),'cached');
});

test('a back press resolves only once, and never against a replacement tab',async()=>{
  const back=backDispatcher(), calls=[];
  const late=Promise.withResolvers();
  const run=(fn,known=false)=>back.handle(fn,()=>true,()=>calls.push('back'),()=>calls.push('leave'),false,known);
  const pending=run(()=>late.promise);
  await run(()=>'root');
  back.invalidate();
  await run(()=>'back');
  late.resolve('root');
  await pending;
  assert.deepEqual(calls,['back']);
  back.invalidate();
  await run(()=>Promise.reject(Error('navigation')));
  back.invalidate();
  await run(()=>'root');
  assert.deepEqual(calls,['back','back','leave']);
});

test('the console history wins over stale native navigation and ignores cross-origin children',()=>{
  const location={origin:'https://fixture.invalid',pathname:'/'};
  const inner={location,history:{state:{llLayer:1}},navigation:{canGoBack:false}};
  const win={__llrtc:{proto:1}};
  const inspect=()=>runInNewContext(inspectHistory,{window:win,location,document:{
    getElementById(id){assert.equal(id,'frame');return {contentWindow:inner}},
  }});
  assert.equal(inspect(),'back');
  inner.history.state=null;
  assert.equal(inspect(),'root');
  inner.location={...location,origin:'https://other.invalid'};
  assert.equal(inspect(),'unknown');
  const actions=[];
  const state={history:{back:()=>actions.push('back')},navigation:{canGoBack:false}};
  const go=(path,layer=false)=>backStep(state,path,layer,()=>actions.push('up'));
  assert.equal(go('/'),true);
  assert.equal(go('/s/deep'),false);
  assert.equal(go('/',true),false);
  state.history.state={llDrawer:1};
  assert.equal(go('/s/deep'),false);
  assert.deepEqual(actions,['up','back','back']);
});

test('the iOS edge only dismisses the original native overlay for one horizontal gesture',()=>{
  let layer='reader', closed=0;
  const gesture=edgeDismiss(()=>layer,()=>closed++);
  const touch=(pageX,pageY=15,n=1)=>({pageX,pageY,touches:Array(n),identifier:1,timestamp:pageX});
  gesture.begin(touch(3));gesture.end(touch(112));
  gesture.begin(touch(55));gesture.end(touch(200));
  gesture.begin(touch(4));gesture.move(touch(30,130));gesture.end(touch(115));
  gesture.begin(touch(7));gesture.move(touch(32,20,2));gesture.end(touch(198));
  gesture.begin(touch(5));layer='drawer';gesture.end(touch(150));
  layer='panel';gesture.begin(touch(10));gesture.end(touch(210));
  assert.equal(closed,1);
});

function harness(){
  const win=new EventTarget(), doc=new EventTarget(), sent=[], handlers=new Map(), calls=[];
  let held=false, generation=0;
  const timers=new Map();
  Object.assign(win,{document:doc, navigator:{onLine:true,connection:new EventTarget()},
    top:{__llrtc:{
      refresh:id=>{calls.push(['refresh',id])},
      retry:id=>{calls.push(['retry',id])},
    }},
    setTimeout:(fn,ms)=>{const n=++generation;timers.set(n,{fn,ms});return n},
    clearTimeout:n=>timers.delete(n),
  });
  const channel={
    listen:(k,fn)=>{handlers.set(k,fn);return ()=>handlers.delete(k)},
    publish:(...args)=>sent.push(args),
  };
  const loop=recoveryLoop(win,channel,{blocked:()=>held});
  const active={device:'pc-1',scope:'A',session:'chat',read:()=>calls.push('read')};
  const chat={id:'chat',device:'pc-1',live:false,retry:()=>calls.push('chat')};
  const run=async()=>{
    const [n,next]=[...timers].sort((a,b)=>a[1].ms-b[1].ms)[0]||[];
    if(!next)return false;
    timers.delete(n);
    await next.fn();
    return true;
  };
  const resume=(v={})=>handlers.get('resume')?.({scope:active.scope,device:active.device,manual:true,...v});
  loop.active(active);
  return {win,doc,calls,active,chat,loop,run,timers,resume,sent,
    cover:v=>{held=v;doc.dispatchEvent(new Event('ll-cover'))}};
}

test('duplicate network callbacks coalesce and cannot retry a hidden or unrelated chat',async()=>{
  const {win,calls,chat,loop,run,timers,resume,sent,cover}=harness();
  loop.watch(chat);
  loop.watch({...chat,id:'other',retry:()=>calls.push('other')});
  await run();
  assert.deepEqual(sent.at(-1),['stream','lost']);
  resume({device:'pc-2'});resume({scope:'stale'});
  assert.equal(timers.size,0);
  win.navigator.onLine=false;
  win.dispatchEvent(new Event('offline'));
  resume();
  assert.equal(timers.size,0);
  win.navigator.onLine=true;
  win.dispatchEvent(new Event('online'));
  win.navigator.connection.dispatchEvent(new Event('change'));
  resume({manual:false,networkChanged:true});
  assert.equal(timers.size,1);
  await run();
  assert.deepEqual(calls,[['refresh','pc-1'],'chat','read']);
  cover(true);
  resume();
  assert.equal(timers.size,0);
  cover(false);
  loop.dispose();
  win.dispatchEvent(new Event('online'));
  resume();
  assert.equal(timers.size,0);
});

test('a late device probe cannot wake a different session or refresh an unscoped frame',async()=>{
  const {win,active,chat,calls,loop,run,resume}=harness();
  const pending=Promise.withResolvers();
  win.top.__llrtc.refresh=id=>{calls.push(id);return pending.promise};
  loop.watch(chat);
  resume();
  const probe=run();
  assert.deepEqual(calls,['pc-1']);
  loop.active({...active,scope:'B',device:'',session:''});
  pending.resolve();
  await probe;
  assert.deepEqual(calls,['pc-1']);
  resume({scope:'B',device:''});
  await run();
  assert.deepEqual(calls,['pc-1','read']);
  loop.dispose();
});

test('a healthy foreground return keeps the stream and a denied chat stays closed',async()=>{
  const {chat,loop,run,resume,calls}=harness();
  const stop=loop.watch({...chat,live:true});
  resume({manual:false,networkChanged:false});
  await run();
  assert.deepEqual(calls,['read']);
  stop();
  loop.watch({...chat,denied:true});
  resume();
  await run();
  assert.deepEqual(calls,['read',['refresh','pc-1'],'read']);
  loop.dispose();
});

test('pull to refresh probes the host of a shared computer and resolves without a reload',async()=>{
  const {win,active,loop,run,calls,timers}=harness();
  loop.active({...active,link:'owner',device:'shared'});
  win.navigator.connection.dispatchEvent(new Event('change'));
  assert.equal(timers.size,0);
  const pulled=loop.pull();
  await run();
  await pulled;
  assert.deepEqual(calls,[['refresh','owner'],'read']);
  const pending=loop.pull();
  loop.clear();
  await pending;
  assert.equal(timers.size,0);
  loop.dispose();
});
