import test from 'node:test';
import {once} from 'node:events';
import {brotliCompressSync,brotliDecompressSync,gzipSync,gunzipSync} from 'node:zlib';
import {createServer,request} from 'node:http';
import {mkdtemp,mkdir,readFile,writeFile,rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import assert from 'node:assert/strict';
import {localServer} from '../scripts/serve.mjs';
import {deviceGuard,pinViewer} from '../scripts/devices.mjs';
import {profile,upstream,probe,sameTrial} from '../scripts/trial.mjs';
import {pairing} from '../scripts/pairing.mjs';
import {workspacePreloads} from '../scripts/workspace-preloads.mjs';
import {installRtcRealm} from '../scripts/rtc-realm.mjs';
import {webEntry} from '../scripts/web-entry.mjs';

const ip='127.0.0.1';
test('NSH boot link has no blocking scripts or stylesheets and all WASM parts share the gateway alphabet',async t=>{
  const dir=await mkdtemp(join(tmpdir(),'next-web-'));
  t.after(()=>rm(dir,{recursive:true,force:true}));
  const runtime='browser.0123456789';
  await mkdir(join(dir,runtime));
  const prefetch='nsh-prefetch.0123456789.js', style='nsh-page.0123456789.css';
  const part='nsh-diff~editor.0123456789.wasm';
  const target=part.replace('~','_');
  const original='<head><script src="/static/next/'+prefetch+'"></script>'+
    '<link rel="stylesheet" href="/static/next/'+style+'"></head><body>'+
    '<script type="application/json">{"file":"/static/next/'+part+'"}</script></body>';
  await writeFile(join(dir,'index.html'),original);
  for(const name of ['runtime.js','page.js','rewrite.js'])await writeFile(join(dir,runtime,name),'');
  for(const name of [style,'host.0123456789.js',prefetch])await writeFile(join(dir,name),'');
  for(const suffix of ['','.br','.gz'])await writeFile(join(dir,part+suffix),'wasm'+suffix);
  const out=await webEntry(dir,'#classic-exit { color: black; }');
  assert.ok(out.includes('<script defer src="/static/next/'+prefetch+'">'));
  assert.equal((out.match(/rel="modulepreload"/g)||[]).length,4);
  assert.ok(out.includes('<style>') && out.includes('#classic-exit'));
  assert.ok(!out.includes('rel="stylesheet"') && !out.includes('~') && out.includes('/static/next/'+target));
  for(const suffix of ['','.br','.gz'])assert.equal(await readFile(join(dir,target+suffix),'utf8'),'wasm'+suffix);
  await assert.rejects(webEntry(dir,'</style><script>'),/standalone startup CSS/);
});
test('a trial on an older gateway can refresh team data without opening the device stream',()=>{
  const guard=deviceGuard(()=>assert.fail('team reads must not use the computer picker'));
  for(const route of ['orgs/a/changes?team_id=dev','orgs/a/files?name=page.html','orgs/a/tasks']){
    assert.equal(guard('/api/cloud/'+route,{}),true);
  }
  for(const route of ['stream/orgs/a/events','orgs/a/events?team_id=b','orgs/a/pending-runs','orgs/a/%70ending-runs','/stream']){
    assert.equal(guard('/api/cloud/'+route,{}),false);
  }
});
test('RTC frame adapter is restricted to one known NSH runtime and updates both wire formats',async t=>{
  const dir=await mkdtemp(join(tmpdir(),'next-realm-'));
  t.after(()=>rm(dir,{recursive:true,force:true}));
  await assert.rejects(installRtcRealm(dir),/one NSH/);
  const browser=join(dir,'browser.abcd123456');
  await mkdir(browser);
  const file=join(browser,'runtime.js');
  const hook='(document.body??document.documentElement).append(x);let f=x.contentWindow,h;';
  for(const unknown of ['different',hook.repeat(2)]){
    await writeFile(file,unknown);
    await assert.rejects(installRtcRealm(dir),/Unsupported NSH/);
    assert.equal(await readFile(file,'utf8'),unknown);
  }
  await writeFile(file,hook);
  await writeFile(file+'.br',brotliCompressSync(hook));
  await writeFile(file+'.gz',gzipSync(hook));
  await installRtcRealm(dir);
  const bytes=await readFile(file);
  assert.match(bytes.toString(),/looklook-next-realm/);
  assert.deepEqual(gunzipSync(await readFile(file+'.gz')),bytes);
  assert.deepEqual(brotliDecompressSync(await readFile(file+'.br')),bytes);
  const page=await readFile(join(dir,'realm.html'),'utf8');
  assert.match(page,/connect-src 'self'/);
  assert.match(page,/no-referrer/);
  assert.doesNotMatch(page,/<(?:script|iframe|base)\b/i);
  await assert.rejects(installRtcRealm(dir),/Unsupported NSH/);
});
async function bind(server,t){
  server.listen(0,ip);
  await once(server,'listening');
  t.after(()=>server.close());
  return 'http://'+ip+':'+server.address().port;
}
test('trial reads only an unambiguous local endpoint or an explicit port',async t=>{
  assert.equal(profile({APPDATA:'/Profile'},'win32','/User'),'/Profile/looklook');
  assert.equal(profile({},'darwin','/User'),'/User/Library/Application Support/looklook');
  assert.equal(profile({},'linux','/User'),'/User/.local/share/looklook');
  const home=await mkdtemp(join(tmpdir(),'next-launch-'));
  t.after(()=>rm(home,{force:true,recursive:true}));
  const env={LOOKLOOK_HOME:home};
  await mkdir(join(home,'run'));
  assert.equal(await upstream(env),1234);
  const set=text=>writeFile(join(home,'run','endpoint'),text);
  await set('127.0.0.1:3769');
  assert.equal(await upstream(env),3769);
  assert.equal(await upstream({...env,LOOKLOOK_PORT:'3999'}),3999);
  for (const bad of ['192.168.1.42:80','other.example:80','https://site','127.0.0.1:70000','127.0.0.1:33?ticket=x']){
    await set(bad);
    await assert.rejects(()=>upstream(env));
  }
});

test('workspace preload warms the boot path without evaluating scripts or loading tools',()=>{
  const css=(name,fileName)=>({type:'asset',names:[name],fileName});
  const chunk=(fileName,imports=[],dynamicImports=[],styles=[])=>({
    type:'chunk',fileName,imports,dynamicImports,viteMetadata:{importedCss:new Set(styles)},
  });
  const links=workspacePreloads([
    {...chunk('chunks/entry.js',[],['chunks/nav.js','chunks/main.js']),isEntry:true},
    chunk('chunks/nav.js',['chunks/ui.js'],['chunks/pdf.js']),
    chunk('chunks/ui.js',['chunks/nav.js']),
    chunk('chunks/main.js',['chunks/ui.js','chunks/entry.js'],[],['chunks/main.css']),
    css('main.css','chunks/main.css'),css('studio.css','chunks/studio-hash.css'),
    chunk('chunks/pdf.js',[],[],['chunks/pdf.css']),css('pdf.css','chunks/pdf.css'),
  ]);
  assert.equal(links.match(/modulepreload/g).length,3);
  assert.equal(links.match(/as="style"/g).length,2);
  assert.equal(links.match(/chunks\/ui\.js/g).length,1);
  assert.match(links,/href="\/static\/next\/chunks\/main\.css"/);
  assert.doesNotMatch(links,/entry\.js|pdf|<script|stylesheet/);
});

test('ordinary HTTP serves compressed assets with their original type and respects explicit encoding preferences',async t=>{
  const dir=await mkdtemp(join(tmpdir(),'next-encoding-'));
  t.after(()=>rm(dir,{recursive:true,force:true}));
  const js='export default "worker";'.repeat(500);
  const gzip=gzipSync(js);
  await writeFile(join(dir,'worker.mjs'),js);
  await writeFile(join(dir,'worker.mjs.gz'),gzip);
  const url=await bind(localServer({dir,upstream:9}),t)+'/static/next/worker.mjs';
  for(const [encoding,on] of [['br, GZIP;q=0.85',true],['gzip',true],['identity',false],['gzip;q=0, br',false],['x-gzip',false],['gzip;q=1.5',false]]){
    const res=await fetch(url,{headers:{'accept-encoding':encoding}});
    assert.equal(res.headers.get('content-type'),'text/javascript');
    assert.equal(res.headers.get('vary'),'Accept-Encoding');
    assert.equal(res.headers.get('content-encoding'),on?'gzip':null);
    assert.equal(Number(res.headers.get('content-length')),on?gzip.length:js.length);
    assert.equal(await res.text(),js);
  }
  const br=brotliCompressSync(js);
  await writeFile(join(dir,'worker.mjs.br'),br);
  for(const [value,expected] of [
    ['gzip, br','br'],['BR','br'],['br;q=0, gzip','gzip'],['br;q=0.25, gzip;q=0.5','gzip'],
    ['br;q=1.2, gzip;q=0.25','gzip'],['br;q=0.1234, gzip;q=0.000',null],
    ['br;Q=1.000, gzip','br'],['br;q=0.8, identity',null],['*',null],['br;q=0.001','br'],
  ]){
    const res=await fetch(url,{headers:{'accept-encoding':value}});
    assert.equal(res.status,200,value);
    assert.equal(res.headers.get('content-type'),'text/javascript');
    assert.equal(res.headers.get('vary'),'Accept-Encoding');
    assert.equal(res.headers.get('content-encoding'),expected,value);
    assert.equal(Number(res.headers.get('content-length')),expected==='br'?br.length:expected==='gzip'?gzip.length:js.length);
    assert.equal(await res.text(),js);
  }
  const refused=await fetch(url,{headers:{'accept-encoding':'identity;q=0, *;q=0'}});
  assert.equal(refused.status,406);
  const headBr=await fetch(url,{method:'HEAD',headers:{'accept-encoding':'gzip, br'}});
  assert.equal(headBr.headers.get('content-encoding'),'br');
  assert.equal(Number(headBr.headers.get('content-length')),br.length);
  assert.equal(await headBr.text(),'');
  const head=await fetch(url,{method:'HEAD',headers:{'accept-encoding':'gzip'}});
  assert.equal(head.headers.get('content-encoding'),'gzip');
  assert.equal(Number(head.headers.get('content-length')),gzip.length);
  assert.equal(await head.text(),'');
  const range=await fetch(url,{headers:{'accept-encoding':'br, gzip',range:'bytes=0-'}});
  assert.equal(range.headers.get('content-encoding'),null);
  assert.equal(await range.text(),js);
});

test('reopening a trial checks the workspace hash even when NSH is unchanged',async t=>{
  const root=await mkdtemp(join(tmpdir(),'next-versions-'));
  t.after(()=>rm(root,{recursive:true,force:true}));
  const older=join(root,'older');
  await mkdir(older);
  for(const dir of [root,older]){
    await writeFile(join(dir,'index.html'),'<a id="classic-link" href="/">Classic</a>');
    await writeFile(join(dir,'workspace.html'),'<head><script src="'+(dir===root?'new':'old')+'.js"></script></head>');
  }
  const entry=await bind(localServer({dir:older,upstream:9}),t)+'/static/next/';
  assert.ok(await sameTrial(entry,9,older));
  assert.equal(await sameTrial(entry,10,older),false);
  assert.equal(await sameTrial(entry,9,root),false);
});

test('target checks share only in-flight work, keep local routes and refuse ambiguous or missing computers',async()=>{
  let reads=0;
  let snapshot={items:[{id:'self',terminals:['abcd2345']},{id:'x-lab',online:false}],default:'self'};
  const guard=deviceGuard(async()=>{reads++;return snapshot});
  const remote={'x-ll-device':'x-lab'};
  for(const path of ['/api/status','/api/rtc/devices','/api/desktop/downloads','/i/abcd2345/']){
    assert.equal(await guard(path,{}),true);
  }
  for(const path of ['/api/fs/read?__lldev=self','/api/fs/write?__lldev=x-lab&__lldev=x-lab',
    '/api/fs/write?__lldev=x-%6cab','/api/fs/read?__llshared=x-lab']){
    assert.equal(await guard(path,remote),false);
  }
  assert.equal(await guard('/api/fs/read',{'x-looklook-shared':'x-lab'}),false);
  assert.equal(reads,0);
  assert.deepEqual(await Promise.all([
    guard('/api/fs/list',remote),guard('/api/fs/download?__lldev=x-lab',{}),
    guard('/api/instances/abcd2345/download',remote),guard('/i/abcd2345/',remote),
  ]),[true,true,false,false]);
  assert.equal(reads,1);
  snapshot.local_only=true;
  assert.equal(await guard('/api/fs/list',remote),false);
  assert.equal(reads,2);
  snapshot={default:null,items:[]};
  assert.equal(await guard('/api/fs/write',remote),false);
  assert.equal(await guard('/api/fs/list',{'x-ll-device':'self'}),true);
  assert.equal(reads,3);
});

test('portable HTTP checks the final computer before reading, writing, retrying or forwarding an upload',async t=>{
  let devices={items:[{id:'dev-a'},{id:'dev-b'}],default:'dev-a'};
  const sent=[];
  let checks=0;
  const service=createServer(async(req,res)=>{
    if(req.url==='/api/rtc/devices'){
      assert.equal(req.headers['x-ll-device'],undefined);
      assert.equal(req.headers.cookie,undefined);
      checks++;
      if(!devices)return res.writeHead(503).end();
      return res.writeHead(200,{'content-type':'application/json'}).end(JSON.stringify(devices));
    }
    let body='';
    for await(const chunk of req)body+=chunk;
    sent.push([req.headers['x-ll-device'],req.url,body]);
    res.end('OK');
  });
  await bind(service,t);
  const origin=await bind(localServer({upstream:service.address().port}),t);
  const options={headers:{'X-LL-Device':'dev-b',cookie:'test-only'}};
  const read=()=>fetch(origin+'/api/fs/download?path=demo',options);
  const write=()=>fetch(origin+'/api/uploads/test',{...options,method:'PUT',body:'bytes'});
  assert.equal(await (await read()).text(),'OK');
  assert.equal(await (await write()).text(),'OK');
  devices={local_only:true,items:[]};
  for(const retry of [read,write,()=>fetch(origin+'/api/fs/zip?__lldev=dev-b')]){
    const r=await retry();
    assert.equal(r.status,409);
    assert.equal((await r.json()).error.code,'DEVICE_OFFLINE');
  }
  devices=null;
  assert.equal((await read()).status,409);
  assert.equal(await (await fetch(origin+'/api/fs/download?path=local')).text(),'OK');
  assert.equal(checks,6);
  assert.deepEqual(sent,[
    ['dev-b','/api/fs/download?path=demo',''],['dev-b','/api/uploads/test','bytes'],
    [undefined,'/api/fs/download?path=local',''],
  ]);
});

test('viewer URLs agree on HTTP assets, reconnects and WebSocket device even for equal profile names',async t=>{
  const seen=[];
  let devices={items:[{id:'pc1'},{id:'pc2'},{id:'x-remote'}],default:'pc1'};
  const service=createServer((req,res)=>{
    if(req.url==='/api/rtc/devices')return res.end(JSON.stringify(devices));
    seen.push([req.headers['x-ll-device'],req.url]);
    res.end('asset');
  });
  service.on('upgrade',(req,socket)=>{
    seen.push([req.headers['x-ll-device'],req.url]);
    socket.end('HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n');
  });
  await bind(service,t);
  const origin=await bind(localServer({upstream:service.address().port}),t);
  const ws=path=>new Promise(resolve=>{
    const req=request(origin+path,{headers:{origin,Connection:'Upgrade',Upgrade:'websocket'}});
    req.on('error',()=>resolve(false));
    req.on('upgrade',(_,socket)=>{socket.destroy();resolve(true)});
    req.on('response',res=>{res.resume();resolve(false)});
    req.end();
  });
  const base='/api/browser/peer/pc2/profiles/a/web/';
  const other=base.replace('pc2','x-remote');
  const viewer='/api/browser/peer/pc2/profiles/%40lab/workspace-view/v_3/web/';
  for (const path of [base,other,base+'assets/script.js?v=3',viewer]) {
    assert.equal(await (await fetch(origin+path)).text(),'asset');
  }
  assert.equal(await ws(other+'api/websockets'),true);
  assert.equal(await ws(base+'api/websockets'),true);
  assert.equal(await ws(viewer+'ws'),true);
  for (const suffix of ['?__lldev=pc2','?__llshared=x-remote','?%5f%5flldev=pc1','%252e%252e/a','%2Fapi/foo']) {
    assert.equal((await fetch(origin+base+suffix)).status,409);
  }
  for (const suffix of ['../start','/asset','..','path/./file']) {
    assert.equal(pinViewer({url:base+suffix,headers:{},method:'GET'}),false);
  }
  assert.equal((await fetch(origin+base,{method:'POST'})).status,409);
  assert.equal((await fetch(origin+base,{headers:{'X-LL-Device':'x-remote'}})).status,409);
  devices={items:[{id:'pc1'}],default:'pc1'};
  assert.equal(await ws(base+'api/websockets'),false);
  assert.equal((await fetch(origin+base)).status,409);
  assert.deepEqual(seen,[
    ['pc2','/api/browser/profiles/a/web/'],['x-remote','/api/browser/profiles/a/web/'],
    ['pc2','/api/browser/profiles/a/web/assets/script.js?v=3'],
    ['pc2','/api/browser/profiles/%40lab/workspace-view/v_3/web/'],
    ['x-remote','/api/browser/profiles/a/web/api/websockets'],['pc2','/api/browser/profiles/a/web/api/websockets'],
    ['pc2','/api/browser/profiles/%40lab/workspace-view/v_3/web/ws'],
  ]);
});

test('an upload cancelled during device verification does not start when that check completes',async t=>{
  let allow,signalStart,writes=0;
  const waiting=new Promise(resolve=>{signalStart=resolve});
  const service=createServer((req,res)=>{
    if(req.url==='/api/rtc/devices'){
      const done=()=>res.end(JSON.stringify({default:'A',items:[{id:'B'}]}));
      if(allow)return done();
      allow=done;
      signalStart();
      return;
    }
    if(req.method==='POST')writes++;
    res.end('ok');
  });
  await bind(service,t);
  const origin=await bind(localServer({upstream:service.address().port}),t);
  const upload=request(origin+'/api/fs/write',{method:'POST',headers:{'X-LL-Device':'B'}});
  const closed=new Promise(resolve=>upload.once('close',resolve));
  upload.on('error',()=>{});
  upload.write('partial');
  await waiting;
  upload.destroy();
  await closed;
  // An independent request proves the listener is processing events again.
  assert.equal(await (await fetch(origin+'/api/status')).text(),'ok');
  allow();
  assert.equal((await fetch(origin+'/api/fs/list',{headers:{'X-LL-Device':'B'}})).status,200);
  assert.equal(writes,0);
});

test('pairing gates the workspace, Classic, API and WebSocket. No pairing cookie reaches Looklook',async t=>{
  let time=0;
  const pair=pairing(()=>time);
  const calls=[];
  const service=createServer((req,res)=>{
    calls.push({url:req.url,cookie:req.headers.cookie||''});
    res.writeHead(200,{'content-type':'application/json','set-cookie':['ll_next_usb=forged','local=value']});
    if(req.url==='/api/status')res.end(JSON.stringify({version:'1.117.0',capabilities:{},account:{allowed:true},access:'local'}));
    else res.end('Classic');
  });
  service.on('upgrade',(req,socket)=>{
    calls.push({url:req.url,cookie:req.headers.cookie||''});
    socket.end('HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n');
  });
  await bind(service,t);
  assert.ok(await probe(service.address().port));
  calls.length=0;
  const proxy=localServer({upstream:service.address().port,pair});
  const origin=await bind(proxy,t);
  const get=(p,cookie='')=>fetch(origin+p,{headers:{cookie},redirect:'manual'});
  const connect=cookie=>new Promise((resolve,reject)=>{
    const req=request(origin+'/api/upgrade',{headers:{origin,cookie,Connection:'Upgrade',Upgrade:'websocket'}});
    req.on('error',()=>resolve(false));
    req.on('upgrade',(_,socket)=>{socket.destroy();resolve(true)});
    req.on('response',res=>{res.resume();reject(Error('Unexpected HTTP '+res.statusCode))});
    req.end();
  });
  assert.equal((await get('/api/status')).status,401);
  assert.equal((await get('/api/status','ll_next_usb=invalid')).status,401);
  for(const path of ['/','/static/next/','/static/next/w/']){
    assert.equal((await get(path)).headers.get('location'),'/_next/pair');
  }
  assert.equal(await connect(''),false);
  const enter=(code,from=origin)=>fetch(origin+'/_next/pair',{method:'POST',headers:{origin:from},body:new URLSearchParams({code}),redirect:'manual'});
  assert.equal((await enter(pair.code,'http://elsewhere')).status,403);
  assert.equal((await enter('wrong')).headers.get('set-cookie'),null);
  assert.deepEqual(calls,[]);
  const result=await enter(pair.code);
  assert.equal(result.status,303);
  assert.ok(!result.headers.get('location').includes(pair.code));
  const session=result.headers.get('set-cookie');
  assert.match(session,/HttpOnly; SameSite=Strict/);
  const cookie=session.split(';')[0]+'; other=keep';
  assert.equal((await enter(pair.code)).headers.get('set-cookie'),null);
  const old=await get('/',cookie);
  assert.equal(await old.text(),'Classic');
  assert.equal(old.headers.get('set-cookie'),'local=value');
  assert.equal((await get('/api/status',cookie)).status,200);
  assert.ok(await connect(cookie));
  assert.deepEqual(calls.map(x=>x.url),['/','/api/status','/api/upgrade']);
  assert.ok(calls.every(x=>x.cookie==='other=keep'));
  time=9*60*60*1000;
  assert.equal(await connect(cookie),false);
  assert.equal((await get('/api/status',cookie)).status,401);
  assert.equal(calls.length,3);
});

test('a trial pair cannot be reused after expiration or repeated wrong codes',async t=>{
  for(const expired of [true,false]){
    let time=0;
    const pair=pairing(()=>time);
    const origin=await bind(localServer({upstream:9,pair}),t);
    const enter=code=>fetch(origin+'/_next/pair',{method:'POST',headers:{origin},body:new URLSearchParams({code}),redirect:'manual'});
    if(expired)time+=300001;
    else for(let i=0;i<8;i++)await enter('x');
    assert.equal((await enter(pair.code)).headers.get('set-cookie'),null);
  }
})

test('non-USB trial never relays a cross-port USB cookie in either direction',async t=>{
  const service=createServer((req,res)=>{
    assert.equal(req.headers.cookie,'session=mine');
    res.writeHead(200,{'set-cookie':['ll_next_usb=unsafe','session=ok']}).end('ok');
  });
  await bind(service,t);
  const origin=await bind(localServer({upstream:service.address().port}),t);
  const reply=await fetch(origin+'/api/status',{headers:{cookie:'ll_next_usb=test; session=mine'}});
  assert.equal(await reply.text(),'ok');
  assert.equal(reply.headers.get('set-cookie'),'session=ok');
});

test('paired local redirects cannot silently navigate to another loopback port',()=>{
  const pair=pairing();
  const location=value=>{
    const reply={headers:{location:value}};
    pair.restrict(reply,17322,17431);
    return reply.headers.location;
  };
  assert.equal(location('//LOCALHOST:17431/doc?a=b#x'),'http://127.0.0.1:17322/doc?a=b#x');
  assert.equal(location('http://127.0.0.1:17431'),'http://127.0.0.1:17322/');
  assert.equal(location('http://[::1]:1234/private'),undefined);
  assert.equal(location('http://user@localhost:17431'),undefined);
  assert.equal(location('https://example.test/a'),'https://example.test/a');
});

test('an existing WebSocket also expires with its paired session',async t=>{
  const service=createServer();
  await bind(service,t);
  service.on('upgrade',(_,socket)=>{
    socket.on('error',()=>{});
    socket.write('HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n');
  });
  const pair=pairing(Date.now,500);
  const origin=await bind(localServer({upstream:service.address().port,pair}),t);
  const result=await fetch(origin+'/_next/pair',{method:'POST',headers:{origin},body:new URLSearchParams({code:pair.code}),redirect:'manual'});
  const cookie=result.headers.get('set-cookie').split(';')[0];
  const req=request(origin+'/api/upgrade',{headers:{origin,cookie,Connection:'Upgrade',Upgrade:'websocket'}});
  const upgraded=once(req,'upgrade');
  req.end();
  const [,socket]=await upgraded;
  const timer=setTimeout(()=>socket.destroy(Error('session did not expire')),5000);
  try { await once(socket,'close'); }
  finally { clearTimeout(timer); }
  assert.equal((await fetch(origin+'/api/status',{headers:{cookie}})).status,401);
});

test('opaque preview styles are read-only and carry no credentials or device selectors',async t=>{
  let count=0;
  const prefix='/api/fs/site/'+'d'.repeat(32)+'/';
  const service=createServer((req,res)=>{
    count++;
    assert.equal(req.url,prefix+'assets/test.css');
    assert.ok(!req.headers.cookie && !req.headers.authorization && !req.headers['x-ll-device']);
    res.writeHead(200,{'content-security-policy':"sandbox allow-scripts; connect-src 'none'"}).end('body{}');
  });
  await bind(service,t);
  const origin=await bind(localServer({upstream:service.address().port}),t);
  const load=(path,extra={},method='GET')=>new Promise((resolve,reject)=>{
    const r=request(origin+path,{method,headers:{origin:'null','sec-fetch-site':'cross-site',
      'sec-fetch-dest':'style',cookie:'session=secret',authorization:'Bearer session',...extra}},response=>{
      response.resume();
      resolve(response);
    });
    r.on('error',reject);
    r.end();
  });
  const ok=await load(prefix+'assets/test.css?rev=4');
  assert.equal(ok.statusCode,200);
  assert.equal(ok.headers['content-security-policy'],"sandbox allow-scripts; connect-src 'none'");
  assert.equal(ok.headers['access-control-allow-origin'],undefined);
  for(const bad of ['/api/me','/api/fs/download','/api/fs/site/short/x.css',prefix+'%252e%252e/x.css',
    prefix+'a%2fb.css',prefix+'%5cfile.css',prefix+'assets/test.css?__lldev=pc']){
    assert.equal((await load(bad)).statusCode,403);
  }
  for(const bad of [{'X-LL-Device':'pc'},{'X-Looklook-Shared':'pc'},{origin:'https://x.test'}, {'sec-fetch-dest':'empty'}]){
    assert.equal((await load(prefix+'assets/test.css',bad)).statusCode,403);
  }
  assert.equal((await load(prefix+'assets/test.css',{},'POST')).statusCode,403);
  const pair=pairing();
  const usb=await bind(localServer({upstream:service.address().port,pair}),t);
  const reply=await new Promise((resolve,reject)=>request(usb+prefix+'assets/test.css',
    {headers:{origin:'null','sec-fetch-dest':'style','sec-fetch-site':'cross-site'}},
    r=>{r.resume();resolve(r)}).on('error',reject).end());
  assert.equal(reply.statusCode,401);
  assert.equal(count,1);
});
