import { Clipboard, signal, View } from 'nsh';
import { Input } from 'nsh/base';
import { Action, Caption, theme } from './ui';

export function Copy(p:{text:string;en:boolean}) {
  const state = signal('');
  const copy=async()=>{
    let result;
    try {result=await Clipboard.writeText(p.text)} catch {result='failed'}
    if (result==='failed') { state.set('manual');return; }
    state.set(result==='written'?'done':'requested');
    setTimeout(()=>state.set(''),1700);
  };
  return <View>
    <Action small name={state()==='done'?(p.en?'Copied':'已复制'):state()==='requested'?(p.en?'Copy requested':'已请求复制'):(p.en?'Copy':'复制')}
      icon={state()==='done'?'check':'copy'} run={copy}/>
    {state()==='manual'?<View class="gap-2 p-2">
      <Caption>{p.en?'Select and copy manually':'请选中下方原文复制'}</Caption>
      <Input value={p.text} multiline readonly selectTextOnFocus style={{height:100,color:theme().ink}}/>
    </View>:null}
  </View>;
}
