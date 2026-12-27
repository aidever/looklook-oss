import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useMeState } from '../../src-ui/shared/me.jsx';
import { useSessions } from '../../src-ui/shared/sessions.jsx';
import { useRouter } from '../../src-ui/shared/router.jsx';
import { useStatus } from '../../src-ui/App.jsx';
import { channel } from './channel.js';
import { timeline, changeRange } from './timeline.js';

const ticket = () => crypto.getRandomValues(new Uint32Array(4)).join('-');
const hasPrompt = () => !!document.querySelector('dialog[open],[role=dialog],[role=menu],.chat-suggest-list');

export function Conversation({id, view, items, phase, pending, more, loadOlder, agent, translator, online, waiting}) {
  const sessions = useSessions();
  const { me, verified } = useMeState();
  const { path } = useRouter();
  const allowed = verified && !me.login_required && sessions?.isFresh(id) && !sessions.offline(id)
    && (path==='/s/'+id || path==='/t/'+id) && !pending && !waiting && online
    && (phase==='idle' || phase==='running');
  const key = useMemo(ticket,[sessions?.focusScope,id,allowed]);
  const [opened,setOpened] = useState(null);
  const current = useRef();
  current.current = { items, more, loadOlder, agent, phase, translator };
  const active = allowed && opened === key;
  useLayoutEffect(()=>{
    if (!allowed) return;
    channel.publish('readable', {key,id});
    const off = channel.listen('read',v=>{
      if (v?.key !== key) return;
      // A menu may have opened while the reader bundle was in flight.
      if (v.action==='open' && !hasPrompt()) setOpened(key);
      if (v.action==='close') setOpened(null);
      if (v.action==='older' && current.current.more) void current.current.loadOlder();
    });
    return ()=>{off();channel.publish('readable',null)};
  },[allowed,key,id]);

  // Keep the real composer mounted in place. If a menu, prompt or approval
  // needs that space, give the full viewport back before it can be obscured.
  useLayoutEffect(()=>{
    if (!active) return;
    const column = view.current?.querySelector(':scope > .chat-col');
    const dock = column?.querySelector(':scope > .chat-dock');
    const main = column?.querySelector(':scope > .chat-main');
    if (!dock || !main || hasPrompt()) {setOpened(null);return}
    // The browser searches both the NSH text and the covered frame. Remove
    // this conversation's history from find, focus and accessibility while
    // retaining its scroll geometry and the adjacent live composer.
    const mute = !channel.native && !main.hasAttribute('inert');
    if (mute) main.setAttribute('inert','');
    // The phone's one-time terminal tip points up across the boundary
    // between the reader and the live composer. Keep it unacknowledged
    // until the user returns to the full conversation.
    document.documentElement.setAttribute('data-next-reading','');
    const leave=()=>setOpened(null);
    let previous = -1;
    const measure=()=>{
      const rect = dock.getBoundingClientRect();
      const height = Math.ceil(window.innerHeight-rect.top);
      if (!rect.height || height <= 0 || rect.top < 165) {leave();return}
      if (height !== previous) channel.publish('dock',{key,height});
      previous = height;
    };
    const pointer = e=>{
      if (e.target.closest('textarea,.chat-send')) return;
      leave();
    };
    // Tab from the shell can reach a workspace tab before this frame sees
    // any keydown. Reveal it without moving focus or suppressing the key.
    const focus = e=>{if (!dock.contains(e.target) && e.target!==document.body) leave()};
    const keyboard = e=>{
      const jump = e.altKey && !e.ctrlKey && !e.metaKey && (e.key==='ArrowUp' || e.key==='ArrowDown');
      if (e.key==='Escape'||e.key==='Tab'||jump) leave();
    };
    const observer = new ResizeObserver(measure);
    observer.observe(dock);
    const modal = new MutationObserver(()=>{if (hasPrompt()) leave()});
    modal.observe(document.body,{childList:true,subtree:true});
    window.addEventListener('resize',measure);
    document.addEventListener('pointerdown',pointer,true);
    document.addEventListener('focusin',focus,true);
    document.addEventListener('keydown',keyboard,true);
    measure();
    return ()=>{
      document.documentElement.removeAttribute('data-next-reading');
      if (mute) main.removeAttribute('inert');
      observer.disconnect(); modal.disconnect();
      window.removeEventListener('resize',measure);
      document.removeEventListener('pointerdown',pointer,true);
      document.removeEventListener('focusin',focus,true);
      document.removeEventListener('keydown',keyboard,true);
      channel.publish('reading',null);
      channel.publish('dock',null);
    };
  },[active,key,view]);

  // Schedule at most one trailing paint during a stream. Idle conversations
  // have no polling timer and do no serialization work.
  const paint = useRef();
  useLayoutEffect(()=>{
    if (!active) return;
    let last='',timer;
    const render=()=>{
      timer=null;
      const data = current.current;
      const {rows,capped} = timeline(data.items,data.translator);
      const payload = {key,id,rows,capped,agent:data.agent,live:data.phase==='running',more:!!data.more && !capped};
      const encoded = JSON.stringify(payload);
      if (last !== encoded) {last=encoded;channel.publish('reading',payload)}
    };
    paint.current=()=>{if (!timer) timer=setTimeout(render,95)};
    render();
    return ()=>{clearTimeout(timer);paint.current=null};
  },[active,key,id]);
  useLayoutEffect(()=>{paint.current?.()},[items,phase,more,translator,agent]);
  return null;
}

// Edits land in the current CodeMirror transaction, never as an API call.
// Another file, reloaded document or intervening edit invalidates this lease.
// The workspace's ordinary save, undo and if_mtime conflict handling stay intact.
export function Source({cm,device,path,name,original,editing,active,base,mtime}) {
  const {me,verified}=useMeState();
  const {stale}=useStatus();
  const enabled=active && verified && !stale && !me.login_required;
  useEffect(()=>{
    if (!enabled) return;
    const target=cm.current?.view();
    if (!target || target.state.doc.length>450000 || original?.length>450000) return;
    const key=ticket();
    const cache='looklook.next.edit.'+JSON.stringify([device,path]);
    const remove=()=>{try{sessionStorage.removeItem(cache)}catch{ /* private browsing */ }};
    function backup() {
      if(!editing || target.state.readOnly)return null;
      try {
        const saved=JSON.parse(sessionStorage.getItem(cache));
        if (typeof saved?.text!=='string' || saved.text.length>450000 || Date.now()-saved.at>7*86400000) return null;
        return {text:saved.text,conflict:saved.base!==doc.toString() || saved.mtime!==mtime};
      } catch {return null}
    }
    let doc;
    const ready = () => Boolean(target.dom.isConnected && target.dom.getClientRects().length && cm.current?.view()===target);
    const off=channel.listen('source',v=>{
      if (!v || v.key!==key) return;
      if (!ready()) {channel.publish('editor',null);return}
      if (v.action==='open') {
        doc=target.state.doc;
        channel.publish('editor',{key,name,text:doc.toString(),original:original ?? base,editable:editing && !target.state.readOnly,compare:original!=null,backup:backup()});
      } else if(v.action==='stash' && doc && editing && !target.state.readOnly && typeof v.text==='string' && v.text.length<=450000) {
        if (v.text===doc.toString()) remove();
        else try {sessionStorage.setItem(cache,JSON.stringify({text:v.text,base:doc.toString(),mtime,at:Date.now()}))}
        catch {channel.publish('storageError',key)}
      } else if (v.action==='apply' && doc) {
        if (!editing || target.state.readOnly || doc!==target.state.doc || typeof v.text!=='string' || v.text.length>450000) {
          channel.publish('conflict',key);
          return;
        }
        const changes=changeRange(doc.toString(),v.text);
        if (changes) target.dispatch({changes});
        remove();
        doc=null;
        channel.publish('applied',key);
        channel.publish('editor',null);
        target.focus();
      } else if (v.action==='close' || v.action==='discard') {
        if (v.action==='discard') remove();
        doc=null;
        channel.publish('editor',null);
      }
    });
    channel.publish('source',{key,name,editing});
    return ()=>{off();channel.publish('source',null);channel.publish('editor',null);channel.publish('conflict',null)};
  },[enabled,cm,device,path,name,original,editing,base,mtime,me.nextAccount]);
  return null;
}
