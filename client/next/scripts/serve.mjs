// Local trial host. It holds no identity, database or sessions; the original
// loopback gateway remains the only backend. Do not bind this to a LAN address.
import { takePairCookie, isPairCookie } from './pairing.mjs';
import { deviceGuard, pinViewer, unavailable } from './devices.mjs';
import { createServer, request } from 'node:http';
import { readFile, stat } from 'node:fs/promises';
import { join, extname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ip = '127.0.0.1';
const root = fileURLToPath(new URL('../dist/web/',import.meta.url));
const types = {
  '.wasm':'application/wasm', '.js':'text/javascript', '.mjs':'text/javascript',
  '.html':'text/html; charset=utf-8', '.css':'text/css', '.json':'application/json',
  '.webmanifest':'application/manifest+json', '.svg':'image/svg+xml', '.png':'image/png',
  '.woff2':'font/woff2', '.ttf':'font/ttf', '.jpg':'image/jpeg', '.webp':'image/webp',
};
const proxyPaths = /^\/(?:api|i|p|w|fonts|static|assets|__looklook|browser\/view)\//;
export function fileFor(path) {
  if (!path.startsWith('/static/next/')) return null;
  let key = path.slice('/static/next/'.length);
  if (key.startsWith('w/')) return 'workspace.html';
  if (!key) return 'index.html';
  if (!/^[a-zA-Z0-9_.@/-]+$/.test(key) || key.split('/').some(x=>!x || x.startsWith('.'))) return false;
  return key;
}
// A sandboxed HTML preview has an opaque origin. Limit it to an existing
// file-site capability and resource loads. Never apply this to API calls,
// navigations, WebSocket upgrades or calls carrying device-routing headers.
export function previewResource(req) {
  const h=req.headers;
  if(req.method!=='GET' || h.upgrade || h.origin && h.origin!=='null' ||
    h['transfer-encoding'] || Number(h['content-length']||0)!==0 ||
    Object.keys(h).some(k=>/^x-(?:ll-|looklook-)/i.test(k)))return false;
  if(!['style','script','font','image','video','audio','track'].includes(h['sec-fetch-dest']))return false;
  const path=req.url.split('?')[0];
  if(!/^\/api\/fs\/site\/[a-f0-9]{32}\/[^/]/.test(path))return false;
  try {
    const params=new URL(req.url,'http://localhost').searchParams;
    if(params.has('__lldev') || params.has('__llshared'))return false;
    return path.split('/').slice(5).every(part=>{
      const name=decodeURIComponent(part);
      return name && name!=='.' && name!=='..' && !/[\\/%\x00-\x1f\x7f]/.test(name);
    });
  } catch {return false}
}
export function accepts(req,port) {
  const host = ip + ':' + port;
  if (req.headers.host !== host || req.socket.remoteAddress !== ip ||
      !/^\/(?![\\/])/.test(req.url) || req.url.includes('\\')) return false;
  if (Object.keys(req.headers).some(k=>k==='forwarded' || k.startsWith('x-forwarded-') || k==='x-real-ip')) return false;
  const origin = req.headers.origin;
  if (origin && origin !== 'http://' + host) return origin==='null' && previewResource(req);
  const site = req.headers['sec-fetch-site'];
  if (site && !['none','same-origin'].includes(site) && !(req.headers['sec-fetch-mode']==='navigate' &&
      req.headers['sec-fetch-dest']==='document' && req.method==='GET')) return !origin && previewResource(req);
  return true;
}

// The NSH shell and the workspace have independent content hashes. The
// launcher must compare both pages before reusing an existing trial port.
export function localPage(file,html,upstream) {
  if (file==='index.html') return html.replace(
    'id="classic-link" href="/"','id="classic-link" href="http://'+ip+':'+upstream+'/"');
  if (file==='workspace.html') return html.replace('</head>',
    '<meta name="next-classic-port" content="'+upstream+'" data-device-check="1" data-viewer-paths="1"></head>');
  throw Error('Unknown entry page');
}
// The browser handles HTTP encoding. RTC and local mux use their own frames.
// Rank only representations this client explicitly supports. At equal
// weight prefer NSH's Brotli assets, then gzip (also used by Vite chunks).
function encodings(headers) {
  const weights=new Map();
  for(const entry of (headers['accept-encoding']||'').split(',')){
    const [name,...params]=entry.split(';').map(s=>s.trim().toLowerCase());
    if(weights.has(name) || !['br','gzip','identity','*'].includes(name))continue;
    if(!params.length){weights.set(name,1);continue}
    if(params.length!==1)continue;
    const q=/^q\s*=\s*(0(?:\.\d{0,3})?|1(?:\.0{0,3})?)$/.exec(params[0]);
    if(q)weights.set(name,Number(q[1]));
  }
  if(!weights.has('identity'))weights.set('identity',weights.get('*')===0?0:0.001);
  const offered='range' in headers ? ['identity'] : ['br','gzip','identity'];
  return offered.filter(name=>weights.get(name)>0).sort((a,b)=>weights.get(b)-weights.get(a));
}
async function asset(req,res,dir,file,upstream) {
  if (!file || !['GET','HEAD'].includes(req.method)) return res.writeHead(404,{'cache-control':'no-store'}).end();
  const compressed=/\.(?:wasm|js|mjs|bin|css)$/.test(file);
  let bytes,encoding;
  const accepted=encodings(req.headers);
  for(const name of accepted){
    if(name!=='identity' && !compressed)continue;
    const suffix=name==='identity'?'':name==='br'?'.br':'.gz';
    bytes=await readFile(join(dir,file+suffix)).catch(()=>null);
    if(bytes){encoding=name;break}
  }
  if(!bytes) {
    // Do not send a raw file to a client that explicitly rejected it.
    const status=accepted.includes('identity') || !await stat(join(dir,file)).then(s=>s.isFile(),()=>false) ? 404 : 406;
    return res.writeHead(status,{'cache-control':'no-store','vary':'Accept-Encoding'}).end();
  }
  // The emergency exit works even after this process stops. Only inject a
  // validated loopback port here, never an address supplied by the browser.
  if (file==='index.html' || file==='workspace.html') bytes=Buffer.from(localPage(file,bytes.toString(),upstream));
  res.writeHead(200,{
    'x-frame-options':'SAMEORIGIN', 'referrer-policy':'no-referrer', 'x-content-type-options':'nosniff',
    'content-type':types[extname(file)] ?? 'application/octet-stream', 'content-length':bytes.length,
    'cache-control': /[.-][a-z0-9_-]{8,}\./i.test(file) ? 'private, max-age=31536000, immutable':'no-cache',
    'vary':'Accept-Encoding', ...(encoding!=='identity'?{'content-encoding':encoding}:{}),
  }).end(req.method==='HEAD'?undefined:bytes);
}

function forward(upstream,req) {
  // Preserve exact Host, Origin, authority markers, body, abort and streaming
  // responses. Never add privileged headers or retry an ambiguous request.
  return request({host:ip,port:upstream,path:req.url,method:req.method,headers:req.headers,agent:false});
}
export function localServer({upstream,dir=root,pair}) {
  if (!Number.isInteger(upstream) || upstream<1 || upstream>65535) throw new Error('Invalid Looklook port');
  const check=deviceGuard(async()=>{
    const res=await fetch('http://'+ip+':'+upstream+'/api/rtc/devices',{
      redirect:'error',cache:'no-store',signal:AbortSignal.timeout(8000),
    });
    if (!res.ok) {await res.body?.cancel();return null}
    return res.json();
  });
  const server = createServer(async(req,res)=>{
    const listen = server.address().port;
    if (listen===upstream || !accepts(req,listen)) return res.writeHead(403).end();
    if (pair && !pair.allow(req))return pair.authenticate(req,res);
    if (!pair)takePairCookie(req);
    const path = req.url.split('?')[0];
    if (previewResource(req)) {
      // Reconstruct a credential-free GET. The Rust service validates token,
      // directory and file type. Retain its response headers, CSP and CORS.
      req.url=path;
      const allowed=['host','accept','accept-encoding','if-none-match','if-modified-since','range','origin'];
      req.headers=Object.fromEntries(allowed.filter(k=>req.headers[k]).map(k=>[k,req.headers[k]]));
    }
    const file = fileFor(path);
    if (file!==null) return asset(req,res,dir,file,pair?listen:upstream).catch(()=>res.destroy());
    if (['/next','/next/','/static/next'].includes(path)) {
      return res.writeHead(302,{location:'/static/next/'+req.url.slice(path.length), 'cache-control':'no-store'}).end();
    }
    if (!pair && !proxyPaths.test(path) && !['/favicon.ico','/favicon.svg','/apple-touch-icon.png','/term.html'].includes(path)) {
      if (!['GET','HEAD'].includes(req.method)) return res.writeHead(404).end();
      return res.writeHead(302,{location:'http://'+ip+':'+upstream+req.url,'cache-control':'no-store','referrer-policy':'no-referrer'}).end();
    }
    req.once('error',()=>res.destroy());
    const allowed=pinViewer(req) && await check(req.url,req.headers);
    if(req.destroyed || res.destroyed)return;
    if (!allowed) {
      return res.writeHead(409,{'content-type':'application/json','cache-control':'no-store'}).end(unavailable);
    }
    const call = forward(upstream,req);
    res.on('close',()=>call.destroy());
    call.once('response',reply=>{
      pair?.restrict(reply,listen,upstream);
      const set=reply.headers['set-cookie'];
      if(set)reply.headers['set-cookie']=set.filter(value=>!isPairCookie(value));
      res.writeHead(reply.statusCode,reply.headers);
      reply.on('error',()=>res.destroy()).pipe(res);
    });
    call.on('error',()=>{
      if (res.headersSent) return res.destroy();
      res.writeHead(502,{'content-type':'application/json','cache-control':'no-store'}).end('{"error":"NETWORK"}');
    });
    req.pipe(call);
  });
  server.on('upgrade',async(req,socket,head)=>{
    if (!accepts(req,server.address().port) || (pair && !pair.allow(req)) || server.address().port===upstream || !proxyPaths.test(req.url)
        || req.headers.upgrade?.toLowerCase()!=='websocket') return socket.destroy();
    if (!pair)takePairCookie(req);
    socket.once('error',()=>socket.destroy());
    if (!pinViewer(req) || !await check(req.url,req.headers) || socket.destroyed)return socket.destroy();
    const call = forward(upstream,req);
    socket.on('close',()=>call.destroy());
    call.on('error',()=>socket.destroy());
    call.once('response',reply=>{reply.destroy();socket.destroy()});
    call.once('upgrade',(reply,peer,rest)=>{
      const headers = reply.rawHeaders;
      let line='HTTP/1.1 101 Switching Protocols\r\n';
      for(let i=0;i<headers.length;i+=2) {
        if(headers[i].toLowerCase()==='set-cookie' && isPairCookie(headers[i+1]))continue;
        line+=headers[i]+': '+headers[i+1]+'\r\n';
      }
      socket.write(line+'\r\n');
      if (rest.length) socket.write(rest);
      if (head.length) peer.write(head);
      peer.on('error',()=>socket.destroy());
      peer.on('close',()=>socket.destroy());
      socket.on('close',()=>peer.destroy());
      peer.pipe(socket).pipe(peer);
    });
    call.end();
  });
  return server;
}

if (process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const port=Number(process.env.LOOKLOOK_NEXT_PORT || '17321');
  const upstream=Number(process.env.LOOKLOOK_PORT || '1234');
  if (port===upstream || !Number.isInteger(port) || port<1 || port>65535) throw new Error('Choose a distinct LOOKLOOK_NEXT_PORT');
  await readFile(join(root,'index.html')).catch(()=>{throw new Error('Build Next first with npm run next:build')});
  const server=localServer({upstream});
  server.listen(port,ip,()=>{
    console.log('Looklook Next   http://'+ip+':'+port+'/static/next/');
    console.log('Classic         http://'+ip+':'+upstream+'/');
  });
}
