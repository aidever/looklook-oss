import { Clipboard, platform, signal, Text, View, type WebViewDownload } from 'nsh';
import { revealPath } from 'nsh/desktop';
import { Action, Caption, theme } from './ui';

const mobile=platform.os==='android' || platform.os==='ios';
type ExportRequest={id:string;op:string;offset:number;size:number;name:string;bytes:string};
type Transfer={id:string;name:string;size:number;offset:number;writing:boolean};

export function downloadController(send:(kind:string,payload:unknown)=>void) {
  let active:Transfer|null=null;
  const progress=signal('');
  let timeout:ReturnType<typeof setTimeout>|undefined;
  const touch=()=>{
    clearTimeout(timeout);
    timeout=setTimeout(()=>cancel(),45000);
  };
  const cancel=(notify=true)=>{
    clearTimeout(timeout);
    const previous=active;
    active=null;
    progress.set('');
    if(previous) {
      if(notify)send('exportReply',{id:previous.id,status:'cancelled'});
      import('next-export').then(x=>x.ExportFile.cancel(previous.id)).catch(()=>{});
    }
  };
  const reset=()=>{cancel();files.set([]);known.clear()};
  const receive=async (payload:unknown)=>{
    const v=payload as ExportRequest;
    if (!mobile || typeof v?.id!=='string' || !/^[a-f0-9]{32}$/.test(v.id))return;
    const reply=(status:string)=>send('exportReply',{id:v.id,op:v.op,offset:v.offset,status});
    if(v.op==='cancel') {
      if(active?.id===v.id)cancel();
      return;
    }
    if(v.op==='begin' && !active && v.offset===0 && typeof v.name==='string' && v.name.length<=240 &&
       Number.isSafeInteger(v.size) && v.size>=0) {
      active={id:v.id,name:v.name,size:v.size,offset:0,writing:false};
    }
    const file=active;
    if(!file || v.id!==file.id || file.writing || file.offset!==v.offset) return reply('error');
    file.writing=true;
    touch();
    try {
      const { ExportFile }=await import('next-export');
      if(active!==file)return;
      let result='ok';
      if(v.op==='begin') {
        await ExportFile.begin(file.id,file.name,file.size);
        if(active!==file){await ExportFile.cancel(file.id);return}
        progress.set(file.name+' · 0%');
      } else if(v.op==='chunk' && typeof v.bytes==='string' && v.bytes.length<=65536) {
        const size=v.bytes.length*3/4-(v.bytes.endsWith('==')?2:v.bytes.endsWith('=')?1:0);
        await ExportFile.append(file.id,file.offset,v.bytes);
        if(active!==file)return;
        file.offset+=size;
        progress.set(file.name+' · '+Math.floor(100*file.offset/file.size)+'%');
      } else if(v.op==='finish' && file.offset===file.size) {
        clearTimeout(timeout);
        const path=await ExportFile.finish(file.id);
        const { Share }=await import('nsh-extra');
        if (active!==file) return;
        result=(await Share.show({files:[path],title:file.name})).action;
        if (active!==file)return;
        active=null;
        progress.set('');
      } else throw Error('invalid');
      file.writing=false;
      reply(result);
    } catch {
      if(active===file){cancel(false);reply('error')}
    }
  };
  // Only accept paths that the native WebView itself reports. The untrusted
  // payload of a page message cannot choose what to reveal or share.
  const files=signal<WebViewDownload[]>([]);
  const known=new Set<string>();
  const onDownload=(item:WebViewDownload)=>{
    if(item.state==='started') known.add(item.id);
    if(!known.has(item.id))return;
    if(item.state!=='started') known.delete(item.id);
    const rest=files().filter(x=>x.id!==item.id);
    files.set(item.state==='cancelled'?rest:[item,...rest].slice(0,20));
  };
  return {mobile,receive,progress,reset,onDownload,files,cancel};
}

export function DownloadNotice(p:{downloads:ReturnType<typeof downloadController>; en:boolean}) {
  const d=p.downloads;
  const first=()=>d.files()[0];
  const tr=(zh:string,en:string)=>p.en?en:zh;
  const issue=signal('');
  const close=()=>{issue.set('');d.files.set(d.files().slice(1))};
  const open=async()=>{
    const file=first();
    if(file?.state!=='finished')return;
    try {
      if(mobile) {
        const {Share}=await import('nsh-extra');
        if(first()!==file)return;
        if((await Share.show({files:[file.path],title:file.filename})).action==='dismissed')return;
      } else await revealPath(file.path);
      if(first()===file)close();
    } catch { if(first()===file)issue.set(file.id); }
  };
  const copy=async()=>{
    const file=first();
    if (!file)return;
    try{if(await Clipboard.writeText(file.path)==='written' && first()===file)close()}catch{}
  };
  const label=()=>{
    const item=first();
    if(d.progress())return tr('准备导出 ','Exporting ')+d.progress();
    if(!item)return '';
    const state=item.state==='started'?tr('正在下载','Downloading'):item.state==='finished'?tr('下载完成','Downloaded'):tr('下载失败','Download failed');
    return state+' · '+item.filename;
  };
  return <View style={{backgroundColor:theme().side}}>
    {d.progress()||first()?<View class="flex-row items-center gap-1 px-3">
      <Caption grow>{label()}</Caption>
      {d.progress()?<Action name={tr('取消','Cancel')} run={d.cancel}/>:<View class="flex-row items-center">
        {first()?.state==='finished'?<Action name={mobile?tr('导出','Export'):tr('显示文件','Show file')} run={open}/>:null}
        {first() && issue()===first().id && !mobile?<Action icon="copy" iconOnly name={tr('复制路径','Copy path')} run={copy}/>:null}
        <Action icon="close" iconOnly name={tr('关闭','Dismiss')} run={close}/>
      </View>}
    </View>:null}
    {first() && issue()===first().id?<View class="px-3 pb-2" selectable><Text style={{color:theme().warn,fontSize:12}}>
      {mobile?tr('无法打开分享面板，请重试。','Cannot open share sheet. Try again.'):first().path}
    </Text></View>:null}
  </View>
}
