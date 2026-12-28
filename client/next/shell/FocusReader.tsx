import { computed, effect, List, signal, Text, View, type ListRef } from 'nsh';
import { Input, TextView } from 'nsh/base';
import { Action, Caption, compact, theme } from './ui';
import { Copy } from './FocusCopy';
import type { Focus } from './Focus';

export function Reader(p:{focus:Focus; en:boolean}) {
  let list:ListRef|undefined;
  const find=signal('');
  const search=signal(false);
  let lastBack=p.focus.back();
  effect(()=>{
    if (p.focus.back()===lastBack) return;
    lastBack=p.focus.back();
    if (search()) { find.set(''); search.set(false) }
    else p.focus.closeReader();
  });
  const away=signal(false);
  const tr=(zh:string,en:string)=>p.en?en:zh;
  const data=()=>p.focus.reading();
  const messages=computed(()=>{
    const q=find().trim().toLowerCase();
    const rows=data()?.rows??[];
    return q?rows.filter(v=>v.text.toLowerCase().includes(q)):rows;
  });
  return <View class="absolute inset-x-0 top-0" style={{bottom:p.focus.dock(),backgroundColor:theme().base}}>
    <View class="flex-row items-center gap-1 px-3" style={{height:46,borderBottomWidth:1,borderColor:theme().line}}>
      <Action icon="back" name={tr('完整对话','Full chat')} run={p.focus.closeReader}/>
      <View class="flex-1"/>
      {data()?.live?<Caption color={theme().brand}>{tr('正在回复','Working')}</Caption>:null}
      {data()?.more?<Action name={tr('更早','Earlier')} run={p.focus.older}/>:null}
      <Action icon="search" iconOnly name={tr('搜索对话','Find in chat')} selected={search()} run={()=>{find.set('');search.set(!search())}}/>
    </View>
    {search()?<View class="flex-row items-center px-4 gap-3" style={{height:44,backgroundColor:theme().side}}>
      <Input autoFocus class="flex-1" value={find()} onChange={e=>find.set(e.value)} style={{fontSize:16,color:theme().ink}}
        placeholder={tr('搜索已加载的消息','Search loaded messages')}/>
      <Caption>{String(messages().length)}</Caption>
    </View>:null}
    {data()?.capped?<Caption color={theme().warn}>{tr('内容较长，完整对话中可查看全部原文','See full chat for earlier text')}</Caption>:null}
    <List class="flex-1" keyboardShouldPersistTaps="handled" ref={r=>list=r} initialScrollAtEnd estimatedItemSize={120}
      maintainVisibleContentPosition={{autoscrollToBottomThreshold:58}} each={messages()} keyExtractor={item=>item.key}
      onScroll={v=>away.set(v.contentSize.height-v.size.height-v.offset.y>100)}
      empty={()=><View class="items-center p-6"><Caption color={theme().hint}>{find()?tr('没有匹配的消息','No matches'):tr('等待新的消息','Waiting for messages')}</Caption></View>}>
      {(item,index)=><View class="w-full self-center gap-2" style={{maxWidth:808,paddingHorizontal:compact()?16:32,paddingVertical:12}}>
        <View class="flex-row items-center gap-2">
          <Caption strong color={item().user?theme().brand:theme().ink}>{item().user?tr('你','You'):data()?.agent || 'AI'}</Caption>
          <View class="flex-1"/>
          {item().tools>0?<Action small name={tr('查看过程','Details')} run={p.focus.closeReader}/>:null}
          {item().text?<Copy text={item().text} en={p.en}/>:null}
        </View>
        {item().user && (item().images||0)>0?<Action icon="files" name={tr('查看图片','View images')+' · '+item().images}
          run={p.focus.closeReader}/>:null}
        {item().user && item().text?
          <View style={{backgroundColor:theme().side,padding:14,borderRadius:13}}>
            <Text style={{userSelect:'text',color:theme().ink,fontSize:15,lineHeight:24}}>{item().text}</Text>
          </View>:
          item().text?<TextView markdown={item().text} selectable codeBlockLanguageLabel
            options={{streaming:!!data()?.live && index()===messages().length-1}}
            renderImage={image=><Text style={{color:theme().brand}} onPress={p.focus.closeReader}>{image.alt || tr('查看图片','View image')}</Text>}
            onLinkPress={p.focus.closeReader}/>:null}
      </View>}
    </List>
    {away()?<View class="items-center"><Action name={tr('回到最新','Jump to latest')} icon="next" run={()=>list?.scrollToEnd({animated:false})}/></View>:null}
  </View>;
}
