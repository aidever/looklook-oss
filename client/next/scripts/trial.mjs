// Portable launch. The only file looked up in a Looklook profile is the
// loopback endpoint, never cookies, database files, credentials or settings.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { localPage, localServer } from './serve.mjs';
import { pairing, usbPort } from './pairing.mjs';

const bundle=fileURLToPath(new URL('../',import.meta.url));
const host='127.0.0.1';
const address=port=>'http://'+host+':'+port;
export function profile(env=process.env,platform=process.platform,home=homedir()) {
  if(env.LOOKLOOK_HOME)return resolve(env.LOOKLOOK_HOME);
  const data=platform==='win32'?env.APPDATA||join(home,'AppData','Roaming'):
    platform==='darwin'?join(home,'Library','Application Support'):
    env.XDG_DATA_HOME||join(home,'.local','share');
  return join(data,'looklook');
}
function portOf(raw) {
  if(!/^\d{1,5}$/.test(String(raw)) || Number(raw)<1 || Number(raw)>65535)throw Error('请检查端口 / Invalid port');
  return Number(raw);
}
export async function upstream(env=process.env) {
  if(env.LOOKLOOK_PORT)return portOf(env.LOOKLOOK_PORT);
  const endpoint=await readFile(join(profile(env),'run','endpoint'),'utf8').catch(()=>null);
  if(!endpoint)return 1234;
  const value=endpoint.trim().match(/^(?:127\.0\.0\.1|0\.0\.0\.0):(\d+)$/);
  if(!value)throw Error('找不到本机管理台。请用 LOOKLOOK_PORT 指定本机端口。 / Specify a local LOOKLOOK_PORT.');
  return portOf(value[1]);
}
export async function probe(port) {
  try{
    const res=await fetch(address(port)+'/api/status',{redirect:'error',signal:AbortSignal.timeout(5000)});
    if(!res.ok || !res.headers.get('content-type')?.includes('json'))return false;
    const data=await res.json();
    return typeof data.version==='string' && typeof data.account?.allowed==='boolean' && !!data.capabilities && typeof data.access==='string';
  }catch{return false}
}
export async function sameTrial(entry,classic,dir=join(bundle,'dist','web')) {
  for(const [file,path] of [['index.html',''],['workspace.html','w/']]){
    const expected=localPage(file,await readFile(join(dir,file),'utf8'),classic);
    const active=await fetch(entry+path,{redirect:'error',signal:AbortSignal.timeout(3200)})
      .then(r=>r.ok?r.text():null).catch(()=>null);
    if(active!==expected)return false;
  }
  return true;
}
function launch(command,args) {
  const child=spawn(command,args,{cwd:bundle,shell:false,stdio:'inherit',windowsHide:true});
  return new Promise(resolve=>{
    child.once('error',()=>resolve(false));
    child.once('exit',status=>resolve(status===0));
  });
}
async function open(url){
  const ok=process.platform==='win32'?await launch('rundll32.exe',['url.dll,FileProtocolHandler',url]):
    await launch(process.platform==='darwin'?'/usr/bin/open':'xdg-open',[url]);
  if(!ok)console.log('在浏览器打开 / Open in a browser  '+url);
}
async function native(port,classic) {
  const dir=join(bundle,'desktop');
  const args=['--trial-port='+port,'--classic-port='+classic];
  if(process.platform==='darwin')return launch('/usr/bin/open',['-W',join(dir,'Looklook Next.app'),'--args',...args]);
  return launch(join(dir,'Looklook Next',process.platform==='win32'?'Looklook Next.exe':'LooklookNext'),args);
}
async function main() {
  const mode=process.argv[2] || '--web';
  if(!['--web','--desktop','--classic','--check','--serve','--usb'].includes(mode))throw Error('Use --web, --desktop, --classic, --check, --serve or --usb');
  const classic=await upstream();
  if(mode==='--classic')return open(address(classic)+'/');
  const pair=mode==='--usb'?pairing():null;
  const port=pair?usbPort:portOf(process.env.LOOKLOOK_NEXT_PORT || 17321);
  if(port===classic)throw Error('请将 LOOKLOOK_NEXT_PORT 设为另一个端口。 / Choose another LOOKLOOK_NEXT_PORT.');
  const entry=address(port)+'/static/next/';
  const index=await readFile(join(bundle,'dist','web','index.html'),'utf8');
  const version=index.match(/<meta name="looklook-next-version" content="(\d+\.\d+\.\d+)">/)?.[1];
  if(!version)throw Error('找不到试用版本信息，请完整解压最新的试用包。 / Extract the latest trial kit into a new folder.');
  if(!await probe(classic))throw Error('请先启动原来的看看，确认可以打开 '+address(classic)+'/ 后重试。 / Start Looklook first, then retry.');
  const server=localServer({upstream:classic,pair});
  let owned=false;
  try {
    server.listen(port,host);
    await once(server,'listening');
    owned=true;
  }catch(e){
    if(e.code!=='EADDRINUSE'||pair)throw e;
    if(!await sameTrial(entry,classic))
      throw Error('端口已被其他程序占用，请关闭旧的试用窗口或指定 LOOKLOOK_NEXT_PORT。 / Trial port is already in use.');
  }
  if (pair) {
    console.log('Android USB · 仅在自己的设备上输入配对码 / One-time code (5 min)  '+pair.code);
    console.log('配对后手机可操作电脑上的会话和文件。用完按 Ctrl+C 断开。 / Pairing grants access to sessions and files. Ctrl+C disconnects your phone.');
    return;
  }
  console.log('Looklook Next '+version+'    '+entry);
  console.log('经典版 Classic    '+address(classic)+'/');
  if(owned)console.log('保留此窗口。试用结束按 Ctrl+C，原服务继续运行。 / Keep this window open. Ctrl+C stops only Next.');
  if(mode==='--check') {
    try {
      const res=await fetch(entry+'w/');
      if(!res.ok || !(await res.text()).includes('/static/next/chunks/'))throw Error('Next workspace unavailable');
    }finally{ if(owned)server.close() }
    return;
  }
  if(mode==='--serve')return;
  if(mode==='--desktop') {
    if(await native(port,classic))return;
    console.log('桌面窗口无法启动，尝试打开 Web。 / Trying the web version.');
  }
  await open(entry);
}
if (process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  main().catch(e=>{console.error(e.message);process.exitCode=1});
}
