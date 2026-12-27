import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer, request } from 'node:http';
import { randomBytes } from 'node:crypto';
import { createChannel } from '../studio/channel.js';
import { activePage, classicLocation, destinations, sessionRow } from '../studio/catalog.js';
import { localServer, fileFor, accepts } from '../scripts/serve.mjs';
import { consoleHost, consoleKey, consolePath, consoleHref } from '../../src-ui/shared/consoleHost.js';
import { classicPath, endpoint, parseEndpoint, emptyCatalog, validCatalog, matchRow } from '../shell/model.ts';
import { watchShellTouch } from '../shell/web-host.js';

test('touch guard follows only the original disappearing control, never a new tap or pinch',()=>{
  const target=new EventTarget();
  let underneath='DIV';
  target.ownerDocument={elementFromPoint:(x,y)=>{
    assert.deepEqual([x,y],[12,25]);
    return {tagName:underneath};
  }};
  const finger={identifier:7,target,clientX:12,clientY:25};
  const start=(touches=[finger])=>watchShellTouch({touches,changedTouches:[finger]});
  function end(type='touchend',point=finger){
    const e=Object.assign(new Event(type,{cancelable:true}),{touches:[],changedTouches:[point]});
    target.dispatchEvent(e);
    return e.defaultPrevented;
  }
  target.isConnected=true;
  start();
  assert.equal(end(),false);
  start();
  target.isConnected=false;
  assert.equal(end('touchend',{...finger,identifier:8}),false);
  assert.equal(end(),true);
  assert.equal(end(),false);
  start();
  assert.equal(end('touchcancel'),false);
  assert.equal(end(),false);
  start([finger,{...finger,identifier:8}]);
  assert.equal(end(),false);
  target.isConnected=true;
  start();
  underneath='IFRAME';
  assert.equal(end(),true);
});

test('classic remains an independent URL, storage and route namespace', () => {
  assert.equal(consoleHref('/s/abcdefgh'),'/s/abcdefgh');
  assert.equal(consoleKey('looklook.tabs'),'looklook.tabs');
  consoleHost.base = '/static/next/w';
  consoleHost.key = k => 'next.' + k;
  try {
    for(const path of [...Object.values(destinations), '/t/abcdefgh','/s/abcdefgh','/project?d=d1&w=folder','/s/doc/token','/o/org/tasks']) {
      assert.equal(consolePath(consoleHref(path)),path);
    }
    assert.equal(consoleHref('https://example.com'), 'https://example.com');
    assert.equal(consolePath('/static/next/workspace.html'),'/static/next/workspace.html');
    assert.notEqual(consoleKey('looklook.tabs'),'looklook.tabs');
  } finally { delete consoleHost.base; delete consoleHost.key; }
});

test('handoff selects an existing view without secrets, remote commands, or share links',()=>{
  const safe = (path,search='',hash='',device='')=>classicLocation({path,search,hash},device);
  assert.equal(safe('/s/abcd2345','?grant=secret&d=other','#send','dev-1'),'/s/abcd2345?d=dev-1');
  assert.equal(safe('/project','?w=%2Ftmp%2Fa&action=delete','','d_1'),'/project?w=%2Ftmp%2Fa&d=d_1');
  assert.equal(safe('/settings','?key=s','#providers'),'/settings#providers');
  assert.equal(safe('/browser','?view=workspace'),'/browser');
  assert.equal(safe('/space','?tab=artifacts&token=never&team=t1&preview=other','#action'),'/space?tab=artifacts');
  assert.equal(safe('/space','?tab=upload&action=post'),'/space');
  for(const value of ['/api/access','//outside.test','/\\example.test','/s/chat/share-secret','/s/doc/share-secret','/i/abcdefgh/','javascript:alert(1)','https://other.test','/static/next/w/','/unknown','/o/test/../x']) {
    assert.equal(safe(value),'/');
    assert.equal(classicPath(safe(value)),'/');
  }
  assert.equal(classicPath('/s/abcd2345?d=dev-1&code=never#/open'),'/s/abcd2345?d=dev-1');
  assert.equal(classicPath('/settings#account'),'/settings#account');
  assert.equal(classicPath('/browser?view=workspace'),'/browser');
  assert.equal(activePage('/s/run/secret'),'home');
});

test('native remembers just the selected origin, no userinfo, fragment or path',()=>{
  assert.equal(endpoint('example.test/'),'https://example.test');
  assert.equal(endpoint('https://example.test:7443/static/next/'),'https://example.test:7443');
  assert.equal(endpoint('http://127.0.0.1:1234'),'http://127.0.0.1:1234');
  for (const url of ['data:text/plain,hi','file:///tmp','javascript:abc','http://127.0.0.1.invalid:1234',
    'https://user:pass@example.test','https://example.test/s/token','https://example.test/?code=secret',
    'http://example.org','https://example.test#token','https://example.test/\\test']) assert.equal(endpoint(url),'',url);
});

test('RTC entry keeps only a single named computer, separate from the allowed origin',()=>{
  const entry={origin:'https://host.invalid',device:'pc-B',address:'https://host.invalid?d=pc-B'};
  for(const path of ['/next/', '/static/next/', '/static/next/w/', '/', ''])
    assert.deepEqual(parseEndpoint('host.invalid'+path+'?d=pc-B'),entry);
  for(const suffix of ['?d=','?d=pc&d=pc2','?d=pc&token=secret','?d=pc#secret','?d=../../','?at=/new','?__lldev=B','?direct=B','?d=%20','?d=a?key=secret'])
    assert.equal(parseEndpoint('host.invalid'+suffix),null);
});

test('no inaccessible rows, stale approval counts, or accidental cross-device results',()=>{
  const inst={id:'abcd2345',name:'test',running:true,chat:{pending:true},secret:'token'};
  const fields={device:'east',title:'研究测试',launch:'codex',project:'Demo',current:false,fresh:true,readable:true,offline:false,at:1};
  const row=sessionRow(inst,fields);
  assert.equal(row.phase,'attn');
  assert.equal(row.attention,true);
  assert.ok(!JSON.stringify(row).includes('token'));
  assert.equal(sessionRow(inst,{...fields,readable:false}),null);
  assert.equal(sessionRow({...inst,archived_at:'2026'},fields),null);
  assert.ok(!sessionRow(inst,{...fields,fresh:false}).attention);
  assert.ok(!sessionRow(inst,{...fields,offline:true}).attention);
  assert.ok(matchRow(row,'all','Demo 研究',true));
  assert.ok(!matchRow(row,'west','codex',false));
  const m=emptyCatalog(false);
  assert.ok(validCatalog(m));
  assert.ok(!validCatalog({...m,rows:[{}]}));
});

test('bridge replies only to its own window and origin after the per-page handshake',()=>{
  const sent=[],events={},received=[];
  const origin='https://example.test';
  const parent={location:{origin},postMessage:(value,to)=>{assert.equal(to,origin);sent.push(JSON.parse(value))}};
  const win={top:parent,parent,location:{origin},crypto,document:{documentElement:{classList:{add:()=>{}}}},
    addEventListener:(k,f)=>{events[k]=f},removeEventListener:k=>delete events[k],setInterval:()=>0,clearInterval:()=>{}};
  const c=createChannel(win);
  assert.equal(sent[0].kind,'hello');
  c.listen('intent',data=>received.push(data));
  c.publish('catalog',{name:'visible after handshake'});
  const send=(kind,extra={},overrides={})=>events.message({source:parent,origin,
    data:JSON.stringify({...sent[0],kind,payload:'open',challenge:'open',...extra}),...overrides});
  send('intent');
  send('connect',{}, {origin:'null'});
  send('connect',{}, {source:{}});
  send('connect',{id:'old-window'});
  assert.equal(sent.length,1);
  send('connect');
  assert.equal(sent[1].kind,'connected');
  assert.equal(sent[2].payload.name,'visible after handshake');
  send('intent',{id:'stale'});
  send('intent',{challenge:'invalid'});
  send('intent',{}, {origin:'https://elsewhere.test'});
  send('intent',{}, {source:{}});
  send('intent',{}, {data:'not-json'});
  send('intent',{}, {data:'x'.repeat(12000)});
  send('send');
  assert.deepEqual(received,[]);
  send('intent');
  assert.deepEqual(received,['open']);
  events.pagehide({persisted:false});
  assert.equal(events.message,undefined);
});

test('standalone trial host only accepts loopback with its exact Host and Origin',()=>{
  const port=17321, host='127.0.0.1:'+port;
  const req={socket:{remoteAddress:'127.0.0.1'},headers:{host},url:'/api/status',method:'GET'};
  assert.ok(accepts(req,port));
  for(const extra of [{host:'localhost:1234'},{origin:'https://example.test'},{origin:'null'},{'x-real-ip':'10.0.0.1'},{'x-forwarded-for':'127.0.0.1'}, {'sec-fetch-site':'cross-site'}]) {
    assert.ok(!accepts({...req,headers:{host,...extra}},port));
  }
  assert.ok(!accepts({...req,socket:{remoteAddress:'10.0.0.1'}},port));
  for(const url of ['http://other/','//other','/\\elsewhere']) assert.ok(!accepts({...req,url},port));
  assert.equal(fileFor('/static/next/w/t/abcd2345'),'workspace.html');
  for (const p of ['../a','./a','//a','%2ea','dir/../../a','.secret']) assert.equal(fileFor('/static/next/'+p),false);
  assert.equal(fileFor('/static/next/'),'index.html');
  assert.equal(fileFor('/assets/main.js'),null);
});

test('trial host streams without replay or changing authority or authorization markers',async t=>{
  const calls=[];
  const backend=createServer((req,res)=>{
    calls.push({url:req.url,host:req.headers.host,origin:req.headers.origin,actor:req.headers['x-looklook-client']});
    if (req.url==='/api/uncertain') {req.socket.destroy();return}
    req.pipe(res);
  });
  backend.listen(0,'127.0.0.1');await once(backend,'listening');
  const server=localServer({upstream:backend.address().port});
  server.listen(0,'127.0.0.1');await once(server,'listening');
  t.after(()=>{server.close();backend.close()});
  const host='127.0.0.1:'+server.address().port, origin='http://'+host;
  const body=randomBytes(75000);
  const headers={'x-looklook-client':'1',origin};
  const response=await fetch(origin+'/api/echo',{method:'POST',headers,body});
  assert.deepEqual(Buffer.from(await response.arrayBuffer()),body);
  assert.deepEqual(calls[0],{url:'/api/echo',host,origin,actor:'1'});
  assert.equal((await fetch(origin+'/api/uncertain',{method:'POST',headers,body:'x'})).status,502);
  assert.equal(calls.length,2);
  assert.equal((await fetch(origin+'/static/next/missing.wasm')).status,404);
  const old=await fetch(origin+'/s/abcdefgh',{redirect:'manual'});
  assert.equal(old.headers.get('location'),'http://127.0.0.1:'+backend.address().port+'/s/abcdefgh');
  assert.equal(calls.length,2);
});

test('handoff keeps the active project, docs and file browser path on the original device',()=>{
  assert.equal(classicLocation({path:'/docs',search:'?d=pc1&w=%2Fa&there=secret'},'pc2'),'/docs?w=%2Fa&d=pc1');
  assert.equal(classicLocation({path:'/files',search:'?path=%2Fwork%2Fdemo&edit=1'},'pc2'),'/files?path=%2Fwork%2Fdemo&d=pc2');
  assert.equal(classicLocation({path:'/files',search:'?path=bad%00'},'pc2'),'/files?d=pc2');
  assert.equal(classicLocation({path:'/files',search:''},'pc2','/team/demo'),'/files?path=%2Fteam%2Fdemo&d=pc2');
  assert.equal(classicLocation({path:'/files',search:'?path='},'pc2','/team/demo'),'/files?path=&d=pc2');
});
