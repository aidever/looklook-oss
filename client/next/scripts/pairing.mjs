// USB is opt-in. Treat every connection, including an ADB-forwarded loopback
// connection, as untrusted until the user has paired this WebView. Only the
// listener for this run knows the session token. Nothing goes into a URL.
import { randomBytes, randomInt, timingSafeEqual } from 'node:crypto';

export const usbPort=17322;
const name='ll_next_usb';
const minute=60000;
const equal=(a,b)=>typeof a==='string' && typeof b==='string' && Buffer.byteLength(a)===Buffer.byteLength(b)
  && timingSafeEqual(Buffer.from(a),Buffer.from(b));
const headers={'cache-control':'no-store','referrer-policy':'no-referrer','x-frame-options':'DENY',
  'content-security-policy':"default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"};

function form(res,message) {
  // With no-referrer Chromium sends Origin: null even for the form's own
  // POST. Keep the exact-origin check and allow a referrer on this host only.
  res.writeHead(200,{...headers,'referrer-policy':'same-origin','content-type':'text/html; charset=utf-8'}).end(
    '<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">'+
    '<title>配对 · Looklook Next</title><style>body{font:16px/1.6 system-ui,sans-serif;background:#f3f7f5;color:#1a3027;margin:10vh auto;max-width:24em;padding:1.25em}'+
    'h1{font-size:21px}input,button{width:100%;box-sizing:border-box;padding:12px;border-radius:10px;font-size:18px;border:1px solid #cad6cf;margin-top:8px}'+
    'button{color:white;background:#077452}b{color:#944214}</style><h1>连接电脑 · Pair Looklook Next</h1>'+
    '<p>请只在受信任的 Next 应用内输入电脑显示的 12 位码。配对后可操作电脑上的会话和文件。</p><p>Pair only in the trusted Next app. This grants access to sessions and files on your computer.</p>'+
    (message?'<p role="alert"><b>'+message+'</b></p>':'')+
    '<form method="post" action="/_next/pair" autocomplete="off"><label>配对码 / Pairing code'+
    '<input inputmode="numeric" pattern="[0-9]{12}" maxlength="12" name="code" required autocomplete="off" enterkeyhint="go"></label>'+
    '<button type="submit">连接 · Connect</button></form></html>');
}
// Cookies do not carry a port. Take this credential out of every local
// request, including a request accidentally sent to the non-USB listener.
export function takePairCookie(req) {
  const cookies=(req.headers.cookie||'').split(';').map(s=>s.trim()).filter(Boolean);
  const mine=cookies.filter(x=>x.startsWith(name+'='));
  const rest=cookies.filter(x=>!x.startsWith(name+'='));
  if(rest.length)req.headers.cookie=rest.join('; ');
  else delete req.headers.cookie;
  return mine.length===1?mine[0]:'';
}
export const isPairCookie=value=>/^ll_next_usb\s*=/i.test(value.trim());
export function pairing(now=Date.now,lifetime=8*60*minute) {
  const code=String(randomInt(1000000000000)).padStart(12,'0');
  let attempts=0,session='',expires=now()+5*minute;
  const guarded=new WeakSet();
  function allow(req) {
    const ticket=takePairCookie(req);
    if(!session || now()>=expires || !equal(ticket,name+'='+session))return false;
    if(req.socket && !guarded.has(req.socket)){
      const socket=req.socket;
      guarded.add(socket);
      const timer=setTimeout(()=>socket.destroy(),Math.max(0,expires-now()));
      timer.unref();
      socket.once('close',()=>clearTimeout(timer));
    }
    return true;
  }
  function restrict(reply,listen,upstream) {
    // Keep local redirects behind the paired listener. The original gateway
    // has no port mapped on the phone.
    const location=reply.headers.location;
    if(!location)return;
    try {
      const url=new URL(location,'http://127.0.0.1:'+listen);
      if(url.username || url.password)throw Error('credentials');
      if(['localhost','127.0.0.1','[::1]'].includes(url.hostname)){
        if(![listen,upstream].includes(Number(url.port)))throw Error('wrong port');
        reply.headers.location='http://127.0.0.1:'+listen+url.pathname+url.search+url.hash;
      }else if(url.protocol!=='https:')throw Error('scheme');
    } catch {delete reply.headers.location}
  }
  function authenticate(req,res) {
    const path=req.url.split('?')[0];
    if(path==='/_next/pair'){
      if(req.method==='GET')return form(res);
      if (req.method!=='POST' || req.headers.origin!=='http://'+req.headers.host ||
        req.headers['content-type']?.split(';')[0]!=='application/x-www-form-urlencoded' ||
        !(Number(req.headers['content-length'])<=80))return res.writeHead(403,headers).end();
      let body='';
      req.on('error',()=>res.destroy());
      req.on('data',b=>{body+=b;if(body.length>80)req.destroy()});
      req.on('end',()=>{
        if(session || attempts>=8 || now()>=expires)return form(res,'配对码已失效，请重新启动电脑端 USB 试用。Restart USB pairing on the computer.');
        attempts++;
        if(!equal(new URLSearchParams(body).get('code'),code))return form(res,'配对码不正确。Check the code.');
        session=randomBytes(32).toString('base64url');
        expires=now()+lifetime;
        res.writeHead(303,{...headers,location:'/static/next/w/','set-cookie':name+'='+session+'; Path=/; HttpOnly; SameSite=Strict'}).end();
      });
      return;
    }
    if (req.method==='GET' && (path==='/' || path.startsWith('/static/next/')))return res.writeHead(303,{...headers,location:'/_next/pair'}).end();
    return res.writeHead(401,{...headers,'content-type':'application/json'}).end('{"error":{"code":"UNAUTHENTICATED"}}');
  }
  return {code,allow,authenticate,restrict};
}
