import {
  cleanup, Clipboard, computed, effect, host, locale, mount, nativeComponent, openUrl, platform,
  Scroll, signal, Storage, Text, View, WebView, windowSize, type NativeComponentRef, type WebViewRef,
} from 'nsh';
import { Input } from 'nsh/base';
import { Application as desktopApp, isAvailable } from 'nsh/desktop';
import { DesktopWindow, protectEditor } from './Desktop';
import { BackHandler } from 'nsh/mobile';
import { LinkPrompt } from './Links';
import { classicPath, emptyCatalog, parseEndpoint, protocol, validCatalog, externalLink, panelPath } from './model';
import { Action, Caption, compact, Logo, theme, titleOf } from './ui';
import { focusController, Reader, FileEditor } from './Focus';
import { Navigation } from './Navigation';
import { downloadController, DownloadNotice } from './Downloads';
import { usbTrial } from './generated/buildFlags';

const Frame = nativeComponent<{}, {packet:{data:string}}>('looklook.workspace', {props:[],events:['packet']});
const web = platform.os === 'web';
const desktop = !web && platform.desktop;
const usbAddress='http://127.0.0.1:17322';

function Application() {
  const catalog = signal(emptyCatalog(locale().startsWith('en')));
  const model = () => catalog();
  const tr = (zh:string,en:string) => model().en ? en:zh;
  const origin = signal('');
  const entryDevice = signal('');
  const address = () => origin()+(entryDevice()?'?d='+entryDevice():'');
  const draft = signal(desktop?'http://127.0.0.1:17321':'');
  const entered = signal(web);
  const invalid = signal(false);
  const configure = signal(false);
  const online = signal(false);
  const failure = signal('');
  const slow = signal(false);
  const signingIn = signal(false);
  const pending = signal('');
  const classicOrigin = signal('');
  const previous = signal<{base:string;url:string;kind:'classic'|'terminal'|'files'}|null>(null);
  const link=signal<{url:string;host:string}|null>(null);
  const usbPage=()=>previous()?.base===usbAddress;
  const previousError = signal(false);
  const previousTerminated = signal(false);
  const copying = signal(false);
  const browserError = signal(false);
  let previousFrame:WebViewRef|undefined;
  let previousBack=false;
  const confirmChange = signal('');
  const mounted = signal(false);
  const classic = signal('/');
  const full = signal(false);
  const collapsed = signal(false);
  const drawer = signal(false);
  const waitingForAccount=signal(false);
  const checking=signal(false);
  // The router reports a location before the workspace can accept intents.
  // Reserve its width to avoid resizing a live terminal. Never queue a click
  // across the initial account or computer selection.
  const navReady = computed(()=>!!model().scope && (model().enabled || !model().loading || model().cached || model().fault));
  const side = computed(()=>!checking() && !compact() && !full() && !collapsed() && !waitingForAccount());
  const width = computed(()=>Math.min(310,Math.max(268,Math.floor(windowSize().width*0.216))));
  const title = () => model().rows.find(x=>x.current)?.title || titleOf(model().page, model().en);
  let frame: NativeComponentRef | undefined;
  let native: WebViewRef | undefined;
  let id = '';
  let challenge = '';
  let invitation = {id:'',challenge:''};
  let back = false;
  let launch = 0;
  let trusted = false;
  let verified = false;
  function post(to:string, kind:string, payload:unknown) {
    if (!to) return;
    const data = JSON.stringify({protocol,id:to,kind,payload,challenge});
    if (web) frame?.command('post',data);
    else native?.postMessage(data);
  }
  function call(kind:string,payload:unknown) { post(id,kind,payload) }
  const focus = focusController(call);
  cleanup(focus.cancel);
  if (desktop) protectEditor(focus.dirty,()=>model().en,origin);
  const downloads = downloadController(call);
  const classicDownloads = downloadController(call);
  effect(()=>{
    const editing=!!focus.editor() && !checking();
    if (web) frame?.command('modal',editing?'on':'off');
  });
  const reading = () => !!focus.reading() && !!focus.dock();
  function layout(expanded:boolean) {
    focus.cancel();
    if (reading()) focus.closeReader();
    full.set(expanded);
    drawer.set(false);
    call('layout',expanded);
  }
  const intent = (action:string,key='',device='',born='') => {
    focus.cancel();
    if (action!=='scope' && action!=='refresh') drawer.set(false);
    if (!checking()) call('intent',{scope:model().scope,action,key,device,born});
  };
  const panel=(path:string,kind:'classic'|'terminal'|'files')=>{
    focus.cancel();
    const base=classicOrigin() || origin();
    downloads.cancel();
    link.set(null);
    previousBack=false;
    previousError.set(false);
    previousTerminated.set(false);
    browserError.set(false);
    copying.set(false);
    call('covered',true);
    previous.set({base,url:base+path,kind});
  };
  const switchClassic = async () => {
    focus.cancel();
    if (!web && origin()) return panel(classicPath(classic()),'classic');
    call('leaving',null);
    try {await host.call('classic')} catch {failure.set('classic')}
  };
  const externalClassic = async () => {
    const page=previous();
    if (!page)return;
    try {
      browserError.set(!(await openUrl(page.url)).opened);
    } catch {browserError.set(true)}
  };
  const copyPrevious = async () => {
    const page=previous();
    if(!page)return;
    try {
      const result=await Clipboard.writeText(page.url);
      if (result==='written') {
        copying.set(true);
        setTimeout(()=>copying.set(false),2000);
      } else browserError.set(true);
    } catch {browserError.set(true)}
  };
  const returnNext = () => {
    previous.set(null);
    previousFrame=undefined;
    classicDownloads.reset();
    previousBack=false;
    call('covered',false);
  };
  function receive(data:string) {
    if ((!web && !trusted) || typeof data !== 'string' || data.length>6000000) return;
    let v;
    try { v=JSON.parse(data); } catch { return; }
    if (v?.protocol!==protocol || typeof v.id!=='string' || v.id.length>80) return;
    if (v.kind==='hello') {
      // Android exposes WebView.postMessage to child frames. They cannot observe
      // this challenge sent to the trusted top document through the host ref.
      invitation={id:v.id,challenge:web?'web':Array.from(crypto.getRandomValues(new Uint32Array(4))).join('-')};
      post(v.id,'connect',invitation.challenge);
      return;
    }
    if (v.kind==='connected' && v.id===invitation.id && invitation.challenge && v.challenge===invitation.challenge) {
      if (v.id!==id) {
        verified=false;
        checking.set(false);
        focus.reset(true);
        downloads.reset();
        pending.set('');
        catalog.set(emptyCatalog(model().en));
        classic.set('/');
      }
      id=v.id;
      failure.set('');
      challenge=invitation.challenge;
      call('features',{desktop,os:platform.os,exportFile:downloads.mobile});
      call('layout',full());
      if (previous()) call('covered',true);
      return;
    }
    if (!id || v.id!==id || v.challenge!==challenge) return;
    if(!web && !checking() && !previous() && !link()) {
      if(v.kind==='link')link.set(externalLink(v.payload));
      if(v.kind==='panel' && verified) {
        const path=panelPath(v.payload);
        if(path)panel(path,path.startsWith('/view?')?'files':'terminal');
      }
    }
    if(v.kind==='compact' && full()){layout(false);return}
    if(v.kind==='classic' && !previous()) {void switchClassic();return}
    if(v.kind==='checking'){
      const wasChecking=checking();
      checking.set(v.payload!==false);
      if(checking()){focus.cancel();downloads.cancel();drawer.set(false)}
      else if(wasChecking && desktop && !previous() && !focus.editor())native?.focus();
    }
    if(v.kind==='export' && verified && !checking() && !previous() && online() && !waitingForAccount()) {
      void downloads.receive(v.payload);
      return;
    }
    focus.receive(v.kind,v.payload);
    if (v.kind==='phase') {
      const blocked = v.payload==='offline' || v.payload==='login';
      waitingForAccount.set(blocked);
      if (blocked) {
        focus.cancel();
        downloads.cancel();
        drawer.set(false);
        catalog.set(emptyCatalog(model().en));
      }
    }
    if(v.kind==='identity') {
      verified=v.payload===true;
      if(!verified)link.set(null);
    }
    if (v.kind==='identity' && v.payload===false) {
      focus.reset();
      downloads.reset();
      pending.set('');
      waitingForAccount.set(true);
    }
    if (v.kind==='identity' && v.payload===true) waitingForAccount.set(false);
    if (v.kind==='pending' && typeof v.payload==='string') pending.set(v.payload);
    if (v.kind==='classicPort' && desktop && /^http:\/\/127\.0\.0\.1:\d+$/.test(origin()) &&
      typeof v.payload==='number' && Number.isInteger(v.payload) && v.payload>0 && v.payload<65536) {
      classicOrigin.set('http://127.0.0.1:'+v.payload);
    }
    if (v.kind==='failure') {focus.cancel();failure.set('workspace')}
    if (v.kind==='location') {
      focus.cancel();
      classic.set(classicPath(v.payload));
      online.set(true);
      if (web) host.call('ready').catch(()=>{});
    }
    if (v.kind==='catalog') {
      if (v.payload === null) catalog.set(emptyCatalog(model().en));
      else if (validCatalog(v.payload)) {
        catalog.set(v.payload);
        classic.set(classicPath(v.payload.classic));
        online.set(true);
      }
    }
  }
  function disconnected(reason:string) {
    trusted=false;
    link.set(null);
    verified=false;
    checking.set(false);
    id='';challenge='';invitation={id:'',challenge:''};
    online.set(false);
    waitingForAccount.set(true);
    failure.set(reason);
    pending.set('');
    focus.reset(true);
    downloads.reset();
    catalog.set(emptyCatalog(model().en));
  }
  function navigation(url:string) {
    if(!url || url==='about:blank')return;
    const ours = url.startsWith(origin()+'/static/next/w/');
    if (trusted && !ours) disconnected('');
    trusted=ours;
    signingIn.set(!ours && (url.startsWith('https://looklook.dev/') || url===usbAddress+'/_next/pair'));
  }
  function connect(url:string,force=false) {
    const entry=parseEndpoint(url);
    const usb=usbTrial && platform.os==='android' && entry?.address===usbAddress;
    if (!entry || (!desktop && !web && !entry.origin.startsWith('https://') && !usb)) {invalid.set(true);return}
    const value=entry.origin;
    invalid.set(false);
    if (entry.address!==address() && origin() && online() && !force) {confirmChange.set(entry.address);return}
    confirmChange.set('');
    configure.set(false);
    drawer.set(false);
    if (entry.address===address() && online() && !failure() && !force) return;
    const attempt=++launch;
    // A renderer that has exited cannot be recovered by navigating its old
    // WebView. Mount a fresh one on an explicit retry. Ignore old callbacks.
    const replacing=mounted();
    mounted.set(false);
    native=undefined;
    back=false;
    disconnected('');
    if(entry.address!==address()) {
      focus.reset();
      classicOrigin.set('');
    }
    signingIn.set(false);
    classic.set('/');
    origin.set(value);
    entryDevice.set(entry.device);
    if (replacing) setTimeout(()=>{if(launch===attempt)mounted.set(true)},16);
    else mounted.set(true);
  }
  function openConfig(){
    invalid.set(false);
    confirmChange.set('');
    drawer.set(false);
    draft.set(address()||draft());
    configure.set(true);
  }
  if (!web) {
    const args=desktop ? desktopApp.launch().args : [];
    const portArg=(flag:string)=>{
      const value=Number(args.find(s=>s.startsWith(flag))?.slice(flag.length));
      return Number.isInteger(value) && value>0 && value<65536 ? 'http://127.0.0.1:'+value : '';
    };
    const trial=portArg('--trial-port=');
    Storage.getItem('origin').then(value=>{
      if (launch) return;
      if (trial) {
        connect(trial);
        classicOrigin.set(portArg('--classic-port='));
        entered.set(true);
        return;
      }
      const previous=value && parseEndpoint(value);
      if (previous && (desktop || previous.origin.startsWith('https://'))) connect(previous.address);
      else openConfig();
      entered.set(true);
    }).catch(()=>{openConfig();entered.set(true)});
    effect(()=>{
      if (online() && origin() && origin()!==trial && origin()!==usbAddress) Storage.setItem('origin',address()).catch(()=>{});
    });
  }
  if (platform.os==='android') BackHandler.on('press',()=>{
    if(link()){link.set(null);return true}
    if (previous()) {
      if (previousBack)previousFrame?.goBack();else returnNext();
      return true;
    }
    if (configure() && origin()) { configure.set(false); return true; }
    if (drawer()) { drawer.set(false); return true; }
    if (focus.load()!=='idle') { focus.cancel(); return true; }
    if (focus.editor()) { focus.back.set(focus.back()+1); return true; }
    if (reading()) { focus.closeReader();return true; }
    if (back) { native?.goBack(); return true; }
    return false;
  });
  effect(()=>{
    slow.set(false);
    if (!web && !mounted() || online() || signingIn() || failure()) return;
    const timer=setTimeout(()=>slow.set(true),11000);
    cleanup(()=>clearTimeout(timer));
  });
  effect(()=>{if (!compact()) drawer.set(false)});
  const nav = () => <Navigation model={model()} intent={intent} collapse={()=>compact()?drawer.set(false):collapsed.set(true)}
    classic={switchClassic} connect={openConfig} expand={()=>layout(true)} onWeb={web}/>;
  const toggle = ()=> {
    if (full()) layout(false);
    else if (compact()) drawer.set(!drawer());
    else collapsed.set(!collapsed());
  };
  const workspace = (attempt:number,base:string,device:string) => <WebView class="flex-1" ref={r=>{if(launch===attempt)native=r}}
    src={base+'/static/next/w/'+(device?'?d='+device:'')} allowOrigin={base} zoomable
    onMessage={e=>{if(launch===attempt)receive(e.data)}}
    onDownload={e=>{if(launch===attempt)downloads.onDownload(e)}}
    onLoadStart={e=>{if(launch===attempt)navigation(e.url)}}
    onLoad={e=>{if(launch===attempt)navigation(e.url)}}
    onNavigationStateChange={e=>{if(launch===attempt){back=e.canGoBack;navigation(e.url)}}}
    onError={e=>{if(launch===attempt && (!online() || e.code!=='ERR_ACCESS_DENIED'))disconnected(e.code||'load')}}/>;
  const terminatedText = () => tr('系统网页组件已退出。请重试，或在电脑上打开经典版。','The system WebView stopped. Retry or open Classic on your computer.');
  const errorText = () => failure()==='classic' ? tr('无法打开浏览器，请手动启动经典版','Open Classic in your browser') :
    failure()==='ERR_NSH_WEBVIEW_TERMINATED' ? terminatedText() :
    failure()==='ERR_FEATURE_UNAVAILABLE_ON_PLATFORM' ? tr('请安装系统 WebView 组件，或用浏览器打开 Next','Install the system WebView or open Next in a browser.') :
    origin()===usbAddress ? tr('未能打开工作区。请检查 USB 连接和配对，或在电脑上打开经典版。','Check USB pairing or open Classic on your computer.') :
    failure() ? tr('工作区加载失败。请检查连接或打开经典版。','Workspace unavailable. Check the connection or open Classic.') :
    tr('尚未连上 Next。请确认电脑正在运行试用版入口。','Still connecting. Check that the Next console is running.');
  const pendingText = () => {
    const state=pending()||model().pending;
    if (state==='waiting')return tr('首句仍在等待发送。切回经典版后，请勿重复发送。','First message queued here. Do not resend it in Classic.');
    if (state==='sending')return tr('消息正在发送。切换不会撤销，请先核对结果。','Sending. Switching does not cancel it. Check before resending.');
    if (state==='failed'||state==='unknown')return tr('请先核对原文和发送结果，再决定是否重发。','Check delivery before sending again.');
    return '';
  };
  return <View class="flex-1 pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)] pr-[env(safe-area-inset-right)]"
    style={{backgroundColor:theme().base}}>
    <View class="flex-1 flex-row" accessibilityElementsHidden={!!previous()||!!link()} importantForAccessibility={previous()||link()?'no-hide-descendants':'auto'}>
      {side()?<View style={{width:width()}}>
        {navReady()?nav():<View class="flex-1 p-4 gap-3" style={{backgroundColor:theme().side,borderRightWidth:1,borderColor:theme().line}}>
          <View class="flex-row items-center gap-2"><Logo/><Caption strong size={17}>Looklook Next</Caption></View>
          <Caption color={theme().hint}>{failure()?tr('工作区不可用','Workspace unavailable'):tr('正在加载工作区…','Loading workspace…')}</Caption>
        </View>}
      </View>:null}
      <View class="flex-1" style={{minWidth:0}}>
        <View class="flex-row items-center gap-1" style={{height:compact()?48:47,paddingHorizontal:compact()?6:13,borderBottomWidth:1,borderColor:theme().line}}>
          {!checking() && !side() && !waitingForAccount() && (navReady() || full())?<Action icon="menu" name={full()?tr('返回 Next 导航','Use Next navigation'):tr('打开导航','Open navigation')} iconOnly run={toggle}/>:null}
          {full() && !checking()?<Action name={tr('返回 Next','Next')} run={()=>layout(false)}/>:null}
          <View class="flex-1" style={{minWidth:0,paddingHorizontal:4}}>
            <Caption strong size={14} color={theme().ink}>{online() && !checking()?title():'Looklook Next'}</Caption>
            {!checking()&&compact()&&model().host?<Caption size={11} color={theme().hint}>{model().host}</Caption>:null}
          </View>
          {!checking() && !compact() && model().host?<Caption size={12} color={theme().hint}>{model().host}</Caption>:null}
          {!checking() && (model().cached || model().fault || (model().network && model().network!=='online'))?
            <Action icon="refresh" name={tr('重新连接','Reconnect')} run={()=>intent('refresh')}/>:null}
          {checking()? null : focus.load()==='loading'?<Action name={tr('取消加载','Cancel loading')} icon="close" run={focus.cancel}/> :
            focus.code() ? <Action name={tr('代码','Code')} icon="code" iconOnly={compact()} run={focus.open}/> :
            focus.chat() && !reading() ? <Action name={tr('专注阅读','Focus')} icon="read" iconOnly={compact()} run={focus.open}/>:null}
          {!checking() && !compact() && model().enabled?<Action icon={full()?'menu':'full'} name={full()?tr('简洁导航','Simple navigation'):tr('完整导航','Full navigation')} small run={()=>layout(!full())}/>:null}
          {!web?<Action icon="online" name={tr('连接设置','Connection')} iconOnly run={openConfig}/>:null}
          {!checking() && compact() && model().canCreate?<Action iconOnly icon="plus" name={titleOf('new',model().en)} run={()=>intent('create')}/>:null}
          {!side() || !navReady() || failure() || !online()?<Action icon="classic" name={tr('经典版','Classic')} disabled={!web&&!origin()} run={switchClassic}/>:null}
        </View>
        {focus.load()==='failed'?<View class="flex-row items-center gap-1 px-3" style={{backgroundColor:theme().warnBg,minHeight:46}}>
          <Text class="flex-1" style={{fontSize:13,color:theme().warn}}>{focus.code()?tr('代码编辑器加载失败','Could not load the editor'):tr('专注阅读加载失败','Could not load the reader')}</Text>
          <Action name={tr('重试','Retry')} run={focus.open}/>
          <Action name={tr('关闭提示','Dismiss')} icon="close" iconOnly run={focus.cancel}/>
        </View>:null}
        {failure()||slow()?<View class="flex-row items-center gap-1 px-3" style={{backgroundColor:theme().warnBg,minHeight:46}}>
          <Text class="flex-1" style={{fontSize:13,color:theme().warn}}>{errorText()}</Text>
          {web?<Action name={tr('打开经典版','Open Classic')} run={switchClassic}/>:<Action name={tr('重连','Retry')} run={()=>connect(address(),true)}/>}
        </View>:null}
        {pendingText()?<View class="px-3 py-2" style={{backgroundColor:theme().warnBg}}>
          <Text style={{fontSize:13,color:theme().warn}}>{pendingText()}</Text>
        </View>:null}
        <View class="flex-1">
        {web ? <Frame ref={r=>frame=r} class="flex-1" onPacket={e=>receive(e.data)}/> :
          mounted()?workspace(launch,origin(),entryDevice()):null}
        {reading() && !checking()?<Reader focus={focus} en={model().en}/>:null}
        </View>
        {!web?<DownloadNotice downloads={downloads} en={model().en}/>:null}
      </View>
      {focus.editor()?<FileEditor focus={focus} en={model().en} paused={checking()} classic={switchClassic}/>:null}
      {compact() && drawer() && navReady()?<View class="absolute inset-0 flex-row">
        <View style={{width:Math.min(336,windowSize().width-16)}}>{nav()}</View>
        <View class="flex-1" style={{backgroundColor:'#00000044'}} onPress={()=>drawer.set(false)}/>
      </View>:null}
      {entered() && configure() ?<Scroll class="absolute inset-0" contentClass="grow items-center justify-center p-5" style={{backgroundColor:theme().side}}>
        <View class="w-full gap-4 p-5" style={{maxWidth:450,borderRadius:20,backgroundColor:theme().base,borderColor:theme().line,borderWidth:1}}>
          <View class="flex-row items-center gap-2"><Logo/><Caption strong size={18}>Looklook Next</Caption></View>
          <Text style={{color:theme().ink,fontSize:18,fontWeight:600}}>{tr('连接你的看看','Connect to Looklook')}</Text>
          <Text style={{color:theme().hint,fontSize:14,lineHeight:22}}>{tr('输入已启用 Next 的管理台地址。账号和访问码在管理台中验证。','Enter a Next-enabled console. Sign in inside that console.')}</Text>
          <Input accessibilityLabel={tr('管理台地址','Console address')} placeholder="https://" autoCorrect={false} autoCapitalize="none"
            value={draft()} onChange={v=>{confirmChange.set('');invalid.set(false);draft.set(v.value)}} onSubmit={v=>connect(v.text)}
            style={{paddingHorizontal:12,height:46,borderRadius:10,borderColor:theme().line,borderWidth:1,color:theme().ink,fontSize:15}}/>
          {invalid()?<Text style={{fontSize:13,color:theme().danger}}>{tr('请填写 HTTPS 管理台地址，参数只支持电脑编号 ?d=。','Enter the HTTPS console URL. Only the device parameter ?d= is supported.')}</Text>:null}
          {confirmChange()?<Text style={{color:theme().warn,fontSize:13}}>{tr('更换地址会关闭当前页面，请先完成上传和发送。','Changing the address closes this page. Finish uploads and sending first.')}</Text>:null}
          {confirmChange()?<Action primary name={tr('确认更换地址','Confirm change')} run={()=>connect(confirmChange(),true)}/>:
            <Action primary name={tr('连接','Connect')} run={()=>connect(draft())}/>}
          {usbTrial && platform.os==='android' && !confirmChange()?<Action icon="devices" name={tr('通过 USB 配对','Pair over USB')} run={()=>connect(usbAddress)}/>:null}
          {origin()?<Action name={tr('返回工作区','Return to workspace')} run={()=>configure.set(false)}/>:null}
          {origin()?<Action icon="classic" name={tr('打开经典版','Open Classic')} run={switchClassic}/>:null}
        </View>
      </Scroll>:null}
    </View>
    {link()?<LinkPrompt link={link()!} en={model().en} close={()=>link.set(null)}/>:null}
    {previous()?<View class="absolute inset-0 pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)] pr-[env(safe-area-inset-right)]" style={{backgroundColor:theme().base}}>
      <View class="flex-row items-center px-2 gap-1" style={{height:48,borderBottomWidth:1,borderColor:theme().line}}>
        <Action name={tr('返回 Next','Back to Next')} icon="back" run={returnNext}/>
        <Caption grow strong color={theme().ink}>{previous()?.kind==='classic'?tr('经典版','Classic'):
          previous()?.kind==='terminal'?tr('终端','Terminal'):tr('文件','File')}</Caption>
        {!usbPage()?<Action name={copying()?tr('已复制','Copied'):tr('复制地址','Copy address')} icon={copying()?'check':'copy'} iconOnly={compact()} run={copyPrevious}/>:null}
        {!usbPage()?<Action name={tr('浏览器打开','Open in browser')} icon="classic" iconOnly={compact()} run={externalClassic}/>:null}
      </View>
      <View class="px-3 py-2" style={{backgroundColor:pendingText()?theme().warnBg:theme().side}}>
        <Text style={{fontSize:12,color:pendingText()?theme().warn:theme().hint}}>
          {pendingText()||tr('返回 Next 会关闭此页，请先完成上传、发送和保存。','Finish uploads, sending and saving before returning to Next. This page will close.')}
        </Text>
      </View>
      {previousError() || browserError()?<View class="p-3 gap-2">
        <Text style={{fontSize:13,color:theme().warn}}>{previousTerminated()?terminatedText():usbPage()?tr('请检查 USB 配对，或直接在电脑上打开原版。','Check USB pairing or open Classic on your computer.'):tr('请复制地址，或直接启动原来的看看。','Copy this address or launch the original Looklook app.')}</Text>
        {!usbPage()?<Input value={previous()!.url} readonly selectTextOnFocus accessibilityLabel={tr('页面地址','Page address')}
          style={{height:44,fontSize:14,color:theme().ink}}/>:null}
        {previousError()?<Action icon="refresh" name={tr('重试','Retry')} run={()=>{
          previousError.set(false);
          if(previousTerminated())previousTerminated.set(false);
          else previousFrame?.reload();
        }}/>:null}
      </View>:null}
      {previousTerminated()?null:<WebView class="flex-1" ref={r=>previousFrame=r} src={previous()!.url} allowOrigin={previous()!.base}
        zoomable onDownload={classicDownloads.onDownload} onNavigationStateChange={event=>{previousBack=event.canGoBack}}
        onLoad={()=>previousError.set(false)} onError={e=>{
          if(e.code==='ERR_NSH_WEBVIEW_TERMINATED'){
            previousFrame=undefined;
            previousBack=false;
            classicDownloads.reset();
            previousTerminated.set(true);
          }
          previousError.set(true);
        }}/>}
      <DownloadNotice downloads={classicDownloads} en={model().en}/>
    </View>:null}
  </View>
}

mount(()=>isAvailable?<DesktopWindow render={()=><Application/>}/>:<Application/>);
