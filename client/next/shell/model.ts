export type Row = {
  key: string; device: string; born:string; title: string; launch: string; project: string;
  phase: string; attention: boolean; current: boolean; at: number;
};
export type Project = { key: string; name: string; device: string; pinned: boolean; canCreate: boolean; docs?:boolean };
export type Device = { key: string; title: string; online: boolean };
export type Catalog = {
  scope: string; page: string; session: string; enabled: boolean; canCreate: boolean;
  loading: boolean; cached: boolean; fault: boolean; network: string; en: boolean;
  selected: string; filter: string; name: string; host: string; team: string;
  devices: Device[]; rows: Row[]; projects: Project[]; menus: string[];
  docs?:string; plugins: {key:string; title:string}[]; waiting: number; pending: string; classic: string;
};

export function emptyCatalog(en: boolean): Catalog {
  return {
    scope: '', page: 'home', session: '', enabled: false, canCreate: false,
    loading: true, cached: false, fault: false, network: '', en,
    selected: '', filter: 'all', name: '', host: '', team: '',
    devices: [], rows: [], projects: [], menus: [], plugins: [],
    waiting: 0, pending: '', classic: '/',
  };
}

// Never accept relative destinations, userinfo, access tickets or commands as a
// saved endpoint. Only local development accepts plain HTTP.
export function endpoint(input: string): string {
  const raw = input.trim();
  if (!raw || /[\\\s?#@]/.test(raw)) return '';
  try {
    const u = new URL(raw.includes('://') ? raw : 'https://' + raw);
    const local = ['localhost','127.0.0.1','[::1]'].includes(u.hostname);
    if ((u.protocol !== 'https:' && !(local && u.protocol === 'http:')) ||
        u.username || u.password || !u.hostname || !['/', '/next/', '/next', '/static/next/', '/static/next/w/'].includes(u.pathname)) return '';
    return u.origin;
  } catch { return ''; }
}

// A device hosting the Next assets is separate from the computer chosen
// later for a project. Never store other query strings as connection data.
export const validDevice = (value:unknown): value is string =>
  typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value);

export function parseEndpoint(input:string) {
  const parts=input.trim().split('?');
  if (parts.length>2 || !parts[0]) return null;
  const origin=endpoint(parts[0]);
  if (!origin) return null;
  const device=parts[1]?.startsWith('d=') ? parts[1].slice(2) : '';
  if (parts.length===2 && !validDevice(device)) return null;
  return {origin,device,address:origin+(device?'?d='+device:'')};
}

export function classicPath(value: unknown): string {
  if (typeof value !== 'string' || value.length > 4096 || !/^\/(?![\\/])/.test(value) ||
      /[\\\u0000-\u001f\u007f]|\.\.|%/.test(value.split(/[?#]/)[0])) return '/';
  try {
    const u = new URL(value, 'https://local.invalid/');
    if (u.origin !== 'https://local.invalid') return '/';
    const path = u.pathname;
    if (!/^\/(?:[st]\/[a-z2-7]{8}|assistant|new|project|tasks|workbenches|browser|files|ssh|docs|settings|history|ai|system|space|account|membership|devices|members|plugin\/[a-z][a-z0-9-]{1,31}|o(?:\/[a-zA-Z0-9_-]+)*)?$/.test(path)) return '/';
    const query = new URLSearchParams();
    const d = u.searchParams.get('d');
    if (d && !validDevice(d)) return '/';
    const w = u.searchParams.get('w');
    if ((path === '/project' || path==='/docs') && w && !/[\u0000-\u001f]/.test(w)) query.set('w',w);
    const folder = u.searchParams.get('path');
    if (path==='/files' && folder!==null && !/[\u0000-\u001f]/.test(folder)) query.set('path',folder);
    if (d) query.set('d',d);
    const section = u.searchParams.get('tab');
    if (path==='/project' && section && ['board','sessions','docs','memory'].includes(section)) query.set('tab',section);
    if (path==='/space' && section && ['projects','tasks','artifacts','nodes','members','assets'].includes(section)) query.set('tab',section);
    const tab = path === '/settings' && /^#[a-zA-Z0-9_-]{1,48}$/.test(u.hash) ? u.hash : '';
    return path + (query.toString() ? '?' + query.toString() : '') + tab;
  } catch { return '/'; }
}

export function validCatalog(v: unknown): v is Catalog {
  if (!v || typeof v !== 'object') return false;
  const m = v as Catalog;
  const text = (s: unknown) => typeof s === 'string' && s.length <= 4096;
  return [m.scope,m.page,m.session,m.name,m.host,m.selected,m.team,m.filter,m.network,m.pending,m.classic].every(text) &&
    [m.enabled,m.canCreate,m.cached,m.loading,m.fault,m.en].every(b => typeof b === 'boolean') &&
    Number.isInteger(m.waiting) && (m.docs===undefined || text(m.docs)) &&
    Array.isArray(m.menus) && m.menus.every(text) &&
    Array.isArray(m.rows) && m.rows.every(r => r && [r.key,r.device,r.born,r.title,r.launch,r.project,r.phase].every(text)) &&
    Array.isArray(m.projects) && m.projects.every(p => p && [p.key,p.name,p.device].every(text) && (p.docs===undefined || typeof p.docs==='boolean')) &&
    Array.isArray(m.devices) && m.devices.every(d => d && text(d.key) && text(d.title)) &&
    Array.isArray(m.plugins) && m.plugins.every(p => p && text(p.key) && text(p.title));
}

export const protocol = 'looklook.next/1';

export function matchRow(row: Row, filter: string, search: string, alertsOnly: boolean) {
  if (filter && filter !== 'all' && row.device && row.device !== 'self' && row.device !== filter) return false;
  if (alertsOnly && !row.attention) return false;
  const line = [row.title,row.project,row.launch].join(' ').toLowerCase();
  return search.trim().toLowerCase().split(/\s+/).every(word => line.includes(word));
}

// The second native WebView can show an existing terminal or the standalone
// file viewer. It has no workspace message handler, and never accepts an
// arbitrary raw URL from the page.
export function panelPath(value:unknown):string {
  if(typeof value!=='string' || value.length>8192 || !/^\/(?:t\/[a-z2-7]{8}|view)(?:\?|$)/.test(value))return '';
  try {
    const u=new URL(value,'https://local.invalid');
    if(u.pathname!=='/view')return classicPath(value);
    const path=u.searchParams.get('path');
    if (!path || /[\u0000-\u001f]/.test(path))return '';
    const out=new URLSearchParams({path});
    const id=u.searchParams.get('id');
    const device=u.searchParams.get('device');
    if(id && !/^[a-z2-7]{8}$/.test(id))return '';
    if(device && !/^[\w-]{1,128}$/.test(device))return '';
    if(id)out.set('id',id);
    else if(device)out.set('device',device);
    for(const k of ['line','to']) {
      const n=u.searchParams.get(k);
      if(n && /^\d{1,9}$/.test(n))out.set(k,n);
    }
    for(const k of ['diff','art'])if(u.searchParams.get(k)==='1')out.set(k,'1');
    return '/view?'+out;
  } catch {return ''}
}

export function externalLink(value:unknown):{url:string;host:string}|null {
  if(typeof value!=='string' || value.length>16384 || !/^https?:\/\//i.test(value) || /[\\\u0000-\u001f]/.test(value))return null;
  try{
    const u=new URL(value);
    if(u.username || u.password || !u.hostname)return null;
    return {url:u.href,host:u.origin};
  }catch{return null}
}
