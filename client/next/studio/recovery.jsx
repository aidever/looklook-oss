import { Fragment, useEffect, useLayoutEffect, useMemo, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import { useMeState, can } from '../../src-ui/shared/me.jsx';
import { useSessions } from '../../src-ui/shared/sessions.jsx';
import { useStatus } from '../../src-ui/App.jsx';
import { useDevices } from '../../src-ui/shared/devices.jsx';
import { ownDevice, terminalDevice } from '../../src-ui/shared/api.js';
import { copyText, showManualCopy } from '../../src-ui/shared/chatCopy.js';
import { useToast } from '../../src-ui/shared/ui.jsx';
import { getDraft, putDraft, dropDraft } from '../../src-ui/files/drafts.js';
import { useFirstSend } from '../../src-ui/shared/firstSend.js';
import { clearDownloadSession, saveExport } from '../../src-ui/shared/DownloadManager.jsx';
import { actorFrom, recoveryStore, sessionScope } from './recovery.js';
import { channel } from './channel.js';
import { consoleHost } from '../../src-ui/shared/consoleHost.js';
import { clearSnapshot } from '../../src-ui/shared/snapshot.js';

const bucket='next-receipt';
let storage;
try {storage=window.localStorage} catch { /* memory only */ }
const store=recoveryStore({storage,backup:(key,items)=>putDraft(bucket,key,items),forget:key=>dropDraft(bucket,key)});
store.sweep();
window.addEventListener('storage', e=>{
  if(!e.key || e.key.startsWith('looklook.next.receipt.'))store.update();
});
let identity='',lastViewer='',generation=0,viewerGeneration=0;
const available=()=>Boolean(identity) && !consoleHost.access.blocked();
export function clearIdentity(){
  viewerGeneration++;
  lastViewer='';
  clearDownloadSession();
  clearSnapshot();
  window.dispatchEvent(new Event('ll-next-viewer'));
}
export function mutationLease(){
  const visible=consoleHost.access.lease();
  const issued=generation;
  return ()=>visible() && available() && issued===generation;
}
// A batch of reads stays on its original device. Rebuilding the picker for
// another computer is fine once the same viewer is verified there. A changed
// viewer (even A → B → A) or an unverified window ends the batch.
export function downloadLease(){
  const visible=consoleHost.access.lease();
  const issued=viewerGeneration;
  return ()=>visible() && available() && issued===viewerGeneration;
}
export function archiving(item,device){
  const target=device || terminalDevice(item.id) || ownDevice() || 'self';
  const scope=sessionScope(identity,target,item);
  // Keep receipts of unverified sends available for their own retention
  // period. Only remove a draft belonging to this exact deleted generation.
  return ()=>{if(scope && item.created_at)store.discard('looklook.next.looklook.chat-draft.'+scope)};
}
const account=(me,status)=>me.nextAccount && JSON.stringify([me.nextAccount,status?.account?.session?.user?.id || (status?.account?.logged_in ? '' : status?.hostname||'')]);
export function fileKey(me,status,dev){
  return JSON.stringify([account(me,status),dev && dev!=='self'?dev:ownDevice()||status?.account?.session?.device_id||'self']);
}
const deviceId=(device,devices)=>!device || device==='self' ? devices.pinned || devices.def || 'self' : device;
const scopeOf=(me,status,devices,row,device)=>sessionScope(account(me,status),deviceId(device,devices),row);
export {actorFrom, account};

// A changed actor invalidates mounted forms, the reader, leases and first-send
// waits. Transient status refreshes for the same actor leave them mounted.
export function Identity({children}) {
  const {me,verified,reload,ready}=useMeState();
  const {status}=useStatus();
  const {i18n}=useTranslation();
  const en=i18n.language.startsWith('en');
  const key=verified ? account(me,status) : '';
  useLayoutEffect(()=>{
    if (!key) return;
    const viewer=JSON.stringify([key,me.role]);
    if(lastViewer && lastViewer!==viewer)clearIdentity();
    lastViewer=viewer;
    identity=key;
    channel.publish('identity',true);
    return ()=>{
      identity='';
      generation++;
      channel.publish('identity',false);
      window.dispatchEvent(new Event('ll-downloads-reset'));
    };
  },[key,me.role]);
  if (!ready) return null;
  if (!key) return <main className="shell stack" role="alert">
    <p>{en?'Could not verify the current account.':'未能核对当前账号，请检查电脑连接。'}</p>
    <button type="button" className="btn btn-primary" onClick={reload}>{en?'Retry':'重试'}</button>
  </main>;
  return <Fragment key={key+me.role}>{children}</Fragment>;
}

export function firstBinding(me,status,devices,row,device) {
  const lease=generation;
  const who=account(me,status);
  const target=deviceId(device,devices);
  const scope=scopeOf(me,status,devices,row,device);
  const current=inst=>lease===generation && who===identity && deviceId(terminalDevice(row.id),devices)===target &&
    (!inst || (inst.id===row.id && (!row.created_at || inst.created_at===row.created_at)));
  return (client,text,files,skills)=>Object.assign(
    store.receipt(scope,client,'waiting',text,files,true,skills)||{}, {current,paused:consoleHost.access.blocked,canWrite:inst=>current(inst) && available()});
}

export function branchDraft(me,status,devices,row,device,text) {
  return store.prefill(scopeOf(me,status,devices,row,device),text);
}

function SavedFiles({record,en}) {
  const [links,setLinks]=useState(null);
  useEffect(()=>{
    let stopped=false, urls=[];
    getDraft(bucket,record.key).then(data=>{
      if(stopped)return;
      if(!Array.isArray(data?.text)){setLinks([]);return}
      urls=data.text.filter(f=>f instanceof File).map(file=>({file,name:file.name,url:URL.createObjectURL(file)}));
      setLinks(urls);
    });
    return ()=>{stopped=true;urls.forEach(x=>URL.revokeObjectURL(x.url))};
  },[record.key]);
  return <div>{en?'Attachments':'附件'} · {record.files.join('、')}
    {links && links.length<record.files.length && <div role="status">{en?'Some files are unavailable here. Choose the originals again.':'部分附件未能保存在本机，请重新选择原文件。'}</div>}
    {links?.map(({name,url,file})=><a className="btn btn-sm btn-plain" key={url} href={url} download={name}
      onClick={e=>{e.preventDefault();saveExport(file,name)}}>{en?'Download':'下载'} {name}</a>)}
  </div>;
}
function Notice({record,en}) {
  const toast=useToast();
  const [open,setOpen]=useState(false);
  const copy=async()=>{
    if(await copyText(record.text)) toast(en?'Copied':'已复制','ok');
    else showManualCopy(record.text);
  };
  const title=record.kind==='parallel' ? (en?'Another tab edited this draft. Your copy is here.':'另一窗口也编辑了草稿，已另存本窗口的内容。') :
    record.kind==='unsent' ? (en?'This message could not be sent.':'这条消息未送达。') :
    record.kind==='waiting' ? (en?'Next may still be waiting to send your first message. Check before sending again.':'首句可能还在原窗口等待发送，请先核对。') :
    (en?'Delivery is unconfirmed. Check the conversation before sending again.':'发送结果待核对。请先检查对话，避免重复发送。');
  return <section className="next-receipt" role="status">
    <div>{title} {record.volatile && (en?'Kept in this window only.':'仅本窗口保留。')}</div>
    <button type="button" className="btn btn-sm btn-plain" aria-expanded={open} onClick={()=>setOpen(!open)}>
      {open ? (en?'Collapse':'收起') : (en?'Check message':'核对原文')}</button>
    {open && <>
      <div>{new Date(record.at).toLocaleString()}</div>
      {record.text && <pre>{record.text}</pre>}
      {record.quoted && <div>{en?'This message included a selection. Check the original conversation for the quoted text.':'这条消息含有引用，请在原对话中核对引用内容。'}</div>}
      {record.skills?.length>0 && <div>{record.skills.join(' · ')}</div>}
      {record.files?.length>0 && <SavedFiles record={record} en={en}/>}
      {record.text && <button type="button" className="btn btn-sm btn-secondary" onClick={copy}>{en?'Copy text':'复制原文'}</button>}
      <button type="button" className="btn btn-sm btn-plain" onClick={()=>store.discard(record.key)}>
        {en?'Checked, remove local copy':'已核对，清除此备份'}</button>
    </>}
  </section>;
}

export function Composer({component:Component,item,sourceDevice,...props}) {
  const {id,active}=props;
  const {me}=useMeState();
  const {status}=useStatus();
  const devices=useDevices();
  const sessions=useSessions();
  const {i18n}=useTranslation();
  const en=i18n.language.startsWith('en');
  const first=useFirstSend(id);
  const toast=useToast();
  const row=item || sessions?.byId(id);
  const target=deviceId(sourceDevice || sessions?.ownerOf(id) || terminalDevice(id),devices);
  const who=account(me,status);
  const visible=!!row && can(me,'read_session',row) && (!sessions?.byId(id) || sessions.isFresh(id));
  const scope=sessionScope(who,target,row || {id});
  const draft=useMemo(()=>store.open(scope),[scope]);
  const ver=useSyncExternalStore(store.subscribe,store.version);
  const receipts=useMemo(()=>visible ? store.list(scope) : [],[scope,ver,visible]);
  const [sending,setSending]=useState(null);
  const review=receipts.filter(r=>r.client!==first?.clientId && r.client!==sending);
  const state=first && first.state!=='sent' ? first.state : sending ? 'sending' : review.length?'unknown':'';
  useLayoutEffect(()=>{
    if (!active) return;
    channel.publish('pending',state);
    return ()=>channel.publish('pending','');
  },[active,state]);
  const canSend=text=>{
    if (!available() || !who || who!==identity || deviceId(terminalDevice(id),devices)!==target ||
        (devices.multi && !terminalDevice(id)) || (row && !can(me,'write_session',row))) {
      toast(en?'The target changed. Open the session again.':'当前账号或电脑已变化，请重新打开会话。','error');
      return false;
    }
    if(!draft.blocked(text))return true;
    toast(en?'Verify the previous delivery first.':'请先核对上一条消息的发送结果。','error');
    return false;
  };
  return <>
    {active && review.length>0 && <div className="next-receipts">
      {review.map(r=><Notice key={r.key} record={r} en={en}/>)}
    </div>}
    <Component key={scope} {...props} recovery={{draft,canSend,setSending,historyKey:'looklook.next.history.'+JSON.stringify([who,target])}}/>
  </>;
}
