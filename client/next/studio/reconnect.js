// A fresh subscription must confirm its own snapshot. Give slow computers
// time to load history, then retry increasingly slowly until a new wake.
export const streamPolicy={
  snapshotMs:18000,
  retryMs:failures=>Math.min(30000,400*2**Math.min(7,failures)),
};

// A foreground change, WebView network callback and RTC recovery often
// describe the same event. Only the current workspace can choose a device.
// This coordinator dispatches reads, never user actions or page reloads.
export function recoveryLoop(win, channel, access) {
  const doc=win.document;
  const needsNetwork=!['127.0.0.1','localhost','[::1]'].includes(win.location?.hostname);
  const offlineNow=()=>needsNetwork && win.navigator.onLine===false;
  const unavailable=()=>doc.hidden || offlineNow() || access.blocked();
  let visible, timer, force=false, generation=0, flight, queued=false;
  let disconnected=false, verify=false, disappeared=0, last=0, hiddenAt=0, disposed=false;
  let pullDone, lastKind=win.navigator.connection?.type;
  let failures=0, lastStream='', streamTimer, observed;
  const watchers=new Set();
  const currentChat=()=>visible?.session && [...watchers].find(item=>
    item.id===visible.session && (!item.device || item.device===visible.device));
  const report=next=>{
    if(!disposed && lastStream!==next){lastStream=next;channel.publish('stream',next)}
  };
  const publish=()=>{
    const chat=currentChat();
    if(observed===chat)return;
    observed=chat;
    // Replacing a React subscription or opening a different chat is not a
    // connection fault. Disable writes immediately, debounce only the icon.
    win.clearTimeout(streamTimer);
    if(chat && !chat.live && !chat.denied){
      streamTimer=win.setTimeout(()=>report('lost'),550);
    } else report(chat?.live?'ready':'');
  };
  const scopeChanged=(a,b)=>!a || !b || a.device!==b.device || a.link!==b.link || a.scope!==b.scope || a.session!==b.session;
  const finishPull=()=>{pullDone?.();pullDone=undefined};
  const cancel=()=>{win.clearTimeout(timer);timer=undefined;queued=force=false;generation++;flight=undefined;finishPull()};
  const schedule=(manual=false,delay=180)=>{
    if(disposed || unavailable())return;
    if(!visible) {if(manual || disconnected || verify)access.retry?.();return}
    force ||= manual;
    if(flight){queued ||= manual;return}
    if(timer && !manual)return;
    win.clearTimeout(timer);
    const age=Date.now()-last;
    timer=win.setTimeout(run,Math.max(delay,manual?0:Math.min(1100,1100-age)));
  };
  async function run() {
    timer=undefined;
    if(unavailable() || !visible || disposed || flight){finishPull();return}
    const task={}, round=generation, manual=force;
    force=false;
    flight=task;
    last=Date.now();
    const latest=()=>!disposed && !unavailable() && generation===round && flight===task;
    const target=visible.link || visible.device;
    let deadline;
    const expired=new Promise((_,reject)=>{deadline=win.setTimeout(()=>reject(Error('timeout')),9000)});
    try {
      let rtc;
      try {rtc=win.top.__llrtc}catch{}
      // refresh() without an id is destructive. The device-specific overload
      // preserves the current iframe, multiplexed connections and composer.
      if(target && rtc && (manual || disconnected || visible.broken)){
        const request=(manual || disconnected) && typeof rtc.refresh==='function' ? rtc.refresh(target):rtc.retry?.(target);
        if(request)await Promise.race([request,expired]);
      }
      if(!latest())return;
      const current=visible;
      const chat=currentChat();
      // The transport may have restored itself during the RTC probe.
      // Keep that fresh stream, even if another wake signal arrives late.
      if(chat && !chat.denied && (!chat.live || disconnected || disappeared>25000))
        chat.retry(manual && !chat.live);
      if(manual || verify || disconnected || current.broken || disappeared>1800) {
        await Promise.race([Promise.resolve(current.read()),expired]);
      }
      if(!latest())return;
      failures=0;
      disconnected=false;
      verify=false;
      disappeared=0;
    } catch {
      if(latest()) failures++;
    } finally {
      win.clearTimeout(deadline);
      if(flight===task) {
        flight=undefined;
        if(queued){queued=false;schedule(true,0)}
        else {
          finishPull();
          if(failures && failures<=4)schedule(false,Math.min(16000,900*2**(failures-1)));
        }
      }
    }
  }
  function active(next){
    const change=scopeChanged(visible,next);
    if(change){cancel();failures=0}
    const recovered=!change && visible.broken && !next.broken;
    visible=next;
    publish();
    if(recovered || (change && disconnected))schedule();
  }
  function watch(next){
    watchers.add(next);
    publish();
    return ()=>{watchers.delete(next);publish()};
  }
  function offline(){
    if(!needsNetwork)return;
    disconnected=true;
    cancel();
  }
  function online(){disconnected=needsNetwork;verify=true;failures=0;schedule(false,120)}
  function route(){
    // The browser also reports ordinary bandwidth / RTT fluctuations here.
    // Reopening a healthy SSE stream on every such change loses continuity.
    const kind=win.navigator.connection?.type;
    if(kind && kind!==lastKind){lastKind=kind;online()}
    else if(visible?.broken || currentChat()?.live===false)schedule();
  }
  function visibility(){
    if(doc.hidden || access.blocked()){hiddenAt=Date.now();cancel();return}
    disappeared=hiddenAt?Date.now()-hiddenAt:0;
    hiddenAt=0;
    schedule();
  }
  function restored(e){if(e.persisted)online()}
  const stop=channel.listen('resume',v=>{
    if(!v || typeof v.manual!=='boolean')return;
    if(!visible){if(!v.scope && !v.device)access.retry?.();return}
    if(v.scope!==visible.scope || v.device!==visible.device)return;
    if(v.networkChanged===true && needsNetwork)disconnected=true;
    // A native frame may resume without visibilitychange.
    if(!v.manual)verify=true;
    schedule(v.manual,v.manual?0:240);
  });
  channel.publish('resumeReady',true);
  win.addEventListener('online',online);
  win.addEventListener('offline',offline);
  win.addEventListener('pageshow',restored);
  win.navigator.connection?.addEventListener?.('change',route);
  doc.addEventListener('visibilitychange',visibility);
  doc.addEventListener('ll-cover',visibility);
  const dispose=()=>{
    disposed=true;
    cancel();
    win.clearTimeout(streamTimer);
    watchers.clear();
    stop();
    channel.publish('resumeReady',false);
    win.removeEventListener('online',online);
    win.removeEventListener('offline',offline);
    win.removeEventListener('pageshow',restored);
    win.navigator.connection?.removeEventListener?.('change',route);
    doc.removeEventListener('visibilitychange',visibility);
    doc.removeEventListener('ll-cover',visibility);
  };
  return {
    active,watch,dispose,streamPolicy,offline:offlineNow,hasWorkspace:()=>!!visible,
    clear:()=>{visible=null;cancel();publish()},
    retry:()=>schedule(true,0),
    pull(){
      if(disposed || unavailable())return Promise.resolve();
      if(!visible)return Promise.resolve(access.retry?.());
      finishPull();
      return new Promise(resolve=>{pullDone=resolve;schedule(true,0)});
    },
    retryChat(id,device,reopen){
      if(unavailable())return;
      if(visible?.session===id && (!device || visible.device===device))schedule(true,0);
      else reopen();
    },
  };
}
