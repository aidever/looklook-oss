import { Clipboard, openUrl, signal, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import { Action, Caption, theme } from './ui';

// A page cannot start a system browser on its own. The host renders the
// parsed origin and only opens or copies the whole address after a press.
export function LinkPrompt(p:{link:{url:string;host:string};en:boolean;close:()=>void}) {
  const tr=(zh:string,en:string)=>p.en?en:zh;
  const error=signal(false);
  const busy=signal(false);
  const copy=async()=>{
    try {
      if(await Clipboard.writeText(p.link.url)==='written'){p.close();return}
    } catch {}
    error.set(true);
  };
  const open=async()=>{
    if(busy())return;
    busy.set(true);
    try {
      if((await openUrl(p.link.url)).opened){p.close();return}
    }catch{}
    busy.set(false);
    error.set(true);
  };
  return <View class="absolute inset-0 items-center justify-center p-4" style={{backgroundColor:'#10252070'}}>
    <View class="w-full gap-3 p-5" style={{maxWidth:460,borderRadius:18,backgroundColor:theme().base}}>
      <Caption strong size={17}>{tr('在系统浏览器中打开','Open in your browser')}</Caption>
      <Text style={{fontSize:15,color:theme().ink}}>{p.link.host}</Text>
      <Text style={{fontSize:13,color:theme().hint}}>
        {tr('请核对网站地址。登录链接可能包含临时凭证。','Check the address. Sign-in links may contain temporary credentials.')}
      </Text>
      {error()?<View class="gap-1">
        <Text style={{color:theme().danger,fontSize:13}}>{tr('请手动复制地址。','Copy the link manually.')}</Text>
        <Input readonly selectTextOnFocus value={p.link.url} accessibilityLabel={tr('完整地址','Full address')} style={{color:theme().ink,height:44}}/>
      </View>:null}
      <Action primary name={tr('打开浏览器','Open browser')} disabled={busy()} run={open}/>
      <View class="flex-row items-center">
        <Action name={tr('复制地址','Copy link')} icon="copy" run={copy}/>
        <View class="flex-1"/>
        <Action name={tr('取消','Cancel')} run={p.close}/>
      </View>
    </View>
  </View>;
}
