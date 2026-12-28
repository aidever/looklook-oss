import { cleanup, effect, lifecycle, network, Scroll, signal, Text, View, WebView, type WebViewRef } from 'nsh';
import { computers, computersScript, loginOrigin, selectedAddress, type Computer } from './signIn';
import { Action, Caption, Icon, theme } from './ui';

export function SignInView(p:{en:boolean;close:()=>void;select:(address:string)=>void}) {
  const tr=(zh:string,en:string)=>p.en?en:zh;
  const rows=signal<Computer[]|null>(null);
  const note=signal('');
  const busy=signal(false);
  const loaded=signal(false);
  const mounted=signal(true);
  const retry=signal(0);
  let site:WebViewRef|undefined;
  let generation=0;
  let frame=0;
  let failed=false;
  let opened=false;
  let reading=false;
  let timer:ReturnType<typeof setTimeout>|undefined;
  const invalidate=()=>{++generation; clearTimeout(timer);reading=false;busy.set(false)};
  cleanup(()=>{++frame;invalidate()});
  const reset=()=>{
    invalidate();
    note.set('');
    rows.set(null);
    loaded.set(false);
    opened=false;
    failed=false;
    site=undefined;
    const next=++frame;
    mounted.set(false);
    // Start from a first-party GET. A renderer may have gone away, and
    // retrying an arbitrary document could repeat a form submission.
    setTimeout(()=>{if(frame===next)mounted.set(true)},16);
  };
  const check=async(choice?:Computer)=>{
    if(!site || reading || lifecycle()!=='active' || !network().online)return;
    reading=true;
    const current=generation;
    if(choice)busy.set(true);
    try {
      const {value}=await site.evaluate(computersScript,{timeout:8500});
      if(current!==generation)return;
      if(value===null) {
        rows.set(null);
        if(choice)note.set(tr('登录已过期，请重新登录。','Your sign-in expired. Sign in again.'));
        // Web login changes the route with replaceState. Waiting on a form
        // checks its route only, without reading or transmitting its fields.
        timer=setTimeout(()=>{if(current===generation)void check()},950);
        return;
      }
      const list=computers(value);
      if(!list)throw Error('invalid response');
      if(choice) {
        const address=selectedAddress(list,choice);
        if(address){invalidate();p.select(address);return}
        note.set(tr('电脑列表有变化，请重新选择。','Your computers changed. Choose again.'));
      } else note.set('');
      rows.set(list);
    } catch {
      if(current===generation)note.set(tr('未能获取电脑列表，请重试。','Could not get your computers. Try again.'));
    } finally {
      if(current===generation){reading=false;busy.set(false)}
    }
  };
  effect(()=>{
    const active=lifecycle()==='active';
    const online=network().online;
    const complete=loaded();
    retry();
    if(!active || !online || !complete)return;
    let valid=true;
    const go=setTimeout(()=>{if(valid)void check()},180);
    cleanup(()=>{valid=false;clearTimeout(go);invalidate()});
  });
  const onLoad=()=>{
    if(opened || failed)return;
    opened=true;
    loaded.set(true);
  };
  const page=(id:number)=><WebView class="flex-1" src={loginOrigin+'/devices'} ref={v=>{if(id===frame)site=v}}
    allowNavigation={['looklook.dev']} zoomable onLoad={()=>{if(id===frame)onLoad()}}
    onLoadStart={()=>{
      if(id!==frame)return;
      invalidate();loaded.set(false);opened=false;failed=false;note.set('');rows.set(null);
    }}
    onError={()=>{
      if(id!==frame)return;
      invalidate();failed=true;loaded.set(false);note.set(tr('暂时无法打开登录页。','Could not open the sign-in page.'));
    }}/>;
  return <View class="absolute inset-0" style={{backgroundColor:theme().base}}>
    <View class="flex-row items-center px-2 gap-2" style={{height:48,borderBottomWidth:1,borderColor:theme().line}}>
      <Action icon="back" name={tr('返回','Back')} iconOnly run={p.close}/>
      <Caption strong grow size={16}>{rows()?tr('选择电脑','Choose a computer'):'looklook.dev'}</Caption>
      <Action name={tr('刷新','Refresh')} icon="refresh" iconOnly disabled={busy()} run={()=>{
        if(!loaded()||!rows())reset();else retry.set(retry()+1);
      }}/>
    </View>
    <View class="flex-1">
      {mounted()?page(frame):null}
      {rows()!==null?<Scroll class="absolute inset-0" keyboardShouldPersistTaps="handled" style={{backgroundColor:theme().base}} contentClass="p-4 gap-3">
        {rows()!.length===0?<Text style={{color:theme().hint,fontSize:15}}>{tr('还没有电脑。请先在电脑上登录看看，再刷新列表。','Sign in to Looklook on your computer, then refresh this list.')}</Text>:null}
        {rows()!.map(row=><View role="button" disabled={busy()||!row.online||!network().online}
          accessibilityLabel={row.name+(row.online?'':tr('，离线',', offline'))}
          onPress={()=>{if(row.online && !busy())void check(row)}}
          class="flex-row items-center px-4 py-3 gap-3"
          style={{minHeight:64,borderRadius:14,backgroundColor:theme().side}}>
          <Icon icon="devices" size={20} color={row.online?theme().brand:theme().hint}/>
          <View class="flex-1 gap-1" style={{minWidth:0}}>
            <Caption strong size={16} color={theme().ink}>{row.name}</Caption>
            <Caption color={theme().hint}>{(row.online?tr('在线','Online'):tr('离线','Offline'))+(row.version?' · '+row.version:'')}</Caption>
          </View>
          {row.online?<Icon icon="right"/>:null}
        </View>)}
      </Scroll>:null}
    </View>
    {note() || !network().online?<View class="flex-row items-center px-4" style={{minHeight:52}}>
      <Text class="flex-1" style={{color:theme().warn,fontSize:14}}>{network().online?note():tr('网络不可用，连网后再试。','You are offline.')}</Text>
      <Action name={tr('重试','Retry')} disabled={!network().online||busy()} run={()=>{if(loaded())retry.set(retry()+1);else reset()}}/>
    </View>:null}
  </View>
}
