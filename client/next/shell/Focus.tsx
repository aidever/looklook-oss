import { signal } from 'nsh';

interface Entry { key:string; text:string; user:boolean; tools:number; images?:number }
interface Timeline { key:string; id:string; rows:Entry[]; more:boolean; capped:boolean; agent:string; live:boolean }
interface Document { key:string; name:string; text:string; original:string; editable:boolean; compare:boolean; backup?:{text:string;conflict:boolean} }
type ActionData = {key:string;action:string;text?:string};
type Relay = (kind:string, data:ActionData)=>void;

// The browser downloads only the view that was requested. Native
// packages include both modules and resolve the same imports locally.
type ReaderBody = typeof import('./FocusReader').Reader;
type EditorBody = typeof import('./FocusEditor').FileEditor;
let reader:ReaderBody|undefined, fileEditor:EditorBody|undefined;
export function Reader(p:Parameters<ReaderBody>[0]) { return reader ? reader(p) : null }
export function FileEditor(p:Parameters<EditorBody>[0]) { return fileEditor ? fileEditor(p) : null }

export function focusController(send:Relay) {
  const back = signal(0);
  const chat = signal('');
  const code = signal('');
  const reading = signal<Timeline|null>(null);
  const dock = signal(0);
  const editor = signal<Document|null>(null);
  const conflict = signal(false);
  const dirty = signal(false);
  const storageError = signal(false);
  const load = signal<'idle'|'loading'|'failed'>('idle');
  let attempt = 0;
  let timeout:ReturnType<typeof setTimeout>|undefined;
  const cancel = () => {
    attempt++;
    if (timeout !== undefined) clearTimeout(timeout);
    timeout=undefined;
    load.set('idle');
  };
  function release() {
    editor.set(null);
    dirty.set(false);
    conflict.set(false);
    storageError.set(false);
  }
  const invalidate = () => {
    if (dirty() && editor()) conflict.set(true);
    else release();
  };
  const reset = (keepChanges=false) => {
    cancel();
    chat.set(''); code.set(''); dock.set(0); reading.set(null);
    if (keepChanges) invalidate();
    else release();
  };
  const receive = (kind:string, payload:unknown) => {
    const v = payload as Record<string,unknown> | null;
    const key = typeof v?.key === 'string' && v.key.length<=80 ? v.key : '';
    switch(kind) {
      case 'readable':
        if (key!==chat()) cancel();
        chat.set(key);
        if (key!==reading()?.key) reading.set(null);
        break;
      case 'dock':
        dock.set(key===chat() && typeof v?.height==='number' && v.height>0 ? v.height:0);
        break;
      case 'reading':
        if (!key) { reading.set(null);return }
        if (key!==chat() || !v || typeof v.agent!=='string' || !Array.isArray(v.rows) ||
            !v.rows.every(r=>r && typeof r.key==='string' && typeof r.text==='string' && typeof r.user==='boolean' && Number.isInteger(r.tools))) return;
        reading.set(v as unknown as Timeline);
        break;
      case 'source':
        if (key!==code()) cancel();
        code.set(key);
        if (editor()?.key!==key) invalidate();
        break;
      case 'editor':
        if (!v) {invalidate();return}
        if (editor() || key!==code() || !key || typeof v.name!=='string' || typeof v.text!=='string' ||
            typeof v.original!=='string' || typeof v.editable!=='boolean') return;
        if (v.backup && (typeof (v.backup as Document['backup'])?.text!=='string' || !v.editable)) return;
        conflict.set(false);
        dirty.set(!!v.backup);
        editor.set(v as unknown as Document);
        break;
      case 'applied':
        if (payload===editor()?.key) release();
        break;
      case 'storageError':
        if (payload===editor()?.key) storageError.set(true);
        break;
      case 'conflict':
        if (payload===editor()?.key) conflict.set(true);
        break;
    }
  };
  const open = async () => {
    if (load()==='loading') return;
    const sourceKey=code(), key=sourceKey || chat();
    if (!key) return;
    cancel();
    // Only request a snapshot after the view is available. A change of
    // account, document or window must invalidate even a successful load.
    if (sourceKey ? !fileEditor : !reader) {
      const current=attempt;
      load.set('loading');
      const failed=()=>{
        if (current!==attempt) return;
        cancel();
        load.set('failed');
      };
      timeout=setTimeout(failed,20000);
      try {
        if (sourceKey) fileEditor=(await import('./FocusEditor')).FileEditor;
        else reader=(await import('./FocusReader')).Reader;
      } catch { failed();return }
      if (attempt!==current) return;
      cancel();
    }
    if (sourceKey ? code()===key : !code() && chat()===key)
      send(sourceKey?'source':'read',{key,action:'open'});
  };
  const closeReader = () => {
    reading.set(null);
    send('read',{key:chat(),action:'close'});
  };
  const source = (action:string,text?:string) => {
    if(editor()?.key===code()) send('source',{key:code(),action,text});
    if(action==='close' || action==='discard') release();
  };
  const older = () => send('read',{key:chat(),action:'older'});
  return {back,chat,code,reading,dock,editor,dirty,conflict,storageError,load,cancel,reset,receive,open,closeReader,source,older};
}
export type Focus = ReturnType<typeof focusController>;
