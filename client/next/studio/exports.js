import { safeName } from '../../src-ui/shared/downloadQueue.js';

// A local desktop service may predate the persistent downloads API. A remote
// console, including a console on another computer reached over RTC, must not
// silently put downloads on that computer.
export async function desktopDownloads(features, win=window, onPinned) {
  if (!features.desktop || win.top!==win || win.location.hostname!=='127.0.0.1' || win.__llrtc) return false;
  try {
    const res=await win.fetch('/api/desktop/downloads',{
      credentials:'same-origin', redirect:'error', cache:'no-store', signal:AbortSignal.timeout(2000),
    });
    if(!res.ok || !res.headers.get('content-type')?.includes('application/json'))return false;
    const data=await res.json();
    if(!Array.isArray(data?.items))return false;
    onPinned?.(data.pinned_device_downloads===true);
    return true;
  } catch { return false; }
}

// Respect the native file system's UTF-8 filename limit, including for CJK.
export function exportName(input) {
  const name=safeName(input);
  const encoder=new TextEncoder();
  if (encoder.encode(name).length<=240) return name;
  const ext=name.match(/\.[A-Za-z0-9]{1,16}$/)?.[0] || '';
  let result='', length=ext.length;
  for (const c of name) {
    length+=encoder.encode(c).length;
    if(length>240) break;
    result+=c;
  }
  return result+ext;
}

// Only the DownloadManager's explicit Export action calls this. Acknowledge
// each chunk so a fast sender cannot buffer the file in either JS runtime.
export function mobileExporter(channel, timeout=30000) {
  let busy=false;
  return async file=>{
    if (busy) throw Error('busy');
    const id=Array.from(crypto.getRandomValues(new Uint8Array(16)),x=>x.toString(16).padStart(2,'0')).join('');
    const step=(op, offset, data={})=>new Promise((resolve,reject)=>{
      const stop=channel.listen('exportReply', reply=>{
        if(reply?.id===id && reply.status==='cancelled') {
          clearTimeout(timer);
          stop();
          reject(new DOMException('Cancelled','AbortError'));
          return;
        }
        if (reply?.id!==id || reply.op!==op || reply.offset!==offset) return;
        clearTimeout(timer);
        stop();
        if (reply.status==='error') reject(Error('save'));
        else resolve(reply.status);
      });
      const timer=setTimeout(()=>{stop();reject(Error('timeout'))},op==='finish'?300000:timeout);
      try { channel.send('export',{id,op,offset,...data}); }
      catch (err) {clearTimeout(timer);stop();reject(err)}
    });
    busy=true;
    try {
      if(await step('begin',0,{name:exportName(file.name),size:file.size})!=='ok')throw Error('save');
      const block=48*1024;
      for(let offset=0;offset<file.size;offset+=block) {
        const bytes=new Uint8Array(await file.slice(offset,offset+block).arrayBuffer());
        if(await step('chunk',offset,{bytes:btoa(String.fromCharCode(...bytes))})!=='ok')throw Error('save');
      }
      const status=await step('finish',file.size);
      if(status==='dismissed') return;
      if(status!=='shared') throw Error('save');
      return 'shared';
    } catch (err) {
      try {channel.send('export',{id,op:'cancel'})} catch { /* disconnected */ }
      throw err;
    } finally {busy=false}
  };
}
