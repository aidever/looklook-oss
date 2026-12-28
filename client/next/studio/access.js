// A classic window can sign out, change membership, or select a different
// device while the original composer stays mounted. Do not accept a single
// click or queued write from the old identity while checking on return.
export function installAccess(win,channel,flush) {
  const doc=win.document, html=doc.documentElement, root=doc.getElementById('root');
  let round=0, held=false, status, member, retry, restore;
  let retryTimer, rechecking=false, failures=0, canResume=false;
  const resetRetry=()=>{win.clearTimeout(retryTimer);retryTimer=undefined};
  const attachStatus=fn=>{status=fn;return ()=>{if(status===fn)status=null}};
  const attachMember=fn=>{member=fn;return ()=>{if(member===fn)member=null}};
  // Auto-focus in the iframe can move keystrokes out of the NSH search
  // field, even while its user is still typing. Check at callback time.
  function shellFocused() {
    if(held)return true;
    if(channel.native || win===win.parent)return false;
    try {
      const frame=win.frameElement;
      const active=win.parent.document.activeElement;
      if(frame?.inert)return true;
      if(!active || active===frame || active===win.parent.document.body)return false;
      return !!active.getClientRects().length && (active.isContentEditable ||
        active.matches('input, textarea, select, :focus-visible') || !!active.closest('[role="dialog"]'));
    } catch {return true}
  }
  function hold() {
    ++round;
    canResume=false;
    rechecking=false;
    failures=0;
    resetRetry();
    if (!held) restore=doc.activeElement;
    held=true;
    doc.activeElement?.blur?.();
    root.inert=true;
    html.setAttribute('data-next-covered','');
    doc.dispatchEvent(new Event('ll-cover'));
    channel.publish('checking',true);
  }
  function release() {
    resetRetry();
    rechecking=false;
    canResume=false;
    held=false;
    retry?.remove();
    root.inert=false;
    html.removeAttribute('data-next-covered');
    channel.publish('checking',false);
    const target=restore;
    restore=null;
    const sameField=target?.isConnected && target.getClientRects().length && !target.closest('[inert],[hidden]');
    const keyboard=!shellFocused() && win.matchMedia?.('(pointer:fine)').matches;
    if (keyboard && sameField && target.matches('textarea, input, [contenteditable=true]')) {
      target.focus({preventScroll:true});
    }
    doc.dispatchEvent(new CustomEvent('ll-cover',{detail:{restore:keyboard && sameField?target:null}}));
    win.dispatchEvent(new Event('focus'));
  }
  async function resume(automatic=false){
    if(!held || rechecking)return;
    canResume=true;
    if(doc.hidden)return;
    resetRetry();
    rechecking=true;
    if(!automatic)retry?.remove();
    const attempt=++round;
    channel.publish('checking',true);
    const verify=fn=>{if(attempt===round)flush(fn)};
    const check=async()=>{
      if(status && !await status({verify}))throw Error('status unavailable');
      if(attempt!==round)return;
      if(member && !await member({verify}))throw Error('identity unavailable');
    };
    let timer, failed=false;
    try{
      await Promise.race([check(),new Promise((_,reject)=>{
        timer=win.setTimeout(()=>reject(Error('timeout')),15000);
      })]);
      if(attempt===round)release();
    }catch{
      if(attempt!==round)return;
      failed=true;
      ++round;
      channel.publish('checking','failed');
      // Keep this dialog outside the inactive React root. It also works when the
      // app has lost its host, or an older host ignores the checking state.
      if(retry?.isConnected)return;
      retry=doc.createElement('dialog');
      retry.className='next-reconnect';
      const en=doc.documentElement.lang.startsWith('en');
      const text=doc.createElement('p');
      text.textContent=en?'Unable to check your account.':'暂时无法核对当前账号，请检查电脑连接。';
      const button=doc.createElement('button');
      button.type='button';
      button.className='btn btn-primary';
      button.textContent=en?'Reconnect':'重新连接';
      button.onclick=()=>{failures=0;void resume()};
      retry.append(text,button);
      retry.oncancel=e=>e.preventDefault();
      doc.body.append(retry);
      retry.showModal();
    }finally{
      win.clearTimeout(timer);
      if(failed && held && canResume && rechecking){
        rechecking=false;
        if(!doc.hidden && win.navigator?.onLine!==false && failures<5){
          retryTimer=win.setTimeout(()=>void resume(true),Math.min(15000,1000*2**failures++));
        }
      }
    }
  }
  const recheck=()=>{if(held && canResume && !doc.hidden){failures=0;void resume(true)}};
  win.addEventListener('online',recheck);
  doc.addEventListener('visibilitychange',recheck);
  win.addEventListener('pagehide',e=>{
    resetRetry();
    if(!e.persisted){
      ++round;canResume=false;
      win.removeEventListener('online',recheck);
      doc.removeEventListener('visibilitychange',recheck);
    }
  });
  channel.listen('covered',value=>{
    if(value===true)hold();
    if(value===false)void resume();
  });
  // A previously opened Classic tab can change accounts any number of times.
  // Native hosts report coverage explicitly, including for an in-app panel.
  if(!channel.native){
    // Classic can also open in a separate window. Both documents may stay
    // visible. Once a separate window has been observed the user can switch
    // back to it repeatedly without clicking Classic again.
    const top=win.parent;
    const link=top.document.getElementById('classic-link');
    let leaving=false,separate=false,away=false,picker=false;
    const visibility=()=>{
      leaving=away=picker=false;
      if(doc.hidden)hold();else void resume();
    };
    const outside=()=>{
      if(picker || !(leaving || separate))return;
      win.setTimeout(()=>{
        if(picker || !(leaving || separate) || away || doc.hidden || top.document.hasFocus())return;
        leaving=false;
        away=separate=true;
        // Also invalidate an in-flight check from a previous return. A late
        // response must never unlock the workspace after a second departure.
        hold();
      },0);
    };
    const back=()=>{
      if(doc.hidden || !top.document.hasFocus())return;
      picker=false;
      if(!away)return;
      away=false;
      void resume();
    };
    const focused=()=>{
      back();
      if(away)win.setTimeout(back,0);
    };
    const stay=()=>{leaving=false;back()};
    const handoff=()=>{
      if(doc.hidden){if(!held)hold();return}
      leaving=true;
      outside();
    };
    // A file chooser may take focus for its entire lifetime. Do not make
    // its own upload stale. A hidden tab still goes through the full check.
    doc.addEventListener('click',e=>{
      if(e.target?.matches?.('input[type=file]'))picker=true;
    },true);
    const pickerDone=()=>{picker=false};
    doc.addEventListener('change',pickerDone,true);
    doc.addEventListener('cancel',pickerDone,true);
    link?.addEventListener('click',handoff);
    link?.addEventListener('auxclick',handoff);
    for(const target of new Set([win,top])){
      target.addEventListener('blur',outside);
      target.addEventListener('focus',focused);
      target.addEventListener('pointerdown',stay,true);
      target.addEventListener('keydown',stay,true);
    }
    doc.addEventListener('visibilitychange',visibility);
    win.addEventListener('pageshow',e=>{if(e.persisted && !doc.hidden){hold();void resume()}});
    channel.listen('leaving',handoff);
    // This document can be replaced while the NSH host stays mounted.
    win.addEventListener('pagehide',event=>{
      if(event.persisted)return;
      link?.removeEventListener('click',handoff);
      link?.removeEventListener('auxclick',handoff);
      top.removeEventListener('blur',outside);
      top.removeEventListener('focus',focused);
      top.removeEventListener('pointerdown',stay,true);
      top.removeEventListener('keydown',stay,true);
    });
  }
  const lease=()=>{
    const issued=round;
    return ()=>!held && issued===round;
  };
  const retryRead=async()=>{
    if(held)return recheck();
    const current=lease();
    const verify=fn=>{if(current())flush(fn)};
    if(status && !await status({verify}))return;
    if(current() && member)await member({verify});
  };
  return {attachStatus,attachMember,blocked:()=>held,lease,shellFocused,
    retry:()=>retryRead().catch(()=>{})};
}
