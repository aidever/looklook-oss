// Starting an empty document and restoring an active workspace are separate.
// The latter must never recreate its WebView (it owns drafts and live input).
// A broken system renderer can crash before it paints even a static page.
// Recreate it once on a cold start, then leave the recovery controls usable.
export function retryableLoad(code:string,message='',attempts=0) {
  if(code==='ERR_NSH_WEBVIEW_TERMINATED')return attempts===0;
  return [
    'ERROR_HOST_LOOKUP','ERROR_CONNECT','ERROR_TIMEOUT','ERROR_IO',
    '-2','-6','-7','-8','-1001','-1003','-1004','-1005','-1009',
  ].includes(code) || (code==='load' &&
    /^(?:net::)?ERR_(?:NAME_NOT_RESOLVED|CONNECTION_(?:REFUSED|RESET|CLOSED|ABORTED|TIMED_OUT)|TIMED_OUT|ADDRESS_UNREACHABLE|NETWORK_CHANGED|INTERNET_DISCONNECTED)$/.test(message));
}

export type Status = 'auth'|'offline'|'noNetwork'|'recovering'|'cached'|'slow'|'error'|'online'|'opening';
export function statusOf(state:{
  error:string; slow:boolean; login:boolean; ready:boolean;
  network:string; cached:boolean; fault:boolean; waiting:boolean;
}):Status {
  if(state.network==='none')return 'noNetwork';
  if(state.error)return 'error';
  if(state.login || state.network==='auth')return 'auth';
  if(state.network==='offline')return 'offline';
  if(state.fault || ['reconnecting','resuming','failed'].includes(state.network))return 'recovering';
  if(state.cached)return 'cached';
  if(state.slow && !state.ready)return 'slow';
  if(!state.ready || state.waiting || state.network==='connecting' || state.network==='boot')return 'opening';
  return 'online';
}

export function statusLabel(s:Status,en:boolean) {
  const labels:Record<Status,[string,string]>={
    opening:['正在连接','Connecting'], online:['已连接','Connected'], auth:['需要登录','Sign in to connect'],
    offline:['电脑离线','Computer offline'], recovering:['正在恢复连接','Reconnecting'],
    noNetwork:['当前设备没有网络','This device is offline'],
    cached:['显示上次的内容','Showing saved content'], slow:['正在等待工作区','Waiting for workspace'],
    error:['连接中断','Connection interrupted'],
  };
  return labels[s][en?1:0];
}

export const initialDelays=[900,2300,5200,11000,22000,45000];
export const retryDelay=(count:number)=>initialDelays[Math.min(Math.max(0,count),initialDelays.length-1)];
