import { cleanup, effect, signal, Text, View } from 'nsh';
import { DiffView, Editor, Input, type DiffViewRef, type EditorRef } from 'nsh/base';
import { Action, Caption, compact, theme } from './ui';
import { Copy } from './FocusCopy';
import type { Focus } from './Focus';

export function FileEditor(p:{focus:Focus;en:boolean;paused:boolean;classic:()=>void}) {
  const doc=p.focus.editor()!;
  const tr=(zh:string,en:string)=>p.en?en:zh;
  const text=signal(doc.backup?.text ?? doc.text);
  const original=signal(doc.original.replace(/\r\n?/g,'\n'));
  const diff=signal(doc.compare);
  const wrap=signal(true);
  const count=signal(0);
  const changes=signal(0);
  const query=signal('');
  const replacement=signal('');
  const search=signal(false);
  const closing=signal(false);
  const busy=signal(false);
  const dirty=()=>text()!==doc.text;
  const changed=()=>p.focus.conflict() || !!doc.backup?.conflict;
  let editor:EditorRef | undefined;
  let compare:DiffViewRef | undefined;
  let change=0;
  const exit=()=>{if(dirty())closing.set(true);else p.focus.source('close')};
  const mountedAt=p.focus.back();
  let lastBack=mountedAt;
  effect(()=>{
    if (p.focus.back()===lastBack) return;
    lastBack=p.focus.back();
    if (closing()) closing.set(false);
    else if (search() && !diff()) search.set(false);
    else exit();
  });
  let lastSent=text();
  effect(()=>{
    const value=text();
    p.focus.dirty.set(dirty());
    if(!doc.editable || changed() || value===lastSent || value.length>450000) return;
    const timer=setTimeout(()=>{lastSent=value;p.focus.source('stash',value)},200);
    cleanup(()=>clearTimeout(timer));
  });
  const apply=()=>{
    if(busy() || !doc.editable || changed())return;
    busy.set(true);
    p.focus.source('apply',text());
    setTimeout(()=>busy.set(false),2400);
  };
  effect(()=>{if(p.focus.conflict()) busy.set(false)});
  return <View class="absolute inset-0" style={{backgroundColor:theme().base,display:p.paused?'none':'flex',flexDirection:'column'}}>
    <View class="flex-row items-center gap-1 px-2" style={{height:50,borderBottomWidth:1,borderColor:theme().line}}>
      <Action icon="back" iconOnly name={tr('返回文件','Back to file')} run={exit}/>
      <Caption grow strong color={theme().ink}>{doc.name+(dirty()?' •':'')}</Caption>
      {!diff()?<Action icon="search" iconOnly name={tr('查找替换','Find and replace')} selected={search()} run={()=>search.set(!search())}/>:null}
      {doc.compare || doc.editable ? <Action icon={diff()?'code':'diff'} name={diff()?tr('代码','Code'):tr('对比','Diff')} run={()=>diff.set(!diff())}/>:null}
      {doc.editable?<Action primary name={tr('应用到草稿','Apply to draft')} disabled={!dirty() || busy() || changed() || text().length>450000} run={apply}/>:null}
    </View>
    {closing()?<View class="p-3 gap-2" style={{backgroundColor:theme().warnBg}}>
      <Caption>{tr('还有未应用的修改。','Your changes have not been applied.')}</Caption>
      <View class="flex-row"><Action name={tr('继续编辑','Keep editing')} run={()=>closing.set(false)}/>
        <Action name={tr('放弃本次修改','Discard changes')} run={()=>p.focus.source('discard')}/></View>
    </View>:null}
    {changed()||text().length>450000||p.focus.storageError()?<View class="p-3" style={{backgroundColor:theme().warnBg}}>
      <Text style={{color:theme().warn}}>{changed()?tr('文件或连接已变化，未覆盖草稿。请先复制修改。','The source or connection changed. Copy your changes first.'):
        text().length>450000?tr('内容过长，无法应用。请先复制修改。','File too large. Copy your edits first.'):
        tr('无法暂存，请先复制或应用到草稿。','Local recovery unavailable. Copy or apply your changes.')}</Text>
      <Copy text={text()} en={p.en}/>
    </View>:doc.backup && dirty()?<View class="p-2"><Caption color={theme().brand}>{tr('已恢复本窗口上次未应用的修改','Restored unapplied edits from this window')}</Caption></View>:null}
    {!diff() && search()?<View class="gap-1 p-2" style={{backgroundColor:theme().side}}>
      <View class="flex-row items-center gap-2">
        <Input autoFocus class="flex-1" style={{height:36,fontSize:15,color:theme().ink}} value={query()} placeholder={tr('查找','Find')} onChange={e=>query.set(e.value)}/>
        <Caption>{String(count())}</Caption>
        <Action name={tr('上一处','Previous')} run={()=>editor?.run('findPrevious')}/>
        <Action name={tr('下一处','Next')} run={()=>editor?.run('findNext')}/>
      </View>
      {doc.editable?<View class="flex-row items-center gap-2">
        <Input class="flex-1" style={{height:36,fontSize:15,color:theme().ink}} value={replacement()} onChange={e=>replacement.set(e.value)} placeholder={tr('替换为','Replace with')}/>
        <Action name={tr('替换','Replace')} run={()=>editor?.replace(replacement())}/>
        <Action name={tr('全部替换','Replace all')} run={()=>{void editor?.replaceAll(replacement())}}/>
      </View>:null}
    </View>:null}
    {diff()?<DiffView ref={r=>compare=r} class="flex-1" language={doc.name} layout={compact()?'unified':'split'}
      oldValue={original()} newValue={text()} softWrap={wrap()} onStatsChange={e=>{changes.set(e.stats.hunks);change=0}}
      onChange={e=>{original.set(e.change.oldValue);text.set(e.change.newValue)}}
      renderHunkActions={h=>doc.editable?<View class="flex-row gap-1" style={{backgroundColor:theme().base}}>
        <Action small name={tr('还原','Revert')} run={()=>compare?.revertHunk(h.index)}/>
        <Action small name={tr('保留','Keep')} run={()=>compare?.acceptHunk(h.index)}/>
      </View>:null}/>:
      <Editor ref={r=>editor=r} class="flex-1" language={doc.name} value={text()} readOnly={!doc.editable} softWrap={wrap()}
        onChange={v=>{if(doc.editable)text.set(v.value)}} search={search()?{query:query()}:null}
        onSearchChange={e=>count.set(e.result.count)}/>}
    <View class="flex-row items-center gap-1 px-2" style={{minHeight:44,backgroundColor:theme().side}}>
      <Action name={tr('换行','Wrap')} selected={wrap()} run={()=>wrap.set(!wrap())}/>
      {diff()?<Action disabled={!changes()} name={tr('下一处','Next')+' ('+changes()+')'}
        run={()=>{if(changes())compare?.goToHunk(change++ % changes())}}/>:
        doc.editable?<View class="flex-row">
          <Action name={tr('撤销','Undo')} run={()=>editor?.run('undo')}/>
          <Action name={tr('重做','Redo')} run={()=>editor?.run('redo')}/>
        </View>:null}
      <View class="flex-1"/>
      <Caption size={12} color={theme().hint}>{doc.editable?tr('未写入文件','Local edit'):tr('只读','Read only')}</Caption>
      <Action icon="classic" name={tr('经典版','Classic')} iconOnly={compact()} run={p.classic}/>
    </View>
  </View>
}
