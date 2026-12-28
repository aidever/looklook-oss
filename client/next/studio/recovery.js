// Durable records are evidence for a person to check. No reader of this store
// has access to a chat API. Never persist the assembled prompt or raw uploads.
const DRAFT='looklook.next.looklook.chat-draft.';
const RECEIPT='looklook.next.receipt.';
const FORM='looklook.next.looklook.new-form:';
const expires=7*86400000;
const nonce=()=>Array.from(crypto.getRandomValues(new Uint32Array(4))).join('-');
export function actorFrom(raw) {
  if (!raw || typeof raw!=='object' || raw.login_required) return raw;
  const source=raw.actor ?? raw.member;
  const id=raw.user_id ?? source?.id ?? source?.user_id ?? (raw.solo?'owner':null);
  const role=raw.role ?? source?.role ?? (raw.solo?'owner':null);
  if (!id || !role) return null;
  // Old gateways return a member, current gateways use top-level fields.
  // Always pass through the existing role. Never elevate a shared actor.
  const actor={...source,id,role,name:source?.name || raw.username || ''};
  const account=JSON.stringify([id,raw.org_id ?? raw.org?.id ?? null,raw.team_id ?? raw.team?.id ?? null]);
  return {...raw,actor,role,nextAccount:account};
}

export function sessionScope(account,device,row) {
  if (!account || !device || !row?.id) return '';
  return JSON.stringify([account,device,row.id,row.created_at || '']);
}
export function unknownReceipt(error) {
  if(error?.code==='REQUEST_NOT_SENT')return false;
  return !error?.status || error.code==='CHAT_RECEIPT_UNKNOWN' ||
    error.name==='AbortError' || error.status>=500;
}
export function recoveryStore({storage,backup,forget}={}) {
  const fallback=new Map();
  const listeners=new Set();
  let version=0;
  function update() {
    version++;
    for (const fn of listeners) fn();
  }
  const keys=()=>{
    const list=new Set(fallback.keys());
    try { for(let i=0;i<storage.length;i++)list.add(storage.key(i)) } catch { /* fallback only */ }
    return Array.from(list).filter(k=>k && (k.startsWith(RECEIPT)||k.startsWith(DRAFT)));
  };
  const write=(key,data)=>{
    let persisted=false;
    try {
      if (data) storage.setItem(key,JSON.stringify(data));
      else storage.removeItem(key);
      fallback.delete(key);
      persisted=true;
    } catch { fallback.set(key,data); }
    if (key.startsWith(RECEIPT)) update();
    return persisted;
  };
  const read=key=>{
    let data;
    try {data=fallback.has(key)?fallback.get(key):JSON.parse(storage.getItem(key))}catch{return null}
    if (!data || typeof data.text!=='string' || !Number.isFinite(data.at) || Date.now()-data.at>=expires) return null;
    return data;
  };
  const discard=key=>{
    write(key,null);
    if (forget) void forget(key);
  };
  const sweep=()=>{
    for(const key of keys()) if(!read(key))discard(key);
    // New-session forms can also contain just files, a model or a project
    // name. They do not have the same schema as chat receipts.
    try {
      for(let i=storage.length-1;i>=0;i--){
        const key=storage.key(i);
        if (!key?.startsWith(FORM)) continue;
        const raw=storage.getItem(key);
        let form;
        try {form=JSON.parse(raw)} catch {continue}
        if(Number.isFinite(form?.at) && Date.now()-form.at>=expires && storage.getItem(key)===raw)
          storage.removeItem(key);
      }
    } catch { /* unavailable storage */ }
  };
  const list=scope=>{
    if (!scope) return [];
    const keyStart=RECEIPT+scope+'/';
    return keys().filter(k=>k.startsWith(keyStart)).map(key=>{
      const value=read(key);
      return value && {...value,key,volatile:fallback.has(key)};
    }).filter(Boolean).sort((a,b)=>b.at-a.at);
  };
  function receipt(scope,client,kind,text,files=[],first=false,skills=[],quoted=false) {
    if (!scope || !client || (!text && !files.length && !skills.length && !quoted)) return;
    const key=RECEIPT+scope+'/'+client;
    const names=items=>items.map(x=>String(x?.file?.name || x?.name || '').split(/[\\/]/).pop()).slice(0,128);
    const record={client,text,kind,first,at:Date.now(),files:names(files),skills:skills.map(s=>s.name).filter(Boolean),
      ...(quoted?{quoted:true}:{})};
    const saveFiles=items=>{
      if(!backup)return;
      const blobs=items.map(x=>x?.file || x).filter(f=>typeof File!=='undefined' && f instanceof File);
      if(blobs.length)void backup(key,blobs);
      else if(items.length===0 && forget)void forget(key);
    };
    const stored=write(key,record);
    if(files.length)saveFiles(files);
    function mark(next) {
      // Dismissing the backup in B must not make an in-flight request in A
      // safe to retry. Update the live state without restoring a deleted row.
      record.kind=next;
      if (read(key)) write(key,record);
    }
    return {
      key, stored,
      start:()=>mark('pending'),
      updateFiles(next) {
        record.files=names(next);
        if (read(key)) saveFiles(next);
        mark(record.kind);
      },
      finish(result) {
        if (result?.delivered===false) mark('unsent');
        else if(result?.send_now==='unconfirmed') mark('unknown');
        else discard(key);
      },
      fail:error=>mark(unknownReceipt(error)?'unknown':'unsent'),
      discard:()=>discard(key),
      drop(){ if(record.kind!=='pending'&&record.kind!=='unknown')discard(key) },
      get uncertain(){return record.kind==='unknown'||record.kind==='pending'},
    };
  }
  // Each mounted composer keeps the revision it read. A late success or an
  // unedited second tab must not remove a newer edit, even of identical text.
  function open(scope) {
    const key=DRAFT+scope;
    const initial=scope && read(key) || {text:'',skills:[]};
    let revision=initial.revision;
    let last=JSON.stringify([initial.text,initial.skills]);
    let copy;
    const save=(text,skills=[])=>{
      const next=JSON.stringify([text,skills]);
      if (!scope || next===last) return;
      last=next;
      const has=!!text.trim() || !!skills.length;
      if (read(key)?.revision!==revision) {
        // Keep the other window's document intact. Preserve this local edit
        // separately so the user can recover it after a reload.
        if(has) {
          copy ??= nonce();
          receipt(scope,copy,'parallel',text,[],false,skills);
        }
        return;
      }
      revision=has?nonce():undefined;
      write(key,has?{text,skills,at:Date.now(),revision}:null);
    };
    return {
      scope,initial,save,
      blocked(text) {
        return list(scope).some(x=>['unknown','pending','waiting'].includes(x.kind) && x.text.trim()===text.trim());
      },
      sending(client,text,files,skills,quoted=false) {
        const next=receipt(scope,client,'pending',text,files,false,skills,quoted);
        if(next?.stored) save('');
        return next;
      },
    };
  }
  // A manual retry may return a copy already edited in another window.
  // Pre-filling is optional and must not overwrite that window's work.
  function prefill(scope,text) {
    if (!scope) return false;
    const draft=open(scope);
    if (draft.initial.text || draft.initial.skills?.length || list(scope).length) return false;
    draft.save(text);
    return true;
  }
  return {open,prefill,list,receipt,sweep,discard,update,version:()=>version,subscribe:fn=>{listeners.add(fn);return ()=>listeners.delete(fn)}};
}
