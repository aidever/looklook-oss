import { computed, effect, List, Scroll, signal, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import type { Catalog, Row } from './model';
import { matchRow } from './model';
import { Action, Caption, Icon, Logo, compact, stateColor, stateText, theme, titleOf, type Glyph } from './ui';

interface Props {
  model: Catalog;
  intent: (action:string,key?:string,device?:string,born?:string)=>void;
  collapse: ()=>void;
  classic: ()=>void;
  connect: ()=>void;
  expand: ()=>void;
  onWeb: boolean;
  back?: number;
}
type Panel = 'sessions' | 'projects' | 'tools' | 'devices' | 'docs';
const toolGroups = [
  ['files','downloads','ssh','browser','system'],
  ['workbenches','space','docs','history'],
  ['ai','devices','account','membership','members','settings','report'],
];

function RowView(p:{ row: Row; en:boolean; select:()=>void; device:string }) {
  const ink = () => p.row.current ? theme().brand : theme().ink;
  const phase = () => p.row.phase;
  const hint = () => [p.row.project || p.row.launch, p.device].filter(Boolean).join(' · ');
  return <View role="button" onPress={p.select} accessibilityLabel={p.row.title}
    style={{paddingHorizontal:10,paddingVertical:8, borderRadius:10, gap:5, marginBottom:2,
      backgroundColor:p.row.current?theme().active:'transparent'}}
    hoverStyle={{backgroundColor:theme().inset}} activeStyle={{opacity:0.65}}
    focusVisibleStyle={{borderWidth:2,borderColor:theme().brand}}>
    <View class="flex-row items-center gap-2">
      <View style={{backgroundColor:stateColor(phase()),height:6,width:6,borderRadius:3,
        opacity:['idle','stopped'].includes(phase()) ? .44:1}}/>
      <Caption color={ink()} strong={p.row.current || p.row.attention} size={14}>{p.row.title}</Caption>
    </View>
    <View class="flex-row items-center gap-1" style={{paddingLeft:14}}>
      <Caption size={12} grow color={theme().hint}>{hint()}</Caption>
      {phase() !== 'idle' ? <Caption size={11} color={stateColor(phase())}>{stateText(phase(),p.en)}</Caption>:null}
    </View>
  </View>;
}

export function Navigation(p: Props) {
  const tab = signal<Panel>('sessions');
  const query = signal('');
  const alerts = signal(false);
  const en = () => p.model.en;
  const tr = (zh:string, english:string) => en()?english:zh;
  const has = (k:string)=>p.model.menus.includes(k);
  const count = () => p.model.rows.filter(x=>x.attention).length;
  const deviceLabel = (key:string)=>p.model.devices.length>1 ? p.model.devices.find(d=>d.key===key)?.title || '' : '';
  const target = () => p.model.filter !== 'all' ? deviceLabel(p.model.filter):'';
  const pending = () => p.model.loading || !p.model.enabled;
  const rows = computed(()=>p.model.rows.filter(r=>matchRow(r,p.model.filter,query(),alerts())));
  const projects = computed(()=>p.model.projects.filter(item=>
    (tab()!=='docs' || item.docs) &&
    (!item.device || p.model.filter==='all' || item.device===p.model.filter) &&
    item.name.toLowerCase().includes(query().trim().toLowerCase())));
  const go = (k:string)=>{
    if (k==='docs') {
      if(p.model.docs)p.intent('docs',p.model.docs);
      else switchTab('docs');
    } else p.intent('page',k);
  };
  const switchTab = (k:Panel)=>{tab.set(k);query.set('')};
  let returned=p.back;
  effect(()=>{
    if (p.back===returned)return;
    returned=p.back;
    if (query())query.set('');
    else if (tab()==='docs')switchTab('tools');
    else if (tab()!=='sessions')switchTab('sessions');
    else if (alerts())alerts.set(false);
    else p.collapse();
  });
  const action = (key:Glyph) => <Action name={titleOf(key,en())} icon={key} selected={p.model.page===key} grow
    count={key==='assistant'?p.model.waiting:0} run={()=>go(key)} />;
  const textInput = () => tab()==='sessions'?tr('搜索会话、项目或工具','Search chats & projects'):tr('搜索项目','Search projects');
  return <View class="flex-1" style={{backgroundColor:theme().side,borderRightWidth:1,borderColor:theme().line,paddingHorizontal:12}}>
    <View class="flex-row items-center gap-2" style={{height:62,paddingLeft:6}}>
      <Logo/>
      <Caption size={17} color={theme().ink} strong>{tr('看看','Looklook')}</Caption>
      <View style={{paddingVertical:2,paddingHorizontal:6,backgroundColor:theme().active,borderRadius:6}}>
        <Caption size={11} color={theme().brand} strong>Next</Caption>
      </View>
      <View class="flex-1"/>
      <Action name={tr('收起侧栏','Hide sidebar')} icon={compact()?'close':'menu'} iconOnly run={p.collapse}/>
    </View>
    <Action name={titleOf('new',en())} icon="plus" primary disabled={!p.model.canCreate} run={()=>p.intent('create')}/>
    <View class="flex-row items-center gap-1" style={{marginTop:7}}>
      {action('assistant')}{action('tasks')}
      <Action name={tr('工具','Tools')} icon="tools" selected={tab()==='tools'} run={()=>switchTab(tab()==='tools'?'sessions':'tools')}/>
    </View>
    <View style={{height:1,backgroundColor:theme().line,marginVertical:9}}/>
    {tab()==='tools'||tab()==='devices' ?
      <View class="flex-1">
        <Action name={tr('返回会话','Sessions')} icon="back" run={()=>switchTab('sessions')}/>
        <Scroll class="flex-1">
          {tab()==='tools' ?
            <View>
              {toolGroups.map(group=><View style={{paddingVertical:6,borderBottomWidth:1,borderColor:theme().line}}>
                {group.filter(has).map(k=>action(k as Glyph))}
              </View>)}
              {p.model.plugins.map(v=><Action name={v.title} icon="plugin" run={()=>p.intent('plugin',v.key)}/>)}
              <Action name={tr('完整导航与项目管理','All navigation & projects')} icon="full" run={p.expand}/>
              {!p.onWeb ? <Action name={tr('连接其他地址','Connect to another address')} icon="online" run={p.connect}/>:null}
            </View> :
            <View>
              {p.model.devices.length>1 ? <Action icon="devices" name={tr('所有电脑','All computers')} selected={p.model.filter==='all'}
                run={()=>{p.intent('scope','all');switchTab('sessions')}}/>:null}
              {p.model.devices.map(d=><Action name={d.title+(d.online?'':tr(' · 离线',' · Offline'))}
                icon={d.online?'devices':'offline'} disabled={!d.online} selected={p.model.filter===d.key}
                run={()=>{p.intent('scope',d.key);switchTab('sessions')}}/>)}
              <Action name={tr('管理电脑','Manage computers')} icon="settings" run={()=>go('devices')}/>
              {!p.onWeb ? <Action name={tr('连接其他地址','Connect to another address')} icon="online" run={p.connect}/>:null}
            </View>}
        </Scroll>
      </View> :
      <View class="flex-1">
        {tab()==='docs'?<View class="flex-row items-center gap-1">
          <Action icon="back" name={tr('文档 · 选择项目','Docs · Choose project')} run={()=>switchTab('tools')}/>
          <View class="flex-1"/>
          {p.model.canCreate?<Action icon="addFolder" iconOnly name={tr('添加项目','Add project')} run={()=>p.intent('add')}/>:null}
        </View>:<View class="flex-row items-center gap-1">
          <Action name={tr('会话','Sessions')} selected={tab()==='sessions'} run={()=>switchTab('sessions')}/>
          <Action name={tr('项目','Projects')} selected={tab()==='projects'} run={()=>switchTab('projects')}/>
          <View class="flex-1"/>
          {tab()==='projects' ? <Action name={tr('添加项目','Add project')} icon="addFolder" iconOnly run={()=>p.intent('add')} disabled={!p.model.canCreate}/>:
            <Action name={tr('待处理','Inbox')} count={count()} selected={alerts()} run={()=>alerts.set(!alerts())}/>}
        </View>}
        <View class="flex-row items-center gap-2" style={{paddingHorizontal:10,height:compact()?44:36,borderRadius:9,
          backgroundColor:theme().base,borderWidth:1,borderColor:theme().line,marginVertical:9}}
          focusWithinStyle={{borderColor:theme().brand}}>
          <Icon icon="search" color={theme().hint} size={15}/>
          <Input class="flex-1" value={query()} placeholder={textInput()} accessibilityLabel={textInput()}
            autoCorrect={false} autoCapitalize="none" onChange={v=>query.set(v.value)}
            style={{fontSize:compact()?16:13,color:theme().ink}}/>
          {query()?<Action iconOnly small name={tr('清除搜索','Clear search')} icon="close" run={()=>query.set('')}/>:null}
        </View>
        {tab()==='sessions' ? <List class="flex-1" keyboardShouldPersistTaps="handled" each={rows()} keyExtractor={r=>r.key} estimatedItemSize={56}
          empty={()=><View style={{padding:12,gap:8}}>
            <Caption color={theme().hint}>{p.model.fault ? tr('无法更新会话','Could not update sessions') :
              p.model.loading ? tr('正在读取会话…','Loading sessions…') :
              !p.model.enabled ? tr('等待电脑就绪','Waiting for your computer') :
              query() ? tr('没有匹配的会话','No matches') :
              alerts()?tr('当前没有待处理的会话','You’re all caught up'):tr('还没有会话','No conversations yet')}</Caption>
            {p.model.fault?<Action icon="refresh" name={tr('重新加载','Refresh')} run={()=>p.intent('refresh')}/>:null}
            {!pending()?<Action icon="history" name={tr('查找历史对话','Find earlier chats')} run={()=>go('history')}/>:null}
          </View>}>
          {row=><RowView row={row()} en={en()} device={deviceLabel(row().device)} select={()=>p.intent('session', row().key, row().device,row().born)}/>}
        </List> :
        <List class="flex-1" keyboardShouldPersistTaps="handled" each={projects()} keyExtractor={r=>r.key} estimatedItemSize={44}
          empty={()=><Caption color={theme().hint}>{tr('没有匹配的项目','No matching projects')}</Caption>}>
          {project=><View class="flex-row items-center">
            <Action grow icon={project().pinned?'pin':'folder'} name={[project().name,deviceLabel(project().device)].filter(Boolean).join(' · ')}
              run={()=>p.intent(tab()==='docs'?'docs':'project',project().key)}/>
            {tab()!=='docs' && project().canCreate?<Action icon="plus" name={tr('在此新建会话','New chat here')} iconOnly run={()=>p.intent('create',project().key)}/>:null}
          </View>}
        </List>}
      </View>}
    <View style={{borderTopWidth:1,borderColor:theme().line,paddingVertical:8}}>
      <View class="flex-row items-center">
        <Action name={target() || (p.model.devices.length>1?tr('所有电脑','All computers'):p.model.host||tr('当前电脑','This computer'))}
          icon="devices" grow run={()=>switchTab(tab()==='devices'?'sessions':'devices')}/>
        <Action iconOnly icon="files" name={titleOf('files',en())} run={()=>go('files')}/>
        <Action iconOnly icon="settings" name={titleOf('settings',en())} run={()=>go('settings')}/>
      </View>
      <View class="flex-row items-center">
        <Action name={p.model.name || tr('我的账号','Account')} icon="account" grow run={()=>go('account')}/>
        <Action name={tr('经典版','Classic')} icon="classic" run={p.classic}/>
      </View>
    </View>
  </View>
}
