// The login document owns passwords, MFA and the session. Only read public
// display fields of the active computers from the first-party device list.
// Never accept a message from a login iframe or an address supplied by it.
export const loginOrigin='https://looklook.dev';
export const computersScript=`(async()=>{
  if (location.origin!=='https://looklook.dev' || window!==top ||
      !['/devices','/home'].includes(location.pathname)) return null;
  const response=await fetch('/api/web/v1/devices',{
    credentials:'same-origin', cache:'no-store',redirect:'error',headers:{Accept:'application/json'}
  });
  if (response.status===401 || response.status===403) return null;
  if (!response.ok) throw Error('unavailable');
  const res=await response.json();
  if(location.origin!=='https://looklook.dev' || !['/devices','/home'].includes(location.pathname))return null;
  const rows=Array.isArray(res.items)?res.items:res.current?[res.current]:[];
  return rows.filter(d=>d && d.status==='active').map(d=>({
    id:d.id,name:d.name,online:d.online===true,site:d.remote_url,version:d.client_version
  }));
})()`;

export type Computer = {id:string;name:string;online:boolean;site:string;version:string};
export function computers(data:unknown):Computer[]|null {
  if(!Array.isArray(data) || data.length>256)return null;
  const keys=new Set<string>();
  const result:Computer[]=[];
  let origin='';
  for(const item of data){
    if(!item || typeof item.id!=='string' || !/^[a-zA-Z0-9_-]{1,128}$/.test(item.id) ||
      keys.has(item.id) || typeof item.name!=='string' || typeof item.online!=='boolean' ||
      typeof item.site!=='string' || !/^https:\/\/(?!org--)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.looklook\.dev\/?$/.test(item.site))return null;
    const site=item.site.replace(/\/$/,'');
    if(origin && site!==origin)return null;
    origin=site;
    keys.add(item.id);
    const name=item.name.replace(/[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g,'').slice(0,96);
    const version=typeof item.version==='string' && /^\d{1,6}\.\d{1,6}\.\d{1,6}$/.test(item.version)?item.version:'';
    result.push({id:item.id,site,name:name||item.id,online:item.online,version});
  }
  return result;
}

export function selectedAddress(latest:Computer[]|null,selected:Computer) {
  const current=latest?.find(item=>item.id===selected.id && item.site===selected.site);
  return current?.online?current.site+'?d='+current.id:'';
}
