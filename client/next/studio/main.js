import { consoleHost } from '../../src-ui/shared/consoleHost.js';
import { channel, WORKSPACE } from './channel.js';
import { desktopDownloads, mobileExporter } from './exports.js';
import { draftFiles } from './draftFiles.js';
import { installAccess } from './access.js';
import { recoveryLoop } from './reconnect.js';
import { deviceGuard, unavailable } from '../scripts/devices.mjs';
import { validDevice } from '../shell/model.ts';

// Install before modules with storage-backed settings are evaluated. Do not
// rename credentials, the device database, the protocol or the session IDs.
Object.assign(consoleHost, {
  base: WORKSPACE,
  desktopFileDrop: (() => {
    try {
      return window !== window.top && window.parent === window.top &&
        window.parent.location.origin === location.origin && !!window.parent.__LOOKLOOK_DESKTOP__;
    } catch { return false; }
  })(),
  explicitApproval: true,
  openClassic: () => channel.send('classic',null),
  draftFiles,
  key: k => 'looklook.next.' + k,
  connection: phase => channel.publish('phase',phase),
});
const local = document.querySelector('meta[name="next-classic-port"]');
const port = local?.content;
consoleHost.viewerPaths = local?.dataset.viewerPaths === '1';
if (port) channel.publish('classicPort', Number(port));
if (local?.dataset.deviceCheck==='1' && !window.__llrtc) {
  // Ordinary HTTP requests are checked by the trial listener. Requests
  // inside a mux socket need the same check just before opening each stream.
  const check=deviceGuard(async()=>{
    const res=await fetch('/api/rtc/devices',{
      credentials:'same-origin',redirect:'error',cache:'no-store',signal:AbortSignal.timeout(8000),
    });
    if (!res.ok) {await res.body?.cancel();return null}
    return res.json();
  });
  consoleHost.beforeStream=async(path,pairs)=>{
    const headers=Object.fromEntries(new Headers(pairs));
    if (!await check(path,headers))return new Response(unavailable,{
      status:409,headers:{'content-type':'application/json','cache-control':'no-store'},
    });
  };
}


async function start() {
  const {flushSync}=await import('react-dom');
  consoleHost.access=installAccess(window,channel,flushSync);
  consoleHost.recovery=recoveryLoop(window,channel,consoleHost.access);
  window.addEventListener('pagehide',e=>{if(!e.persisted)consoleHost.recovery.dispose()});
  const features = await channel.environment;
  consoleHost.os = features.os;
  consoleHost.usb = location.origin==='http://127.0.0.1:17322' && features.os==='android';
  consoleHost.desktopNavigation = !!features.desktop;
  consoleHost.remoteLogin = ['android','ios'].includes(features.os);
  // A removed saved device can otherwise make an older RTC bootstrap
  // select the account's first online computer. Stop before mounting any
  // console components. An explicit choice in the RTC picker updates d.
  if(consoleHost.remoteLogin && channel.native){
    const requested=new URL(location.href).searchParams.get('d');
    const rtc=window.top.__llrtc;
    if(requested && rtc?.proto===1 && typeof rtc.state==='function' &&
        (!validDevice(requested) || rtc.state()?.def!==requested)){
      channel.publish('failure','device');
      const root=document.getElementById('root');
      const text=document.createElement('p');
      text.setAttribute('role','alert');
      text.textContent=navigator.language.startsWith('zh')?
        '所选电脑已不可用。请打开连接设置，登录后重新选电脑。':
        'The selected computer is unavailable. Open Connection and sign in to choose a computer.';
      root.append(text);
      return;
    }
  }
  if (features.exportFile && ['android','ios'].includes(features.os)) {
    consoleHost.exportFile = mobileExporter(channel);
  }
  consoleHost.desktopDownloads = await desktopDownloads(features, window, supported=>{
    consoleHost.pinnedDownloads = supported;
  });
  const {NativeLinks,isolatedHTML}=await import('./windows.jsx');
  const {ArtifactPreview}=await import('./ArtifactPreview.jsx');
  Object.assign(consoleHost,{NativeLinks,isolatedHTML,ArtifactPreview});
  const { Navigation, Location, Version, fileLocation } = await import('./navigation.jsx');
  const { TerminalReturn } = await import('./TerminalReturn.jsx');
  const { Conversation, Source } = await import('./surfaces.jsx');
  const { Identity, Composer, actorFrom, account, firstBinding, branchDraft, fileKey, clearIdentity, archiving, mutationLease, downloadLease } = await import('./recovery.jsx');
  Object.assign(consoleHost, { Navigation, Location, Version, fileLocation, Conversation, Source, TerminalReturn, Identity, Composer, actorFrom, account, firstBinding, branchDraft, fileKey, clearIdentity, archiving, mutationLease, downloadLease });
  await import('../../src-ui/main.jsx');
  await import('./studio.css');
}

start().catch(() => {
  channel.publish('failure', 'workspace');
  const root = document.getElementById('root');
  if (!root.hasChildNodes()) {
    const link = document.createElement('a');
    link.href = '/';
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    link.textContent = '工作区未能启动，打开经典版 · Open Classic';
    root.append(link);
  }
});
