import {
  cleanup, Clipboard, computed, effect, host, locale, mount, nativeComponent, openUrl, platform,
  Keyboard, keymap, keyboardFrame, lifecycle, network, safeArea, wakeCount,
  Scroll, signal, Storage, Text, View, WebView, windowSize, type NativeComponentRef, type WebViewRef,
} from 'nsh';
import { Input } from 'nsh/base';
import { Application as desktopApp, isAvailable } from 'nsh/desktop';
import { DesktopWindow, protectEditor } from './Desktop';
import { BackHandler } from 'nsh/mobile';
import { LinkPrompt } from './Links';
import { SignInView } from './SignInView';
import { loginOrigin } from './signIn';
import { backDispatcher, edgeDismiss, inspectHistory } from './nativeNavigation';
import { retryableLoad, retryDelay, statusLabel, statusOf } from './connectivity';
import { classicPath, emptyCatalog, parseEndpoint, protocol, validCatalog, externalLink, panelPath } from './model';
import { Action, Caption, compact, Icon, Logo, theme, titleOf } from './ui';
import { focusController, Reader, FileEditor } from './Focus';
import { Navigation } from './Navigation';
import { downloadController, DownloadNotice } from './Downloads';
import { usbTrial } from './generated/buildFlags';

const Frame = nativeComponent<{}, {packet:{data:string}}>('looklook.workspace', {props:[],events:['packet']});
const web = platform.os === 'web';
const desktop = !web && platform.desktop;
const mobile = platform.os==='android' || platform.os==='ios';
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
  const signIn = signal(false);
  const manual = signal(!mobile);
  const saved = signal('');
  const saveError = signal(false);
  let saveQueue = Promise.resolve();
  let lastChoice=0;
  // Save an explicit, validated HTTPS address independently of the workspace
  // handshake. Only the WebView's site store ever handles login cookies.
  function remember(value:string){
    const n=++lastChoice;
    saveQueue=saveQueue.then(async()=>{
      if(n!==lastChoice)return;
      try {
        if(value)await Storage.setItem('origin',value);
        else await Storage.removeItem('origin');
        if(n===lastChoice){saved.set(value);saveError.set(false)}
      }catch{if(n===lastChoice)saveError.set(true)}
    });
  }
  const details = signal(false);
  const confirmReload = signal(false);
  const drawerBack=signal(0);
  const historyBack=backDispatcher();
  const receivedPage=signal(false);
  const attempts=signal(0);
  const bootFailed=signal(false);
  const opening=signal(false);
  let openingTimer:ReturnType<typeof setTimeout>|undefined;
  const finishOpening=()=>{clearTimeout(openingTimer);opening.set(false)};
  // A local desktop listener or a paired USB WebView is still reachable
  // over loopback when the OS has no default Wi-Fi or cellular network.
  const offline=()=>origin().startsWith('https://') && !network().online;
  const online = signal(false);
  const failure = signal('');
  const slow = signal(false);
  const signingIn = signal(false);
  const pending = signal('');
  const stream = signal('');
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
  let panelSequence=0;
  let documentId=0;
  let supportsBack=false;
  let supportsResume=false;
  let backTicket=0;
  let backInFlight=0;
  let reconnectAt=0;
  let portalTimer:ReturnType<typeof setTimeout> | undefined;
  const status=computed(()=>statusOf({
    error:failure(), login:signingIn(),ready:online(),slow:slow(),
    network:offline()?'none':model().network, cached:model().cached,
    fault:model().fault || stream()==='lost',waiting:waitingForAccount(),
  }));
  const warn=()=>!['online','opening','auth'].includes(status());
  const connectionName=()=>warn()?statusLabel(status(),model().en):
    opening()?tr('连接详情','Connection details'):
    saveError()?tr('未能保存连接选择','Could not save connection preference'):tr('连接设置','Connection');
  const showDetails = () => {
    drawer.set(false);
    confirmReload.set(false);
    details.set(true);
  };
  const hideDetails=()=>{details.set(false);confirmReload.set(false)};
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
  // The mobile console already owns the title, Back and session commands.
  // Keep the computer visible here without repeating the conversation name.
  const computerOnly=()=>compact() && online() && !checking() && model().page==='session' && !reading();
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
    ++panelSequence;
    historyBack.invalidate();
    hideDetails();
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
    ++panelSequence;
    historyBack.invalidate();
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
        supportsBack=false;
        supportsResume=false;
        backInFlight=0;
        stream.set('');
        historyBack.invalidate();
        checking.set(false);
        focus.reset(true);
        downloads.reset();
        pending.set('');
        catalog.set(emptyCatalog(model().en));
        classic.set('/');
      }
      id=v.id;
      finishOpening();
      failure.set('');
      bootFailed.set(false);
      receivedPage.set(true);
      attempts.set(0);
      challenge=invitation.challenge;
      call('features',{desktop,os:platform.os,exportFile:downloads.mobile});
      call('overlay',activeOverlay());
      call('layout',full());
      if (previous()) call('covered',true);
      return;
    }
    if (!id || v.id!==id || v.challenge!==challenge) return;
    if(v.kind==='backReady'){supportsBack=v.payload===true;return}
    if(v.kind==='resumeReady'){supportsResume=v.payload===true;return}
    if(v.kind==='backResult'){
      if(!backInFlight || v.payload?.ticket!==backInFlight)return;
      backInFlight=0;
      if(v.payload.root===true && !activeOverlay() && !checking() && !previous() &&
        model().page==='home' && platform.os==='android')BackHandler.exitApp();
      return;
    }
    if(v.kind==='dismiss'){
      if(web && v.payload && v.payload===activeOverlay())dismissOverlay();
      return;
    }
    if(v.kind==='stream'){
      if(v.payload==='lost'||v.payload==='ready'||v.payload==='')stream.set(v.payload);
      return;
    }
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
    if (v.kind==='failure') {focus.cancel();failure.set(v.payload==='device'?'device':'workspace')}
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
    backInFlight=0; supportsBack=false; supportsResume=false; historyBack.invalidate();
    stream.set('');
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
    if(!ours)finishOpening();
    if (trusted && !ours) disconnected('');
    trusted=ours;
    signingIn.set(!ours && (url.startsWith('https://looklook.dev/') || url===usbAddress+'/_next/pair'));
  }
  function connect(url:string,force=false,chosen=false) {
    const entry=parseEndpoint(url);
    const usb=usbTrial && platform.os==='android' && entry?.address===usbAddress;
    if (!entry || (!desktop && !web && !entry.origin.startsWith('https://') && !usb)) {invalid.set(true);return}
    const value=entry.origin;
    invalid.set(false);
    if(mobile && value===loginOrigin){startLogin();return}
    if(mobile && configure())Keyboard.dismiss();
    if (entry.address!==address() && origin() && (online()||receivedPage()) && !force) {confirmChange.set(entry.address);return}
    if(chosen && !usb && value.startsWith('https://'))remember(entry.address);
    confirmChange.set('');
    hideDetails();
    configure.set(false);
    drawer.set(false);
    if (entry.address===address() && (online() || (receivedPage() && !signingIn() && !failure())) && !force) return;
    const attempt=++launch;
    clearTimeout(portalTimer);
    ++documentId;
    // Keep the same controls mounted across empty-document retries. A slow
    // network should not make Connection disappear underneath a finger.
    clearTimeout(openingTimer);
    const continuing=entry.address===address() && (!!failure() || opening());
    opening.set(continuing);
    if(!continuing)openingTimer=setTimeout(()=>{
      if(attempt===launch)opening.set(true);
    },320);
    // A renderer that has exited cannot be recovered by navigating its old
    // WebView. Mount a fresh one on an explicit retry. Ignore old callbacks.
    const replacing=mounted();
    mounted.set(false);
    native=undefined;
    back=false;
    disconnected('');
    receivedPage.set(false);
    bootFailed.set(false);
    if(!force || entry.address!==address())attempts.set(0);
    if(entry.address!==address()) {
      focus.reset();
      classicOrigin.set('');
    }
    signingIn.set(false);
    const launchRoute='/'+(entry.device?'?d='+entry.device:'');
    classic.set(launchRoute);
    origin.set(value);
    entryDevice.set(entry.device);
    if (replacing) portalTimer=setTimeout(()=>{if(launch===attempt)mounted.set(true)},16);
    else mounted.set(true);
  }
  function startLogin(){
    if(mobile)Keyboard.dismiss();
    if(id)call('covered',true);
    signIn.set(true);
  }
  function endLogin(address?:string){
    signIn.set(false);
    if(id)call('covered',false);
    if(address){manual.set(true);draft.set(address);connect(address,false,true)}
  }
  function openConfig(){
    hideDetails();
    invalid.set(false);
    confirmChange.set('');
    drawer.set(false);
    draft.set(address()||draft());
    manual.set(!mobile || !!origin());
    configure.set(true);
  }
  cleanup(()=>{clearTimeout(portalTimer);clearTimeout(openingTimer);historyBack.invalidate()});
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
      if (previous && previous.origin!==usbAddress && (desktop || previous.origin.startsWith('https://'))) {
        saved.set(previous.address);
        if(mobile && previous.origin===loginOrigin)openConfig();
        else connect(previous.address);
      }
      else openConfig();
      entered.set(true);
    }).catch(()=>{openConfig();entered.set(true)});
    if(desktop)effect(()=>{
      if(online() && origin() && origin()!==trial && origin().startsWith('http://') && origin()!==usbAddress)remember(address());
    });
  }
  function activeOverlay() {
    if(link())return 'link';
    if(previous())return 'panel';
    if(signIn())return 'login';
    if(configure())return origin()||mobile && manual()?'configure':'';
    if(details())return 'details';
    if(drawer())return 'drawer';
    if(checking())return '';
    if(focus.editor())return 'editor';
    if(focus.load()!=='idle')return 'loading';
    if(reading())return 'reader';
    return '';
  }
  function dismissOverlay() {
    switch(activeOverlay()){
      case 'link':link.set(null);break;
      case 'panel':returnNext();break;
      case 'login':endLogin();break;
      case 'configure':
        if(confirmChange())confirmChange.set('');
        else if(!origin())manual.set(false);
        else configure.set(false);
        break;
      case 'details':if(confirmReload())confirmReload.set(false);else hideDetails();break;
      case 'drawer':drawerBack.set(drawerBack()+1);break;
      case 'editor':case 'reader':focus.back.set(focus.back()+1);break;
      case 'loading':focus.cancel();break;
      default:return false;
    }
    return true;
  }
  // Escape belongs to the editor, search field or terminal when no shell
  // surface is open. In particular it must never be a global 'go home'.
  effect(()=>{
    const overlay=activeOverlay();
    historyBack.invalidate();
    backInFlight=0;
    if(web)call('overlay',overlay);
    if(!overlay)return;
    cleanup(keymap.bind('escape',()=>{dismissOverlay()}));
    if(desktop)cleanup(keymap.bind(platform.os==='macos'?'cmd+[':'alt+left',()=>{
      if(overlay==='panel')legacyBack(true);
      else dismissOverlay();
    }));
  });
  function legacyBack(inPanel:boolean) {
    const ref=inPanel?previousFrame:native;
    const sequence=panelSequence, generation=launch, doc=documentId;
    const known=inPanel?previousBack:back;
    if(!ref){
      if(inPanel)returnNext();
      return inPanel;
    }
    const current=()=>launch===generation && panelSequence===sequence &&
      (inPanel?previousFrame===ref && activeOverlay()==='panel':
        documentId===doc && native===ref && !activeOverlay() && !checking());
    void historyBack.handle(
      async()=> (await ref.evaluate(inspectHistory,{timeout:650})).value,
      current,()=>ref.goBack(),
      ()=>{if(inPanel)returnNext();else BackHandler.exitApp()},
      known,inPanel?!previousBack:!receivedPage() && !online(),
    );
    return true;
  }
  function goBack() {
    if(activeOverlay()==='panel')return legacyBack(true);
    if(dismissOverlay())return true;
    if(checking())return true;
    if(!mounted())return false;
    if(supportsBack && id && trusted && online()) {
      if(backInFlight)return true;
      const ticket=++backTicket;
      backInFlight=ticket;
      call('back',ticket);
      // Lost acknowledgment: release the latch, never replay a back step.
      setTimeout(()=>{if(backInFlight===ticket)backInFlight=0},1100);
      return true;
    }
    return legacyBack(false);
  }
  const edge=edgeDismiss(activeOverlay,dismissOverlay);
  if(platform.os==='android') {
    // Android sends progress.end *and* press. Only press commits navigation.
    BackHandler.on('press',goBack);
  }
  const canSwipe=()=>!activeOverlay() && !checking() && !configure() && !signingIn();
  function retryInPlace(manual:boolean,networkChanged=false){
    if(!id || !online() || previous() || checking() || signIn() || configure())return;
    const now=Date.now();
    if(now-reconnectAt<(manual?700:1400))return;
    reconnectAt=now;
    call('resume',{scope:model().scope,device:model().selected,manual,networkChanged});
    // The older workspace only understands refresh. Limit this to deliberate
    // interaction: old RTC clients may turn an unspecific refresh into reload.
    if(!supportsResume && manual && model().scope && model().network==='online')intent('refresh');
  }
  function retry(){
    if(online() && id && !failure()){
      hideDetails();
      retryInPlace(true);
      return;
    }
    if(receivedPage() && failure()!=='ERR_NSH_WEBVIEW_TERMINATED' && !bootFailed() && !confirmReload()){
      details.set(true);
      confirmReload.set(true);
      return;
    }
    attempts.set(0);
    connect(address(),true);
  }
  // A suspended WebView can miss online or visibilitychange. Coalesce native
  // lifecycle and route notifications. Never use a remount as a keep-alive.
  let asleep=false, lostNetwork=false, wake=wakeCount(), previousKind=network().kind;
  let settle:ReturnType<typeof setTimeout>|undefined;
  effect(()=>{
    const phase=lifecycle(), current=network(), nextWake=wakeCount();
    if(web)return;
    if(phase==='background'){asleep=true;clearTimeout(settle)}
    if(offline()){lostNetwork=true;clearTimeout(settle);return}
    if(phase!=='active')return;
    const changed=previousKind!==current.kind && current.kind!=='unknown' && previousKind!=='unknown';
    const networkChanged=lostNetwork || changed;
    const resume=asleep || networkChanged || nextWake!==wake;
    previousKind=current.kind;wake=nextWake;asleep=lostNetwork=false;
    if(!resume)return;
    clearTimeout(settle);
    const gen=launch;
    settle=setTimeout(()=>{
      if(gen!==launch || lifecycle()!=='active' || offline())return;
      if(bootFailed() && !receivedPage() && !activeOverlay() && !signingIn()){
        if(origin()!==usbAddress && !focus.dirty() && !pending())connect(address(),true);
      } else retryInPlace(false,networkChanged);
    },350);
  });
  cleanup(()=>clearTimeout(settle));
  effect(()=>{
    if(web || !bootFailed() || !address() || signingIn() || origin()===usbAddress ||
      offline() || lifecycle()!=='active' ||
      activeOverlay() || configure() || focus.dirty() || pending() || receivedPage())return;
    const n=attempts();
    if(n>=6)return;
    const gen=launch;
    const timer=setTimeout(()=>{
      if(gen!==launch)return;
      attempts.set(n+1);
      connect(address(),true);
    },retryDelay(n));
    cleanup(()=>clearTimeout(timer));
  });
  effect(()=>{
    slow.set(false);
    if (!web && !mounted() || online() || signingIn() || failure()) return;
    const timer=setTimeout(()=>slow.set(true),11000);
    cleanup(()=>clearTimeout(timer));
  });
  effect(()=>{if (!compact()) drawer.set(false)});
  const nav = () => <Navigation model={model()} back={drawerBack()} intent={intent} collapse={()=>compact()?drawer.set(false):collapsed.set(true)}
    classic={switchClassic} connect={openConfig} expand={()=>layout(true)} onWeb={web}/>;
  const toggle = ()=> {
    if (full()) layout(false);
    else if (compact()) drawer.set(!drawer());
    else collapsed.set(!collapsed());
  };
  const workspace = (attempt:number,base:string,device:string) => <WebView testID="next-workspace" class="flex-1" ref={r=>{if(launch===attempt)native=r}}
    src={base+'/static/next/w/'+(device?'?d='+device:'')} allowOrigin={base} zoomable
    ios={{allowsBackForwardNavigationGestures:canSwipe()}}
    desktop={{allowsBackForwardNavigationGestures:canSwipe()}}
    onMessage={e=>{if(launch===attempt)receive(e.data)}}
    onDownload={e=>{if(launch===attempt)downloads.onDownload(e)}}
    onLoadStart={e=>{if(launch===attempt){++documentId;historyBack.invalidate();navigation(e.url)}}}
    onLoad={e=>{if(launch===attempt){
      navigation(e.url);
      if(e.url && e.url!=='about:blank')finishOpening();
      if(!failure() && trusted)receivedPage.set(true);
    }}}
    onNavigationStateChange={e=>{if(launch===attempt){back=e.canGoBack;navigation(e.url)}}}
    onError={e=>{
      if(launch!==attempt || e.code==='ERR_ACCESS_DENIED' && receivedPage())return;
      const code=e.code||'load';
      const empty=!receivedPage() && !online() && !signingIn() && !pending();
      if(empty || code==='ERR_NSH_WEBVIEW_TERMINATED') {
        disconnected(code);
        finishOpening();
        if(code==='ERR_NSH_WEBVIEW_TERMINATED')signingIn.set(false);
        bootFailed.set(empty && retryableLoad(code,e.message,attempts()));
      } else if(!online())failure.set(code);
    }}/>;
  const terminatedText = () => tr('系统网页组件已退出。请重试，或在电脑上打开经典版。','The system WebView stopped. Retry or open Classic on your computer.');
  const errorText = () => failure()==='classic' ? tr('无法打开浏览器，请手动启动经典版','Open Classic in your browser') :
    failure()==='device' ? tr('所选电脑已不可用，请重新选电脑。','The selected computer is unavailable. Choose another computer.') :
    failure()==='ERR_NSH_WEBVIEW_TERMINATED' ? terminatedText() :
    failure()==='ERR_FEATURE_UNAVAILABLE_ON_PLATFORM' ? tr('请安装系统 WebView 组件，或用浏览器打开 Next','Install the system WebView or open Next in a browser.') :
    origin()===usbAddress ? tr('未能打开工作区。请检查 USB 连接和配对，或在电脑上打开经典版。','Check USB pairing or open Classic on your computer.') :
    failure() ? tr('工作区加载失败。请检查连接或打开经典版。','Workspace unavailable. Check the connection or open Classic.') :
    tr('正在等待 Next 工作区。已打开的页面可以继续使用。','Waiting for the workspace. You can keep using the current page.');
  const pendingText = () => {
    const state=pending()||model().pending;
    if (state==='waiting')return tr('首句仍在等待发送。切回经典版后，请勿重复发送。','First message queued here. Do not resend it in Classic.');
    if (state==='sending')return tr('消息正在发送。切换不会撤销，请先核对结果。','Sending. Switching does not cancel it. Check before resending.');
    if (state==='failed'||state==='unknown')return tr('请先核对原文和发送结果，再决定是否重发。','Check delivery before sending again.');
    return '';
  };
  const pane=(generation:number,url:string,base:string)=><WebView class="flex-1" ref={r=>{if(panelSequence===generation)previousFrame=r}} src={url} allowOrigin={base}
    zoomable ios={{allowsBackForwardNavigationGestures:!link()}} desktop={{allowsBackForwardNavigationGestures:!link()}}
    onDownload={event=>{if(panelSequence===generation)classicDownloads.onDownload(event)}}
    onNavigationStateChange={event=>{if(panelSequence===generation)previousBack=event.canGoBack}}
    onLoad={()=>{if(panelSequence===generation)previousError.set(false)}} onError={e=>{
      if(panelSequence!==generation)return;
      if(e.code==='ERR_NSH_WEBVIEW_TERMINATED'){
        ++panelSequence;
        previousFrame=undefined;
        previousBack=false;
        classicDownloads.reset();
        previousTerminated.set(true);
      }
      previousError.set(true);
    }}/>;
  const covered=()=>!!previous()||!!link()||signIn()||details();
  const mobileBottom=()=>mobile?Math.max(keyboardFrame().height,safeArea().bottom):safeArea().bottom;
  return <View class="flex-1 pt-[env(safe-area-inset-top)] pl-[env(safe-area-inset-left)] pr-[env(safe-area-inset-right)]"
    onTouchStartCapture={platform.os==='ios'?edge.begin:undefined}
    onTouchMoveCapture={platform.os==='ios'?edge.move:undefined}
    onTouchEndCapture={platform.os==='ios'?edge.end:undefined}
    onTouchCancelCapture={platform.os==='ios'?edge.cancel:undefined}
    style={{backgroundColor:theme().base,paddingBottom:mobileBottom()}}>
    <View class="flex-1 flex-row" accessibilityElementsHidden={covered()} importantForAccessibility={covered()?'no-hide-descendants':'auto'}>
      {side()?<View style={{width:width()}}>
        {navReady()?nav():<View class="flex-1 p-4 gap-3" style={{backgroundColor:theme().side,borderRightWidth:1,borderColor:theme().line}}>
          <View class="flex-row items-center gap-2"><Logo/><Caption strong size={17}>Looklook Next</Caption></View>
          <Caption color={theme().hint}>{failure()?tr('工作区不可用','Workspace unavailable'):tr('正在加载工作区…','Loading workspace…')}</Caption>
        </View>}
      </View>:null}
      <View class="flex-1" style={{minWidth:0}}>
        <View class="flex-row items-center gap-1" style={{height:compact()?44:47,paddingHorizontal:compact()?6:13,borderBottomWidth:1,borderColor:theme().line}}>
          {!checking() && !side() && !waitingForAccount() && navReady() && !full()?<Action icon="menu" name={tr('打开导航','Open navigation')} iconOnly run={toggle}/>:null}
          {full() && !checking()?<Action icon="back" name={tr('返回 Next','Back to Next')} run={()=>layout(false)}/>:null}
          {computerOnly()?<View class="flex-row items-center flex-1 gap-1" style={{minWidth:0,paddingHorizontal:4}}>
            {model().host?<Icon icon="devices" size={15} color={theme().hint}/>:null}
            <Caption strong size={14} color={theme().ink}>{model().host || 'Looklook Next'}</Caption>
          </View>:<View class="flex-1" style={{minWidth:0,paddingHorizontal:4}}>
            <Caption strong size={14} color={theme().ink}>{online() && !checking()?title():'Looklook Next'}</Caption>
            {!checking()&&compact()&&model().host?<Caption size={11} color={theme().hint}>{model().host}</Caption>:null}
          </View>}
          {!checking() && !compact() && model().host?<Caption size={12} color={theme().hint}>{model().host}</Caption>:null}
          {checking() || (compact() && full())? null : focus.load()==='loading'?<Action name={tr('取消加载','Cancel loading')} icon="close" run={focus.cancel}/> :
            focus.code() ? <Action name={tr('代码','Code')} icon="code" iconOnly={compact()} run={focus.open}/> :
            focus.chat() && !reading() ? <Action name={tr('专注阅读','Focus')} icon="read" iconOnly={compact()} run={focus.open}/>:null}
          {!checking() && !compact() && model().enabled?<Action icon={full()?'menu':'full'} name={full()?tr('简洁导航','Simple navigation'):tr('完整导航','Full navigation')} small run={()=>layout(!full())}/>:null}
          {!web || warn()?<Action icon={warn()?'offline':'online'} warning={warn()||saveError()}
            name={connectionName()} iconOnly run={warn()||opening()?showDetails:openConfig}/>:null}
          {!checking() && compact() && !full() && model().canCreate?<Action iconOnly icon="plus" name={titleOf('new',model().en)} run={()=>intent('create')}/>:null}
          {!side() || !navReady() || failure() || !online()?<Action icon="classic" iconOnly={compact()&&navReady()&&windowSize().width<370} name={tr('经典版','Classic')} disabled={!web&&!origin()} run={switchClassic}/>:null}
        </View>
        {focus.load()==='failed'?<View class="flex-row items-center gap-1 px-3" style={{backgroundColor:theme().warnBg,minHeight:46}}>
          <Text class="flex-1" style={{fontSize:13,color:theme().warn}}>{focus.code()?tr('代码编辑器加载失败','Could not load the editor'):tr('专注阅读加载失败','Could not load the reader')}</Text>
          <Action name={tr('重试','Retry')} run={focus.open}/>
          <Action name={tr('关闭提示','Dismiss')} icon="close" iconOnly run={focus.cancel}/>
        </View>:null}
        {pendingText() && (pending()||model().pending)!=='sending'?<View class="px-3 py-2" style={{backgroundColor:theme().warnBg}}>
          <Text style={{fontSize:13,color:theme().warn}}>{pendingText()}</Text>
        </View>:null}
        <View class="flex-1">
        {web ? <Frame ref={r=>frame=r} class="flex-1" onPacket={e=>receive(e.data)}/> :
          mounted()?workspace(launch,origin(),entryDevice()):null}
        {!web && !signingIn() && ((!receivedPage() && (opening() || !!failure())) || failure()==='ERR_NSH_WEBVIEW_TERMINATED')?
          <View testID="next-opening" class="absolute inset-0 items-center justify-center p-5" style={{backgroundColor:theme().base}}>
            <View class="w-full gap-3" style={{maxWidth:360}}>
              <View class="flex-row items-center gap-2">
                <Logo/>
                <Caption strong size={18}>{statusLabel(status()==='opening' && attempts()?'recovering':status(),model().en)}</Caption>
              </View>
              <Text style={{fontSize:15,lineHeight:21,minHeight:42,color:theme().hint}}>
                {failure()?errorText():origin().split('://')[1]}
              </Text>
              <View class="flex-row items-center gap-2">
                <Action icon="settings" name={tr('连接设置','Connection')} run={openConfig}/>
                {failure() || slow()?<Action grow primary icon="refresh" name={tr('重试','Retry')} run={retry}/>:null}
              </View>
            </View>
          </View>:null}
        {reading() && !checking()?<Reader focus={focus} en={model().en}/>:null}
        </View>
        {!web?<DownloadNotice downloads={downloads} en={model().en}/>:null}
      </View>
      {focus.editor()?<FileEditor focus={focus} en={model().en} paused={checking()} classic={switchClassic}/>:null}
      {compact() && drawer() && navReady()?<View class="absolute inset-0 flex-row">
        <View style={{width:Math.min(336,windowSize().width-16)}}>{nav()}</View>
        <View class="flex-1" style={{backgroundColor:'#00000044'}} onPress={()=>drawer.set(false)}/>
      </View>:null}
      {entered() && configure() ?<Scroll class="absolute inset-0" keyboardShouldPersistTaps="handled"
        contentClass="grow items-center justify-center p-5" style={{backgroundColor:theme().side}}>
        <View class="w-full gap-4 p-5" style={{maxWidth:450,borderRadius:20,backgroundColor:theme().base,borderColor:theme().line,borderWidth:1}}>
          <View class="flex-row items-center gap-2"><Logo/><Caption strong size={18}>Looklook Next</Caption></View>
          <Text style={{color:theme().ink,fontSize:18,fontWeight:600}}>{tr('连接你的看看','Connect to Looklook')}</Text>
          {mobile && !confirmChange()?<Action primary icon="account" name={tr('通过网页登录','Sign in on the web')} run={startLogin}/>:null}
          {mobile && !manual()?<Action icon="online" name={tr('使用管理台地址','Use console address')} run={()=>manual.set(true)}/>:null}
          {manual()?<View class="gap-3">
          <Text style={{color:theme().hint,fontSize:14,lineHeight:22}}>{mobile?tr('或使用管理台地址','Or use a console address'):tr('输入已启用 Next 的管理台地址。','Enter a Next-enabled console.')}</Text>
          <Input accessibilityLabel={tr('管理台地址','Console address')} placeholder="https://" autoCorrect={false} autoCapitalize="none"
            value={draft()} onChange={v=>{confirmChange.set('');invalid.set(false);draft.set(v.value)}} onSubmit={v=>connect(v.text,false,true)}
            style={{paddingHorizontal:12,height:46,borderRadius:10,borderColor:theme().line,borderWidth:1,color:theme().ink,fontSize:15}}/>
          {invalid()?<Text style={{fontSize:13,color:theme().danger}}>{tr('请填写 HTTPS 管理台地址，参数只支持电脑编号 ?d=。','Enter the HTTPS console URL. Only the device parameter ?d= is supported.')}</Text>:null}
          {confirmChange()?<Text style={{color:theme().warn,fontSize:13}}>{tr('更换地址会关闭当前页面，请先完成上传和发送。','Changing the address closes this page. Finish uploads and sending first.')}</Text>:null}
          {confirmChange()?<Action primary name={tr('确认更换地址','Confirm change')} run={()=>connect(confirmChange(),true,true)}/>:
            <Action primary={!mobile} name={tr('连接','Connect')} run={()=>connect(draft(),false,true)}/>}
          {saveError()?<Text style={{color:theme().warn,fontSize:13}}>{tr('无法保存本次选择，请检查设备空间后重试。','Could not save this choice. Check device storage and try again.')}</Text>:null}
          {mobile && saved() && !confirmChange()?<Action name={tr('下次启动时重新选电脑','Choose a computer next time')} run={()=>remember('')}/>:null}
          {origin() && online() && !confirmChange()?<Action icon="refresh" name={tr('重新连接','Reconnect')} run={()=>{configure.set(false);retry()}}/>:null}
          </View>:null}
          {usbTrial && platform.os==='android' && !confirmChange()?<Action icon="devices" name={tr('通过 USB 配对','Pair over USB')} run={()=>connect(usbAddress)}/>:null}
          {origin()?<Action name={tr('返回工作区','Return to workspace')} run={()=>configure.set(false)}/>:null}
          {origin()?<Action icon="classic" name={tr('打开经典版','Open Classic')} run={switchClassic}/>:null}
        </View>
      </Scroll>:null}
    </View>
    {signIn()?<View class="absolute inset-0" style={{top:safeArea().top,bottom:mobileBottom(),left:safeArea().left,right:safeArea().right}}>
      <SignInView en={model().en} close={()=>endLogin()} select={endLogin}/>
    </View>:null}
    {details()?<View class="absolute inset-0 justify-end items-center" style={{backgroundColor:'#101b2440'}}>
      <View class="absolute inset-0" onPress={hideDetails}/>
      <View class="w-full gap-2 p-4" role="dialog" style={{maxWidth:500,backgroundColor:theme().base,
        paddingBottom:mobileBottom()+12,borderTopLeftRadius:18,borderTopRightRadius:18}}>
        <View class="flex-row items-center gap-2">
          <Caption grow strong size={17}>{statusLabel(status(),model().en)}</Caption>
          <Action name={tr('关闭','Close')} icon="close" iconOnly run={hideDetails}/>
        </View>
        {failure() || slow()?<Text style={{fontSize:14,color:theme().hint}}>{errorText()}</Text>:null}
        {model().host?<Caption color={theme().hint}>{model().host}</Caption>:null}
        {confirmReload()?<Text style={{fontSize:14,color:theme().warn}}>{tr('重新加载会关闭当前页面，请先保存未提交的内容。','Reloading closes this page. Save any unfinished work first.')}</Text>:null}
        {web && !online()?null:<Action icon="refresh" primary name={confirmReload()?tr('确认重新加载','Confirm reload'):
          online()||!receivedPage()?tr('重新连接','Reconnect'):tr('重新加载页面','Reload page')} run={retry}/>}
        {!web?<Action name={tr('连接设置','Connection')} icon="settings" run={openConfig}/>:null}
        <Action name={tr('打开经典版','Open Classic')} icon="classic" run={()=>{hideDetails();void switchClassic()}}/>
      </View>
    </View>:null}
    {link()?<LinkPrompt link={link()!} en={model().en} close={()=>link.set(null)}/>:null}
    {previous()?<View class="absolute inset-0 pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)] pr-[env(safe-area-inset-right)]" style={{backgroundColor:theme().base}}>
      <View class="flex-row items-center px-2 gap-1" style={{height:48,borderBottomWidth:1,borderColor:theme().line}}>
        <Action name={tr('返回 Next','Back to Next')} icon="back" run={returnNext}/>
        <Caption grow strong color={theme().ink}>{previous()?.kind==='classic'?tr('经典版','Classic'):
          previous()?.kind==='terminal'?tr('终端','Terminal'):tr('文件','File')}</Caption>
        {!usbPage()?<Action name={copying()?tr('已复制','Copied'):tr('复制地址','Copy address')} icon={copying()?'check':'copy'} iconOnly={compact()} run={copyPrevious}/>:null}
        {!usbPage()?<Action name={tr('浏览器打开','Open in browser')} icon="classic" iconOnly={compact()} run={externalClassic}/>:null}
      </View>
      {pendingText()?<View class="px-3 py-2" style={{backgroundColor:theme().warnBg}}>
        <Text style={{fontSize:12,color:theme().warn}}>{pendingText()}</Text>
      </View>:null}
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
      {previousTerminated()?null:pane(panelSequence,previous()!.url,previous()!.base)}
      <DownloadNotice downloads={classicDownloads} en={model().en}/>
    </View>:null}
  </View>
}

mount(()=>isAvailable?<DesktopWindow render={()=><Application/>}/>:<Application/>);
