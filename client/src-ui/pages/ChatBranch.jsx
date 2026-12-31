import { createContext, useContext, useLayoutEffect, useRef, useState } from 'react';
import { GitFork } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { deviceApi, rememberTerminals } from '../shared/api.js';
import { Button, ErrorNote, Modal, useLoad, useToast } from '../shared/ui.jsx';
import { useRouter } from '../shared/router.jsx';
import { isTouch } from '../shared/KeyBar.jsx';
import { formatTime } from '../shared/time.js';

// Preserve the full-page terminal route in standalone windows, including
// desktop pop-outs. The tabbed workspace keeps its own tab history.
export function sessionDestination(router,id) {
  return (isTouch() || router.path.startsWith('/t/') ? '/t/' : '/s/') + encodeURIComponent(id);
}

export const BranchContext = createContext(null);

export function BranchButton({item}) {
  const copy = useContext(BranchContext);
  const {t} = useTranslation();
  return copy && item?.key ? <button type="button" className="btn btn-plain btn-icon"
    title={t('chat.branch')} aria-label={t('chat.branch')} onClick={()=>copy(item)}>
    <GitFork size={14} aria-hidden="true"/>
  </button> : null;
}

export function BranchDialog({source,device,store,onClose,writeDraft}) {
  const {t} = useTranslation();
  const router = useRouter();
  const toast = useToast();
  const live = useRef(false);
  useLayoutEffect(()=>{
    live.current = true;
    return () => {
      live.current = false;
    };
  },[source]);
  const path = '/instances/'+encodeURIComponent(source.id)+'/chat/branch';
  const [edit,setEdit] = useState(source.item.k === 'user' && !!source.item.text);
  const [revision,setRevision] = useState(0);
  const query = new URLSearchParams({key:source.item.key, session:source.session, edit:String(edit)});
  const [checked,error,retry,checking] = useLoad(async () => {
    if (!live.current) return null;
    const info = await deviceApi(device).get(path + '?' + query);
    return live.current ? {device,path,edit,revision,preview:info?.preview} : null;
  }, [device,path,source,edit,revision]);
  const available = !checking && !error && checked?.path === path && checked.device === device && checked.edit === edit && checked.revision === revision;
  const range = checked?.preview;
  const selected = source.item.k === 'user' ? source.item.text :
    source.item.blocks?.filter(b=>b.t==='text').map(b=>b.text).join(' ');
  const [failed,setFailed] = useState(null);
  const [native,setNative] = useState(false);
  const [isolated,setIsolated] = useState(false);
  const [collaborate,setCollaborate] = useState(false);
  const [busy,setBusy] = useState(false);
  const [attempt,setAttempt] = useState(null);
  if (!available) {
    return <Modal open showClose title={t('chat.branch')} onClose={onClose}>
      {checking || !error ? <p role="status">{t('common.loading')}</p> : <>
        {error.status === 404 ? <p role="status">{t('chat.branch_unavailable')}</p> : <ErrorNote error={error}/>}
        <Button variant="ghost" onClick={retry}>{t('crash.retry')}</Button>
      </>}
    </Modal>;
  }
  const create = async () => {
    if (busy || !live.current) return;
    setBusy(true);
    setFailed(null);
    const request = attempt || {operation: Array.from(crypto.getRandomValues(new Uint8Array(16)),n=>n.toString(16).padStart(2,'0')).join(''),
      key:source.item.key,session:source.session,preview:range?.version,edit,isolated,collaborate,native};
    setAttempt(request);
    try {
      const next = await deviceApi(device).post(path,request);
      if (!live.current) return;
      if (typeof next?.id !== 'string' || !next.id || next.id === source.id) throw new Error('Invalid branch receipt');
      rememberTerminals(device,[next]);
      if (native && !next.branch_native) toast(t('chat.branch_fallback'));
      if (edit) {
        const draft = writeDraft(next.id,source.item.text);
        if (draft === 'existing') toast(t('chat.branch_keep_draft'));
        if (draft === 'conflict') toast(t('chat.draft_conflict'), 'error');
      }
      store?.rememberItem?.(next,device);
      store?.reload();
      onClose();
      router.navigate(sessionDestination(router,next.id));
    } catch (err) {
      if (!live.current) return;
      setBusy(false);
      if (err.code === 'CHAT_EDIT_STALE') {
        setAttempt(null);
        setNative(false);
        setRevision(n => n + 1);
      } else {
        setFailed(err);
      }
    }
  };
  return <Modal open showClose title={t('chat.branch')} onClose={()=>!busy && onClose()}>
    {selected && <blockquote style={{overflowWrap:'anywhere',marginInline:0}}>{selected.slice(0,180)}{selected.length>180?'…':''}</blockquote>}
    {revision > 0 && <p role="alert">{t('chat.branch_updated')}</p>}
    <p>{t('chat.branch_hint')}</p>
    {!native && (range ? <div role="status" className="small">
      <strong>{t('chat.branch_range',{n:range.count})}</strong>
      {edit && <p>{t('chat.branch_draft_hint')}</p>}
      {range.partial && <p>{t('chat.branch_cut')}</p>}
      {range.first && <p style={{overflowWrap:'anywhere'}}>{t('chat.branch_start',{text:range.first})}</p>}
    </div> : <p className="small muted">{t('chat.branch_legacy')}</p>)}
    <div style={{display:'grid',gap:12,marginBlock:18}}>
      {source.agentId==='codex' && source.item.k==='assistant' && (range?.native === false ? <span className="small muted">{t('chat.branch_no_native')}</span> : <label><input type="checkbox" disabled={!!attempt} checked={native} onChange={e=>setNative(e.target.checked)}/> {t('chat.branch_native')}</label>)}
      {source.item.k==='user' && <label><input type="checkbox" disabled={!!attempt} checked={edit} onChange={e=>setEdit(e.target.checked)}/> {t('chat.branch_edit')}</label>}
      <label><input type="checkbox" disabled={!!attempt} checked={isolated} onChange={e=>setIsolated(e.target.checked)}/> {t('chat.branch_files')}</label>
      <label><input type="checkbox" disabled={!!attempt} checked={collaborate} onChange={e=>setCollaborate(e.target.checked)}/> {t('chat.branch_super')}</label>
    </div>
    {failed?.status === 404 ? <p role="alert">{t('chat.branch_unavailable')}</p> : <ErrorNote error={failed}/>}
    <Button busy={busy} onClick={create}>{t(failed ? 'crash.retry' : 'chat.branch')}</Button>
  </Modal>;
}

export function BranchHistory({id,device}) {
  const { t } = useTranslation();
  const router = useRouter();
  const [data,error,reload] = useLoad(()=>deviceApi(device).get('/instances/'+id+'/chat/branch'),[id,device]);
  if (error) return <Button variant="ghost" onClick={reload}>{t('chat.branch_retry')}</Button>;
  if (!Array.isArray(data?.messages)) return null;
  return <details className="chat-branch-history">
    <summary>{t('chat.branch_from',{name:data.name})} · {data.ts && formatTime(data.ts)} · {t(data.isolated?'chat.branch_independent':'chat.branch_shared')}</summary>
    <p>{t(data.native?'chat.branch_full':'chat.branch_text')}</p>
    <Button variant="ghost" onClick={()=>router.navigate(sessionDestination(router,data.from))}>{t('chat.branch_return')}</Button>
    {(data.partial || data.images>0) && <p>{t('chat.branch_partial')}</p>}
    {data.messages.map((m,i)=><p key={i} style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}><strong>{m.role==='user' ? t('chat.branch_user') : 'AI'}</strong>　{m.text}</p>)}
  </details>;
}
