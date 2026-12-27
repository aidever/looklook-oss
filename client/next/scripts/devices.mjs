// Older gateways interpret a remote request as local after sign-out or a
// switch to local-only mode. Check the live list before handing off to them.
// HTTP, file links and mux streams use the same target resolution rules.
export const unavailable = JSON.stringify({error:{code:'DEVICE_OFFLINE',params:{}}});

// Relative scripts, media and reconnecting sockets drop the iframe query.
// Carry the destination in every viewer path. Only the viewer's read-only
// HTTP routes and its WebSocket handshake can be addressed this way.
export function pinViewer(req) {
  const prefix='/api/browser/peer/';
  if (!req.url.startsWith(prefix))return true;
  if (!['GET','HEAD'].includes(req.method) ||
      req.headers['x-ll-device']!=null || req.headers['x-looklook-shared']!=null)return false;
  const path=req.url.split('?')[0];
  const query=new URLSearchParams(req.url.slice(path.length));
  if (query.has('__lldev') || query.has('__llshared'))return false;
  const re=/^([A-Za-z0-9_-]{1,128})\/(profiles\/(?:%40|@)?[A-Za-z0-9_-]{1,64}\/(?:workspace-view\/[A-Za-z0-9_-]{1,64}\/)?web\/(?:[A-Za-z0-9_~.-]+\/)*[A-Za-z0-9_~.-]*)$/;
  const match=path.slice(prefix.length).match(re);
  if (!match || match[1]==='self' || match[2].split('/').some(s=>s==='.' || s==='..'))return false;
  req.url='/api/browser/'+match[2]+req.url.slice(path.length);
  req.headers['x-ll-device']=match[1];
  return true;
}

function matches(list,target,path) {
  if (!list || list.local_only || !Array.isArray(list.items))return false;
  if (target===list.default)return true;
  if (!list.items.some(item=>item?.id===target))return false;
  // The original gateway gives a local terminal precedence over its hint.
  const id=/^\/(?:i|api\/instances)\/([a-z2-7]{8})(?:[/?]|$)/.exec(path)?.[1];
  const own=id && list.items.find(item=>item?.id===list.default);
  return !own?.terminals?.includes(id);
}

export function deviceGuard(read) {
  // Coalesce simultaneous checks only. A later click or retry must sample
  // local-only mode and the current account again, even in the same tab.
  let pending;
  return function check(path,headers) {
    // Older gateways can forward browser requests to the device dispatcher.
    // The workspace uses /changes, which carries only empty wake-up events.
    if (path.startsWith('/api/cloud/')) {
      let route;
      try { route=decodeURIComponent(path.split('?')[0].slice('/api/cloud/'.length)); }
      catch { return false }
      const parts=route.split('/').filter(Boolean);
      return parts[0]!=='stream' && !parts.some(p=>['pending-runs','.','..'].includes(p)) &&
        !(parts[0]==='orgs' && parts.at(-1)==='events') && !/[\\%?#]/.test(route);
    }
    if (!/^\/(?:api|i|p)\//.test(path) || /^\/api\/(?:rtc|desktop|cloud|platform|web)\//.test(path))return true;
    const header=headers['x-ll-device'];
    // A loopback gateway addresses a configured shared computer directly
    // with x-…. The second hop belongs only to a remote RTC connection.
    if (headers['x-looklook-shared']!=null || /[?&]__llshared=/.test(path))return false;
    const hints=path.matchAll(/[?&]__lldev=([^&]*)/g);
    const hint=hints.next().value?.[1];
    if (hint!=null && (!hints.next().done || (header!=null && header!==hint)))return false;
    const target=header??hint;
    if (target==null || target==='self')return true;
    if (!/^[A-Za-z0-9_-]{1,128}$/.test(target))return false;
    if (!pending)pending=Promise.resolve().then(read).finally(()=>{pending=null});
    return pending.then(list=>matches(list,target,path)).catch(()=>false);
  };
}
