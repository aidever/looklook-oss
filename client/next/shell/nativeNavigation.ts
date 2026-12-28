// NSH for Android reports canGoBack when a document loads. A pushState in
// a conversation or a same-URL sheet may arrive much later. Read only the
// navigation flags from the console, never from an attachment or login form.
// No page-supplied code or address is executed by the shell.
export const inspectHistory = `(() => {
  try {
    const w = window.__llrtc?.proto === 1 ? document.getElementById('frame')?.contentWindow : window;
    if (!w || w.location.origin !== location.origin || w.location.origin === 'https://looklook.dev') return 'unknown';
    const s = w.history.state;
    if (s?.llLayer > 0 || s?.llUp || s?.llDrawer > 0 || s?.llSettingsList) return 'back';
    const path = w.location.pathname;
    const nav = w.navigation;
    if (nav?.canGoBack === true) return 'back';
    const home = path === '/' || path === '/static/next/w/' || path === '/next/';
    if (home && (nav?.canGoBack === false || (!nav && w.history.length === 1))) return 'root';
    return 'unknown';
  } catch { return 'unknown' }
})()`;

// A submitted system press belongs to one surface. A late result cannot
// take a second step, dismiss a new panel, or close a different document.
export function backDispatcher() {
  let seq = 0;
  let flight = 0;
  const invalidate = () => { ++seq; flight=0 };
  async function handle(
    inspect:()=>Promise<unknown>, current:()=>boolean, back:()=>void, leave:()=>void,
    canBack:boolean, knownRoot:boolean,
  ) {
    if(flight)return;
    const ticket=++seq;
    flight=ticket;
    let state:unknown;
    try {state=await inspect()} catch { /* old runtime or navigation in progress */ }
    if(ticket!==seq || !current()){if(flight===ticket)flight=0;return}
    try {
      if (state==='back' || (state!=='root' && canBack)) back();
      else if (state==='root' || knownRoot) leave();
      else back(); // An unrecognised document must never close the app by mistake.
    } finally {
      // Coalesce a duplicated release, not an intentional subsequent step.
      setTimeout(()=>{if(flight===ticket)flight=0},145);
    }
  }
  return {handle,invalidate};
}

// Only for native overlays with no interactive WKWebView gesture of their
// own. Keep table panning, terminal selection and pinch zoom in the content.
type Finger={identifier:number;pageX:number;pageY:number;timestamp:number;touches:unknown[]};
export function edgeDismiss(surface:()=>string, close:()=>void){
  let start:{x:number;y:number;id:number;at:number;layer:string}|undefined;
  const cancel=()=>{start=undefined};
  const begin=(e:Finger)=>{
    const layer=surface();
    if(!layer || layer==='panel' || e.touches.length!==1 || e.pageX>20)return cancel();
    start={x:e.pageX,y:e.pageY,id:e.identifier,at:e.timestamp,layer};
  };
  const move=(e:Finger)=>{
    if(start && (e.touches.length!==1 || e.identifier!==start.id ||
       Math.abs(e.pageY-start.y)>Math.max(20,e.pageX-start.x)))cancel();
  };
  const end=(e:Finger)=>{
    const s=start;
    cancel();
    if(!s || s.id!==e.identifier || surface()!==s.layer || e.timestamp-s.at>850)return;
    const x=e.pageX-s.x;
    if(x>=68 && x>Math.abs(e.pageY-s.y)*2.5)close();
  };
  return {begin,move,end,cancel};
}
