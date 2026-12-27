// WebKit can accept structured clones while rejecting File/Blob writes to a
// private IndexedDB. Only use the byte representation after an actual failure.
// Never read an unbounded upload into JS memory just to create a backup.
const limit=64*1024*1024;
export const draftFiles={
  async write(record,save) {
    if (!record.text.every(f=>f instanceof File) || record.text.reduce((n,f)=>n+f.size,0)>limit) return false;
    const text=[];
    for(const file of record.text){
      const {name,type,lastModified}=file;
      text.push({name,type,lastModified,bytes:await file.arrayBuffer()});
    }
    return save({...record,filesAsBytes:true,text});
  },
  read(record) {
    try {
      if(!Array.isArray(record.text) || !record.text.every(f=>f?.bytes instanceof ArrayBuffer && typeof f.name==='string'))return null;
      const text=record.text.map(f=>new File([f.bytes],f.name,{type:f.type,lastModified:f.lastModified}));
      return {text,mtime:record.mtime,at:record.at};
    } catch {return null}
  },
};
