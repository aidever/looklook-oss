// Older local gateways accept a complete array. Never construct it from the
// initial empty screen or a stale cached list. New gateways also compare the
// read snapshot in the same transaction as the write. Never retry a write.
export function projectWriter() {
  const active=new Map();
  return (device,api,change,current,prepare)=>{
    const check=()=>{
      if(!current())throw Object.assign(Error('identity changed'),{code:'INVALID_ACTOR_CAP'});
    };
    const key=device||'self';
    const queued=(active.get(key) || Promise.resolve()).catch(()=>{}).then(async()=>{
      check();
      if(prepare){
        await prepare(api,check);
        check();
      }
      const snapshot=await api.get('/projects');
      check();
      if(!Array.isArray(snapshot?.items))throw Object.assign(Error('missing projects'),{code:'NETWORK'});
      const items=change(snapshot.items);
      if(items===snapshot.items)return items;
      if(items.length>200 && items.length>snapshot.items.length)throw Object.assign(Error('too many projects'),{code:'PROJECT_LIMIT'});
      const saved=await api.put('/projects',{items,if_items:snapshot.items});
      check();
      if(!Array.isArray(saved?.items))throw Object.assign(Error('unexpected reply'),{code:'NETWORK'});
      return saved.items;
    });
    active.set(key,queued);
    const release=()=>{if(active.get(key)===queued)active.delete(key)};
    queued.then(release,release);
    return queued;
  };
}
