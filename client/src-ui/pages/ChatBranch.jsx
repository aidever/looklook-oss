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
  const [interrupted,setInterrupted] = useState(false);
  const current = () => live.current && (!source.current || source.current());
  useLayoutEffect(()=>{
    live.current = true;
    const check = () => { if (!current()) setInterrupted(true); };
    check();
    document.addEventListener('ll-cover',check);
    return () => {
      live.current = false;
      document.removeEventListener('ll-cover',check);
    };
  },[source]);
  const path = '/instances/'+encodeURIComponent(source.id)+'/chat/branch';
  // On a supported gateway GET succeeds even for an original conversation
  // (the response is JSON null). Never discover support by submitting a copy.
  const [checked,error,retry,checking] = useLoad(async () => {
    if (!current()) return null;
    await deviceApi(device).get(path);
    return current() ? {device,path} : null;
  }, [device,path,source]);
  const available = !checking && !error && checked?.path === path && checked.device === device;
  const [failed,setFailed] = useState(null);
  const [native,setNative] = useState(false);
  const [edit,setEdit] = useState(false);
  const [isolated,setIsolated] = useState(false);
  const [collaborate,setCollaborate] = useState(false);
  const [busy,setBusy] = useState(false);
  const [attempt,setAttempt] = useState(null);
  if (interrupted) {
    return <Modal open showClose title={t('chat.branch')} onClose={onClose}>
      <p role="status">{t(attempt ? 'chat.branch_check_copy' : 'chat.branch_choose_again')}</p>
      <Button onClick={onClose}>{t('action.close')}</Button>
    </Modal>;
  }
  if (!available) {
    return <Modal open showClose title={t('chat.branch')} onClose={onClose}>
      {checking || !error ? <p role="status">{t('common.loading')}</p> : <>
        {error.status === 404 ? <p role="status">{t('chat.branch_unavailable')}</p> : <ErrorNote error={error}/>}
        <Button variant="ghost" onClick={retry}>{t('crash.retry')}</Button>
      </>}
    </Modal>;
  }
  const create = async () => {
    if (busy) return;
    if (!current()) return setInterrupted(true);
    setBusy(true);
    setFailed(null);
    const request = attempt || {operation: Array.from(crypto.getRandomValues(new Uint8Array(16)),n=>n.toString(16).padStart(2,'0')).join(''),
      key:source.item.key,session:source.session,edit,isolated,collaborate,native};
    setAttempt(request);
    try {
      const next = await deviceApi(device).post(path,request);
      if (!live.current) return;
      if (!current()) return setInterrupted(true);
      if (typeof next?.id !== 'string' || !next.id || next.id === source.id) throw new Error('Invalid branch receipt');
      rememberTerminals(device,[next]);
      if (edit && !writeDraft(next.id,source.item.text,[],next,device)) toast(t('chat.branch_keep_draft'));
      store?.rememberItem?.(next,device);
      store?.reload();
      onClose();
      router.navigate(sessionDestination(router,next.id));
    } catch (err) {
      if (!live.current) return;
      if (!current()) return setInterrupted(true);
      setFailed(err);
      setBusy(false);
    }
  };
  return <Modal open showClose title={t('chat.branch')} onClose={()=>!busy && onClose()}>
    <p>{t('chat.branch_hint')}</p>
    <div style={{display:'grid',gap:12,marginBlock:18}}>
      {source.agentId==='codex' && source.item.k==='assistant' && <label><input type="checkbox" disabled={!!attempt} checked={native} onChange={e=>setNative(e.target.checked)}/> {t('chat.branch_native')}</label>}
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
