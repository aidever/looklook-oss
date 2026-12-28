// Run against the packaged app in a fresh browser context and a loopback-only
// fake gateway. No installed Looklook service, credentials or providers needed.
const assert = require('node:assert/strict');
const htmlPreview = require('./html.cjs');
const compatibility = require('./compatibility.cjs');
const workspace = require('./workspace.cjs');
const viewport = require('./viewport.cjs');
const { createServer } = require('node:http');
const { once } = require('node:events');
const path = require('node:path');
let pw;
try { pw = require('playwright-core'); } catch { pw = require('playwright'); }
const webkit = process.env.NEXT_ENGINE === 'webkit';
const agent = 'codex', id = 'x4sytest', second = 'testzzzz';
const workdir = '/sandbox/demo';
const home = '/static/next/';
const route = home + '?at=' + encodeURIComponent('/s/' + id);
const input = '.chat-input-box > textarea:visible';
const debug = (...a)=>{ if (process.env.NEXT_DEBUG) console.log(...a) };
const shots = process.env.NEXT_SHOTS;
// WebKit can omit File bodies from intercepted requests and Chromium can skip
// page routes for downloads. Read and return the bytes at the test origin.
const blobRoutes=new Map();
const button = (page,name)=>page.getByRole('button',{name,exact:true}).first();
const shot = async(page,name)=>{ if (shots) await page.screenshot({path:path.join(shots,name+'.png'),animations:'disabled'}); };
const listen = async server=>{server.listen(0,'127.0.0.1');await once(server,'listening');return 'http://127.0.0.1:'+server.address().port};
const poll = (page,fn)=>page.waitForFunction(fn,undefined,{timeout:10000});
const config = {
  status:{agent,phase:'idle',session_id:'test-1',cwd:workdir,model:'gpt-6',effort:'high',mode:'workspaceWrite',caps:{sdk:true},context:1700},
  items:[
    {k:'user',key:'first',text:'整理一下本周的进展。'},
    {k:'assistant',key:'work',blocks:[{t:'tool_use',id:'a',name:'Bash',input:{command:'do-not-forward-to-reader'}}]},
    {k:'assistant',key:'answer',blocks:[{t:'text',text:'## 工作进展\n\n已经合并了 **四条** 修改。\n\n- 更新界面\n- 添加验证'}]},
  ],start:0,total:3,
};
const instance = {id,created_at:'2026-12-12T10:00:00Z',launch:agent,running:true,chat_ui:true,name:'本周总结',title:'本周总结',workdir};
const instances = [instance,{...instance,id:second,name:'单独的对话',title:'单独的对话',workdir:'/sandbox/notes'}];
async function fixture(browser,root,{width=1360,locale='zh-CN',dark=false,fail='',start=route,actor={},response,persistent=false,native=false,context,rows=instances,assetHost,rtcDefault,modulesReady}={}) {
  const page = context ? await context.newPage() : await browser.newPage({viewport:{width,height:860},isMobile:width<660,hasTouch:width<660,locale,colorScheme:dark?'dark':'light'});
  page.setDefaultTimeout(22000);
  const errors=[],requests=[];
  page.on('pageerror',e=>{errors.push(e.message);debug(e.stack?.slice(0,600))});
  page.on('console',m=>{if(m.type()==='error')debug(m.text().slice(0,300))});
  await page.addInitScript(({instances,snapshot,native,rtcDefault})=>{
    if(rtcDefault)window.__llrtc={proto:1,state:()=>({def:rtcDefault})};
    if(native && location.pathname.startsWith('/static/next/w/')){
      // Browser contract test for messages normally delivered by NSH. The
      // engine, workspace, network routing and download manager are real.
      window.received=[];
      Object.defineProperty(navigator,'share',{value:undefined});
      let ticket;
      window.emitHost=(kind,payload)=>window.dispatchEvent(new MessageEvent('message',{
        data:JSON.stringify({...ticket,kind,payload,challenge:'fixture'}),
      }));
      window.nsh={postMessage:raw=>{
        const {kind,protocol,id,payload}=JSON.parse(raw);
        window.received.push([kind,payload]);
        if(kind==='hello'){
          ticket={protocol,id};
          queueMicrotask(()=>window.emitHost('connect','fixture'));
        }
        if(kind==='connected')queueMicrotask(()=>window.emitHost('features',native==='linux'?{os:'linux',desktop:true}:{os:'android',exportFile:true}));
        if(kind==='export' && payload.op!=='cancel'){
          const {op,id,offset}=payload;
          const status=op==='finish'?window.shareResult||'shared':'ok';
          queueMicrotask(()=>window.emitHost('exportReply',{op,id,offset,status}));
        }
      }};
    }
    if (!location.pathname.startsWith('/static/next/w/')) {
      window.received=[];
      window.addEventListener('message',e=>{
        if(typeof e.data!=='string')return;
        try { const v=JSON.parse(e.data); if(v.protocol==='looklook.next/1')window.received.push([v.kind,v.payload]); } catch {}
      });
      return;
    }
    window.WebSocket=undefined;
    window.changeList=()=>window.dispatchEvent(new Event('focus'));
    window.EventSource=class extends EventTarget {
      constructor(url) {
        super();
        this.readyState=1;
        if(url.includes('/instances/events')) {
          window.changeList=list=>this.dispatchEvent(new MessageEvent('snapshot',{data:JSON.stringify({data:{items:list}})}));
          queueMicrotask(()=>window.changeList(instances));
        }
        if(url.includes('/chat/super/events')) {
          window.refreshWorkers=tasks=>this.onmessage?.(new MessageEvent('message',{data:JSON.stringify({tasks})}));
        }
        if(url.includes('/chat/events')) {
          window.chatOpens=(window.chatOpens||0)+1;
          window.disconnectChat=()=>{
            window.holdChat=true;
            this.readyState=0;
            this.onerror?.();
          };
          window.chatState=snapshot;
          window.refreshChat=(status={},extra={})=>{
            if(this.readyState===2)return;
            this.readyState=1;
            Object.assign(snapshot.status,status);
            Object.assign(snapshot,extra);
            this.dispatchEvent(new MessageEvent('snapshot',{data:JSON.stringify(snapshot)}));
          };
          if(!window.holdChat)queueMicrotask(()=>window.refreshChat());
        }
      }
      close() { this.readyState=2; }
    };
  },{instances:rows,snapshot:config,native,rtcDefault});
  await page.route('**/*',r=>{
    const request=r.request(),url=new URL(request.url()),p=url.pathname;
    if (url.origin!==root) return r.abort();
    if(modulesReady && p.startsWith(home+'chunks/') && p.endsWith('.js'))return modulesReady.then(()=>r.continue());
    if((fail==='wasm' && p.endsWith('.wasm')) || (fail==='js'&&p.includes('/chunks/')&&p.endsWith('.js')))return r.abort();
    if ((p.startsWith('/p/') || p.startsWith('/i/')) && response) return response(p,r) ?? r.continue();
    if(assetHost && !p.startsWith('/api/')){
      if(!p.startsWith(home))return r.fulfill({status:204});
      // Read test assets directly from our own loopback fixture. Never
      // forward the browser's cross-origin request or its headers.
      return page.request.get(assetHost+p+url.search).then(response=>r.fulfill({response}));
    }
    if (!p.startsWith('/api/'))return r.continue();
    if (request.method()!=='GET') requests.push({path:p,method:request.method(),body:request.postData()});
    if(response) {
      const val=response(p,r);
      if(val!==undefined)return val;
    }
    if (p.includes('/assistant/of/'))return r.fulfill({status:204});
    const json = p==='/api/status'?{access:'local',hostname:'试用电脑',quick_workdir:workdir,account:{allowed:true,logged_in:false,server:'https://example.invalid'},capabilities:{os:'linux',persistent},settings:{theme:'system'},plugins:[],instances:rows} :
      p==='/api/me'?{solo:true,...actor} :
      p==='/api/draft/launch'?{last:{launch:'codex',term:false}} :
      p==='/api/tools'?{tools:{codex:true}} :
      p==='/api/tips'?{seen:['sess.chat_term2']} :
      p==='/api/instances'?{items:rows} :
      p.startsWith('/api/instances/') && rows.some(x=>p.endsWith('/'+x.id))?rows.find(x=>p.endsWith('/'+x.id)) :
      p.endsWith('/chat')?config :
      p.endsWith('/chat/models')?{options:[{value:config.status.model,label:'GPT-6',default_effort:'high'}]} :
      p.endsWith('/chat/usage')?{context:1700,window:100000} :
      p.endsWith('/chat/input')?{delivered:true} :
      {items:[]};
    return r.fulfill({json});
  });
  await page.goto(root+start,{waitUntil:'domcontentloaded',timeout:45000});
  const frame=()=>page.frames().find(f=>f.url().includes('/static/next/w/'));
  const ready=async()=>{
    await page.waitForSelector(native?'html.next-connected':'html.next-ready',{state:'attached'});
    return frame();
  };
  const check=async fn=>{
    try {
      await fn();
      if(!fail)assert.deepEqual(errors,[]);
    } catch(e) {
      console.error('At',page.url(),(await page.locator('body').innerText()).slice(0,300));
      console.error('Workspace',frame()&& (await frame().locator('body').innerText()).slice(0,380));
      console.error('Events',await page.evaluate(()=>received.slice(-12).map(([kind,value])=>[kind,typeof value==='object'?Object.keys(value||{}).slice(0,3):value])));
      await shot(page,'check-error');
      throw e;
    } finally {await page.close()}
  };
  return {page,check,requests,ready};
}

// A location report only means the router has mounted. The account, device
// and menu can still be in flight. No control should quietly eat a click.
async function delayedNavigation(browser,root,width) {
  let unblock;
  const gate=new Promise(resolve=>{unblock=resolve});
  const {page,check,ready,requests}=await fixture(browser,root,{width,start:home,response:(p,r)=>{
    if(p==='/api/prompts')return r.fulfill({json:{items:[],seeded:true}});
    if(p==='/api/status')return gate.then(()=>r.fulfill({json:{
      access:'local',hostname:'试用电脑',quick_workdir:workdir,
      account:{allowed:true,logged_in:false,server:'https://example.invalid'},
      capabilities:{os:'linux'},settings:{theme:'system'},plugins:[],instances,
    }}));
  }});
  await check(async()=>{
    try {
      const f=await ready();
      const mobile=width<720;
      await button(page,'经典版').waitFor();
      assert.equal(await button(page,mobile?'打开导航':'任务').isVisible(),false,
        'navigation exposed before it can receive clicks');
      unblock();
      if(mobile)await button(page,'打开导航').click();
      await button(page,'任务').click();
      await poll(page,()=>new URL(location.href).searchParams.get('at')==='/tasks');
      await f.waitForFunction(()=>location.pathname.endsWith('/tasks'));
      // The regular home page marks onboarding tips and announces foreground
      // presence. Navigation must not create, start or send any work.
      const notices=['/api/tips','/api/notify/foreground'];
      assert.deepEqual(requests.filter(r=>r.method!=='POST'||!notices.includes(r.path)),[]);
      console.log('✓ '+width+' Classic available during slow startup, first Tasks click reaches the workspace');
    }finally{unblock()}
  });
}

async function conversation(browser,root,width) {
  const {page,ready,requests,check}=await fixture(browser,root,{width,dark:width<600});
  await check(async()=>{
    const f=await ready();
    await f.waitForSelector(input+':enabled');
    await button(page,'专注阅读').waitFor();
    if(width<600){
      const bar=f.locator('.term-page > .term-bar:visible').first();
      await bar.getByText('本周总结',{exact:true}).waitFor();
      await page.locator('body').getByText('试用电脑',{exact:true}).first().waitFor();
      assert.equal(await page.getByText('本周总结',{exact:true}).count(),0);
      assert.equal(Math.round((await bar.boundingBox()).height),44);
    }
    const text='请把下一步整理成清单。';
    await f.locator(input).fill(text);
    await button(page,'专注阅读').click();
    await button(page,'完整对话').waitFor();
    await page.getByText('整理一下本周的进展。',{exact:true}).first().waitFor();
    await poll(page,()=>window.received.some(([k,v])=>k==='reading'&&v?.rows?.length===2&&v.rows[1].tools===1));
    await button(page,'查看过程').waitFor();
    assert.ok(!await page.evaluate(()=>JSON.stringify(window.received).includes('do-not-forward-to-reader')));
    await shot(page,'chat-'+width);
    await f.evaluate(()=>refreshChat({phase:'running'},{items:[...chatState.items,{k:'assistant',key:'more',blocks:[{t:'text',text:'正在核对结果'}]}]}));
    await page.getByText('正在核对结果').first().waitFor();
    await button(page,'搜索对话').click();
    const search=page.getByPlaceholder('搜索已加载的消息');
    await search.fill('核对');
    await page.getByText('整理一下本周的进展。',{exact:true}).first().waitFor({state:'hidden'});
    await button(page,'搜索对话').click();
    await f.evaluate(()=>refreshChat({phase:'approval',pending:{id:'choice',kind:'plan',input:{plan:'人工核对的计划'}}}));
    await button(page,'完整对话').waitFor({state:'hidden'});
    await f.getByText('人工核对的计划').first().waitFor();
    await button(page,'专注阅读').waitFor({state:'hidden'});
    await shot(page,'approval-'+width);
    assert.equal(requests.filter(r=>r.path.includes('/chat/plan')||r.path.endsWith('/input')).length,0);
    await f.evaluate(()=>refreshChat({phase:'idle',pending:null}));
    await button(page,'专注阅读').waitFor();
    assert.equal(await f.locator(input).inputValue(),text);
    if(width<800)await button(page,'打开导航').tap();
    await button(page,'单独的对话').click();
    await page.waitForURL(new RegExp(second));
    await f.locator(input+':enabled').waitFor();
    assert.equal(await f.locator(input).inputValue(),'');
    if(width<800)await button(page,'打开导航').tap();
    await button(page,'本周总结').click();
    await page.waitForURL(new RegExp(id));
    await f.locator(input+':enabled').waitFor();
    assert.equal(await f.locator(input).inputValue(),text);
    await f.locator('.chat-send:not(.chat-stop):visible').first().click();
    await f.waitForFunction(()=>Array.from(document.querySelectorAll('.chat-input-box>textarea')).find(e=>e.getClientRects().length)?.value==='');
    const writes=requests.filter(r=>r.path.endsWith('/input'));
    assert.equal(writes.length,1);
    assert.equal(JSON.parse(writes[0].body).text,text);
    console.log('✓',width,'reader, streaming, approval, draft isolation, single submission');
  });
}
async function fallback(browser,root,classic,fail) {
  const {page,check}=await fixture(browser,root,{fail});
  await check(async()=>{
    const link=page.locator('#classic-link');
    await link.waitFor();
    if(fail==='js')await page.waitForSelector('iframe');
    await page.waitForTimeout(600);
    const [old]=await Promise.all([page.context().waitForEvent('page'),link.click()]);
    await old.waitForURL(classic+'/**');
    assert.equal(await old.locator('body').innerText(),'Classic');
    assert.equal(await old.evaluate(()=>!!window.opener),false);
    await old.close();
    console.log('✓',fail,'failure leaves Classic accessible');
  });
}

async function stalledBoot(browser,root,classic) {
  // A deferred script still delays DOMContentLoaded. The escape link
  // must be usable before either of them, with no JavaScript required.
  const page=await browser.newPage({locale:'zh-CN',viewport:{width:390,height:844},hasTouch:true,isMobile:true});
  page.setDefaultTimeout(20000);
  let release;
  const held=new Promise(resolve=>{release=resolve});
  const pattern=/\/nsh-prefetch\.[a-f0-9]+\.js$/;
  try{
    await page.route(pattern,async r=>{await held;await r.abort().catch(()=>{})});
    await Promise.all([page.waitForRequest(pattern),page.goto(root+home,{waitUntil:'commit'})]);
    const link=page.locator('#classic-link');
    await link.waitFor();
    assert.equal(await link.evaluate(el=>el.href),classic+'/');
    // document.fonts.ready can wait for the deliberately stalled
    // DOMContentLoaded in both engines. Capture the actual compositor
    // frame in Chromium without releasing the held script.
    const box=await link.boundingBox();
    assert.ok(box && box.height>=44 && box.y>=0 && box.y+box.height<=844);
    if (shots && !webkit) {
      const cdp = await page.context().newCDPSession(page);
      try {
        const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
        const fs = require('node:fs/promises');
        await fs.mkdir(shots, { recursive: true });
        await fs.writeFile(path.join(shots, 'boot-stalled.png'), Buffer.from(data, 'base64'));
      } finally {
        await cdp.detach();
      }
    }
    const [old]=await Promise.all([page.context().waitForEvent('page'),link.tap()]);
    await old.waitForURL(classic+'/');
    assert.equal(await old.locator('body').innerText(),'Classic');
    assert.equal(await old.evaluate(()=>window.opener),null);
    await old.close();
    console.log('✓ Classic opens from HTML while the first NSH script is still pending');
  }finally{release();await page.close()}
}

async function readingTip(browser,root) {
  const {page,ready,requests,check}=await fixture(browser,root,{width:390,response:(path,r)=>{
    if(path==='/api/tips')return r.fulfill({json:{seen:[]}});
  }});
  await check(async()=>{
    const f=await ready();
    const tip=f.locator('.term-tabbar > .tip-pop');
    // The onboarding checklist can independently mark step.phone.
    const acknowledged=()=>requests.filter(x=>x.path==='/api/tips' &&
      x.method==='POST' && JSON.parse(x.body).ids?.includes('sess.chat_term2'));
    await tip.waitFor();
    await button(page,'专注阅读').tap();
    await button(page,'完整对话').waitFor();
    assert.equal(await tip.isVisible(),false,'the floating terminal tip would cover the composer');
    await f.locator(input).tap();
    await f.locator(input).fill('留在阅读页的草稿');
    await button(page,'完整对话').tap();
    await tip.waitFor();
    assert.equal(acknowledged().length,0);
    const committed=page.waitForResponse(r=>r.url().endsWith('/api/tips') &&
      r.request().method()==='POST' && r.request().postDataJSON().ids?.includes('sess.chat_term2'));
    await button(tip,'知道了').tap();
    await committed;
    assert.equal(acknowledged().length,1);
    await tip.waitFor({state:'hidden'});
    assert.equal(await f.locator(input).inputValue(),'留在阅读页的草稿');
    console.log('✓ mobile reader keeps the composer clear and does not acknowledge the terminal tip');
  });
}

// Put a harmless button directly beneath a shell control. The dismissal
// must not send compatibility mouse events across the frame. A real tap at
// the same point immediately afterwards must still activate the button.
async function touchHandoff(browser,root) {
  const {page,ready,check,requests}=await fixture(browser,root,{width:390});
  await check(async()=>{
    const f=await ready();
    const text='保留此处的输入';
    await f.locator(input).fill(text);
    const before=await page.locator('iframe[title*="工作区"]').boundingBox();
    assert.ok(before);
    const testTap=async(x,y,closed)=>{
      await f.evaluate(({x,y})=>{
        const el=document.createElement('button');
        el.id='tap-check';
        el.textContent='仅计数';
        el.style.cssText='position:fixed;z-index:2147483646;width:54px;height:46px;left:'+
          Math.max(0,x-27)+'px;top:'+Math.max(0,y-23)+'px';
        window.hit=[];
        for(const event of ['pointerdown','mousedown','click'])el.addEventListener(event,()=>window.hit.push(event));
        document.body.append(el);
        if(document.elementFromPoint(x,y)!==el)throw Error('Unexpected probe position');
      },{x:x-before.x,y:y-before.y});
      await page.touchscreen.tap(x,y);
      await closed.waitFor({state:'hidden'});
      assert.deepEqual(await f.evaluate(()=>window.hit),[]);
      await page.touchscreen.tap(x,y);
      await f.waitForFunction(()=>window.hit.includes('click'));
      const events=await f.evaluate(()=>{document.getElementById('tap-check').remove();return window.hit});
      assert.equal(events[0],'pointerdown');
      assert.equal(events.filter(e=>e==='click').length,1);
    };
    await button(page,'专注阅读').tap();
    const back=button(page,'完整对话');
    await back.waitFor();
    const rect=await back.boundingBox();
    await testTap(Math.round(rect.x+16),Math.round(rect.y+rect.height/2),back);
    await button(page,'打开导航').tap();
    const row=button(page,'单独的对话');
    await row.waitFor();
    await testTap(366,410,row);
    assert.equal(await f.locator(input).inputValue(),text);
    assert.equal(new URL(page.url()).searchParams.get('at'),'/s/'+id);
    assert.equal(requests.filter(x=>/\/(input|plan|permission|write)$/.test(x.path)).length,0);
    console.log('✓ reader and drawer dismiss without clicking the workspace, immediate second tap arrives exactly once');
  });
}

// Request A can finish on another computer with its button still focused.
// A replacement request must get a fresh control, even with identical text.
async function explicitApproval(browser,root) {
  const {page,ready,requests,check}=await fixture(browser,root,{response:(path,route)=>{
    if(path.endsWith('/chat/plan') && route.request().postDataJSON()?.choice===3) {
      return route.fulfill({status:409,json:{error:{code:'INSTANCE_CHANGED'}}});
    }
  }});
  await check(async()=>{
    const f=await ready();
    const writes=()=>requests.filter(r=>/\/chat\/(input|permission|plan|dialog)$/.test(r.path))
      .map(r=>[r.path.split('/').pop(),JSON.parse(r.body)]);
    const set=async pending=>f.evaluate(value=>refreshChat({phase:'approval',pending:value}),pending);
    const area=f.locator(input).first();
    const draft='未发的草稿';
    await area.fill(draft);
    for(const kind of ['plan','permission']){
      const plan=kind==='plan';
      const prompt=plan?{kind,input:{plan:'本地示例计划'}}:
        {kind,tool:'Bash',input:{command:'echo example',availableDecisions:['accept','decline']}};
      const id=2**51+(plan?31:33);
      const before=writes();
      await set({...prompt,id});
      const allow=f.locator('.chat-ask .chat-acts button.btn-primary').first();
      await allow.waitFor();
      await page.keyboard.press('Control+Enter');
      await allow.focus();
      const old=await allow.elementHandle();
      await set({...prompt,id:id+1});
      await f.waitForFunction(el=>!el.isConnected,old);
      assert.ok(await f.evaluate(()=>document.activeElement===document.body));
      await page.keyboard.press('Enter');
      await page.keyboard.press('Control+Enter');
      await page.keyboard.press('Meta+Enter');
      await page.waitForTimeout(150);
      assert.deepEqual(writes(),before);
      assert.equal(await area.inputValue(),draft);
      assert.equal(await f.locator('.chat-ask kbd.chat-kbd').count(),0);
      await allow.focus();
      const response=page.waitForResponse(r=>r.url().endsWith('/chat/'+kind));
      await page.keyboard.press(plan?'Enter':'Space');
      await response;
      const expected=plan?{choice:1,pending_id:id+1}:{id:id+1,decision:'allow'};
      assert.deepEqual(writes(),[...before,[kind,expected]]);
      await f.evaluate(()=>refreshChat({phase:'idle',pending:null}));
      await allow.waitFor({state:'detached'});
      await area.focus();
    }
    // A different window may have replaced the plan before translation
    // began. Its conflict is not a receipt for the text in this window.
    const current=2**52+1;
    // Deliver the first input as soon as the new field is mounted. Waiting
    // for a Playwright fill here can miss a late reset in the next frame.
    await f.evaluate(id=>{
      const watch=new MutationObserver(()=>{
        const el=document.querySelector('.chat-ask form.chat-acts textarea');
        if(!el)return;
        watch.disconnect();
        el.focus();
        const setter=Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set;
        setter.call(el,'先补充');
        el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertText',data:el.value}));
      });
      watch.observe(document.body,{childList:true,subtree:true});
      refreshChat({phase:'approval',pending:{id,kind:'plan',input:{plan:'需要补充说明的计划'}}});
    },current);
    const feedback=f.locator('.chat-ask form.chat-acts textarea');
    await feedback.waitFor();
    await f.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    assert.equal(await feedback.inputValue(),'先补充');
    const message='先补充测试记录';
    await feedback.fill(message);
    const previous=writes();
    await f.locator('.chat-ask form.chat-acts button[type=submit]').click();
    await f.getByText('会话状态已改变，请刷新后重试',{exact:true}).first().waitFor();
    assert.equal(await feedback.inputValue(),message);
    assert.equal(await f.locator('.chat-ask .chat-ask-sent').count(),0);
    assert.equal(await area.inputValue(),draft);
    await page.waitForTimeout(250);
    assert.deepEqual(writes(),[...previous,['plan',{choice:3,feedback:message,pending_id:current}]]);
    await f.evaluate(()=>refreshChat({phase:'idle',pending:null}));
    await feedback.waitFor({state:'detached'});
    const before=writes();
    await f.evaluate(()=>refreshChat({phase:'tui',dialog:{
      title:'核对操作',body:['仅本地测试'],selected:0,options:[{label:'第一项'},{label:'第二项'}],
    }}));
    const dialog=f.locator('.chat-dialog');
    await dialog.waitFor();
    await f.waitForFunction(()=>document.activeElement.matches('.chat-dialog'));
    await page.keyboard.press('Enter');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    await page.waitForTimeout(150);
    assert.deepEqual(writes(),before);
    await button(dialog,'确定').focus();
    const response=page.waitForResponse(r=>r.url().endsWith('/chat/dialog'));
    await page.keyboard.press('Enter');
    await response;
    assert.deepEqual(writes(),[...before,['dialog',{index:1,title:'核对操作',label:'第二项'}]]);
    assert.equal(await area.inputValue(),draft);
    console.log('✓ page Enter never approves a replacement, explicit buttons submit just the chosen plan, command and dialog option');
  });
}

async function delayedReader(browser,root,mode) {
  const {page,ready,check,requests}=await fixture(browser,root);
  let release;
  const held=new Promise(resolve=>{release=resolve});
  const fails=mode==='failure'||mode==='wasm';
  const path=mode==='wasm'?/\/nsh-text-view\.[a-f0-9]+\.wasm$/:/\/FocusReader\.[a-f0-9]+\.js$/;
  let reads=0;
  await page.route(path,async r=>{
    if(++reads===1){
      if(fails)return r.abort();
      await held;
    }
    await r.continue();
  });
  await check(async()=>{
    try {
      const f=await ready();
      const open=button(page,'专注阅读');
      await open.waitFor();
      const field=f.locator(input);
      await field.fill('未发送的输入');
      assert.equal(reads,0);
      await Promise.all([page.waitForRequest(path),open.click()]);
      if(fails){
        await page.getByText('专注阅读加载失败',{exact:true}).waitFor();
        await shot(page,'reader-retry');
        assert.equal(await field.inputValue(),'未发送的输入');
        await button(page,'重试').click();
        await button(page,'完整对话').waitFor();
        assert.ok(reads>=2,'Retry should issue a fresh load');
        await button(page,'完整对话').click();
        assert.equal(await field.inputValue(),'未发送的输入');
      }else{
        const cancel=button(page,'取消加载');
        await cancel.waitFor();
        if(mode==='menu'){
          await f.evaluate(()=>{
            const menu=document.createElement('div');
            menu.id='pending-menu';
            menu.setAttribute('role','menu');
            menu.textContent='请先完成选择';
            document.body.append(menu);
          });
        }else if(mode==='cancel')await cancel.click();
        else if(mode==='classic'){
          const [other]=await Promise.all([page.context().waitForEvent('page'),button(page,'经典版').click()]);
          await other.waitForURL(new RegExp(id));
          await other.close();
          await page.bringToFront();
        }else{
          await button(page,'单独的对话').click();
          await page.waitForURL(new RegExp(second));
        }
        if(mode!=='menu')await cancel.waitFor({state:'hidden'});
        const loaded=page.waitForResponse(path);
        release();
        assert.equal((await loaded).status(),200);
        await open.waitFor();
        await page.waitForTimeout(450);
        assert.equal(await button(page,'完整对话').count(),0);
        assert.equal(await page.evaluate(()=>received.some(([k,v])=>k==='reading' && v)),false);
        assert.equal(await field.inputValue(),mode==='navigate'?'':'未发送的输入');
        if(mode==='menu'){
          assert.ok(await f.locator('#pending-menu').isVisible());
          assert.equal(await f.locator('.chat-main[inert]').count(),0);
          await f.locator('#pending-menu').evaluate(el=>el.remove());
        }
        await open.click();
        await button(page,'完整对话').waitFor();
      }
      assert.equal(requests.filter(x=>x.path.endsWith('/input')).length,0);
      console.log('✓ deferred reader '+mode+', original workspace and draft preserved, only explicit open');
    }finally{release()}
  });
}

async function uncertain(browser,root,classic) {
  const {page,ready,requests,check}=await fixture(browser,root,{response:(p,r)=>{
    if (p.endsWith('/chat/input')) return r.abort();
  }});
  await check(async()=>{
    let f=await ready();
    const original='请帮我提交这份报告。';
    const recent='另一个问题的草稿';
    const submit=()=>f.locator('.chat-send:not(.chat-stop):visible').first().click();
    const sent=()=>requests.filter(r=>r.path.endsWith('/chat/input')).length;
    await button(page,'专注阅读').waitFor();
    await f.locator(input).fill(original);
    await submit();
    await button(f,'核对原文').waitFor();
    assert.equal(sent(),1);
    await submit();
    await f.getByText('请先核对上一条消息的发送结果。').first().waitFor();
    assert.equal(sent(),1);
    await f.locator(input).fill(recent);
    await page.waitForTimeout(420);
    await page.reload();
    f=await ready();
    await button(f,'核对原文').click();
    await f.locator('.next-receipt pre').getByText(original).waitFor();
    assert.equal(await f.locator(input).inputValue(),recent);
    assert.equal(await f.evaluate(()=>localStorage.getItem('ll-chat-inputs')),null);
    assert.equal(await f.evaluate(id=>localStorage.getItem('looklook.chat-draft.'+id),id),null);
    await shot(page,'uncertain');
    const [old]=await Promise.all([page.context().waitForEvent('page'),button(page,'经典版').click()]);
    await old.waitForURL(classic+'/s/'+id);
    assert.equal(await old.evaluate(()=>!!window.opener),false);
    await old.close();
    await page.bringToFront();
    await button(f,'已核对，清除此备份').click();
    await f.locator('.next-receipt').waitFor({state:'hidden'});
    assert.equal(await f.locator(input).inputValue(),recent);
    assert.equal(sent(),1);
    console.log('✓ lost response, manual check, independent draft, no replay');
  });
}
async function addresses(browser,root,classic) {
  const {page,ready,check}=await fixture(browser,root,{start:home+'?at='+encodeURIComponent('/settings?grant=secret#about')});
  await check(async()=>{
    const f=await ready();
    assert.ok(!f.url().includes('secret'));
    assert.ok(!page.url().includes('secret'));
    await page.evaluate(()=>{window.open=()=>null});
    await button(page,'经典版').click();
    const link=page.locator('#classic-link.prompt');
    await link.waitFor();
    const target=await link.getAttribute('href');
    assert.ok(target.startsWith(classic+'/settings'));
    assert.ok(!target.includes('secret'));
    assert.equal(await link.evaluate(el=>el===document.activeElement),false);
    assert.ok((await page.locator('#classic-status').textContent()).trim());
    await page.locator('#classic-close').click();
    await link.waitFor({state:'detached'});
    assert.equal(await page.locator('#classic-status').textContent(),'');
    await button(page,'经典版').click();
    const search=page.getByPlaceholder('搜索会话、项目或工具').first();
    await search.focus();
    await link.waitFor();
    await page.keyboard.type('draft');
    assert.equal(await search.inputValue(),'draft');
    assert.ok(await search.evaluate(el=>el===document.activeElement));
    await link.focus();
    await page.keyboard.press('Escape');
    await link.waitFor({state:'detached'});
    await page.evaluate(()=>{window.open=()=>{throw new DOMException('popup not allowed','NotAllowedError')}});
    await button(page,'经典版').click();
    await link.waitFor();
    await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
    await link.waitFor({state:'detached'});
    console.log('✓ deep-link filtering and direct link when a new window is denied');
  });
}
// In headless mode an unrelated tab can stay visible and keep focus even
// after the browser opens a new window. Deliver the OS focus events too.
const windowFocus=(page,focused)=>page.evaluate(focused=>{
  Object.defineProperty(document,'hasFocus',{value:()=>focused,configurable:true});
  window.dispatchEvent(new Event(focused?'focus':'blur'));
},focused);

async function separateWindow(browser,root){
  const actor={user_id:'one'};
  let delayNext=false,releaseRead,started;
  const reading=new Promise(resolve=>{started=resolve});
  const {page,check,ready,requests}=await fixture(browser,root,{actor,response:(p,r)=>{
    if(p!=='/api/me' || !delayNext)return;
    delayNext=false;
    const json={solo:true,...actor};
    return new Promise(resolve=>{releaseRead=resolve;started()}).then(()=>r.fulfill({json}));
  }});
  await check(async()=>{
    const f=await ready();
    const field=f.locator(input).first();
    await field.fill('原账号保留的输入');
    await page.waitForTimeout(360);
    const leave=()=>windowFocus(page,false);
    const back=()=>windowFocus(page,true);
    await leave();
    await page.waitForTimeout(130);
    assert.equal(await f.evaluate(()=>document.getElementById('root').inert),false);
    await back();
    await page.evaluate(()=>{window.open=()=>null});
    await button(page,'经典版').click();
    const link=page.locator('#classic-link.prompt');
    await link.waitFor();
    await field.click();
    await link.waitFor({state:'detached'});
    assert.equal(await field.inputValue(),'原账号保留的输入');
    await button(page,'经典版').click();
    await link.waitFor();
    // Simulate an ordinary keyboard user navigating to the fallback link.
    // Cancel only the actual navigation, then report a visible window blur.
    await page.keyboard.press('Tab');
    await link.evaluate(a=>a.addEventListener('click',e=>e.preventDefault(),{once:true}));
    await link.focus();
    await page.keyboard.press('Enter');
    await leave();
    await f.waitForFunction(()=>!document.hidden && document.getElementById('root').inert);
    actor.user_id='two';
    await back();
    await f.waitForFunction(()=>!document.getElementById('root').inert);
    await field.waitFor();
    assert.equal(await field.inputValue(),'');
    await field.fill('第二个账号的输入');
    await page.waitForTimeout(360);
    // An existing Classic window can be revisited without a second launch.
    // Leave during an old /me response. It must not release the next hold.
    await leave();
    await f.waitForFunction(()=>document.getElementById('root').inert);
    actor.user_id='one';
    delayNext=true;
    await back();
    await Promise.race([reading,page.waitForTimeout(7000)]);
    assert.ok(releaseRead);
    await leave();
    await page.waitForTimeout(160);
    actor.user_id='two';
    releaseRead();
    await page.waitForTimeout(360);
    assert.equal(await f.evaluate(()=>document.getElementById('root').inert),true);
    await back();
    await f.waitForFunction(()=>!document.getElementById('root').inert);
    assert.equal(await field.inputValue(),'第二个账号的输入');
    // An OS file chooser taking focus must not suspend its own action.
    await f.evaluate(()=>{
      const chooser=document.createElement('input');
      chooser.type='file';chooser.id='fake-picker';
      chooser.addEventListener('click',e=>e.preventDefault());
      document.body.append(chooser);
      chooser.click();
    });
    await leave();
    await page.waitForTimeout(120);
    assert.equal(await f.evaluate(()=>document.getElementById('root').inert),false);
    await f.evaluate(()=>document.querySelector('#fake-picker').dispatchEvent(new Event('cancel')));
    await back();
    await leave();
    await f.waitForFunction(()=>document.getElementById('root').inert);
    actor.user_id='one';
    await back();
    await f.waitForFunction(()=>!document.getElementById('root').inert);
    assert.equal(await field.inputValue(),'原账号保留的输入');
    assert.equal(requests.filter(req=>req.path.endsWith('/input')).length,0);
    console.log('✓ separate Classic window rechecks the actor without page hiding, unrelated window blur does not interrupt input');
  });
}
async function remote(browser,root,classic,width=1360) {
  // This page replaces only the remote server. The settings, launch button,
  // browser workspace, media permissions and iframe are the actual UI.
  const profile={id:'demo',name:'本地画面',status:'running',server:'pc'};
  const start=home+'?at='+encodeURIComponent('/browser?view=workspace');
  const viewer='/api/browser/profiles/demo/web/';
  const {page,ready,requests,check}=await fixture(browser,root,{start,width,response:(p,r)=>{
    if(p==='/api/browser/state')return r.fulfill({json:{mode:'standalone',capabilities:{web_view:true,manage_profiles:true},servers:[{id:'pc',online:true}],profiles:[profile],default_profile_id:'demo'}});
    if(p.endsWith('/web-session'))return r.fulfill({json:{session_id:'temporary',web_base:viewer}});
    if(p===viewer)return r.fulfill({contentType:'text/html',body:`<!doctype html><meta charset="utf-8">
      <style>html{background:#14221e;color:white;font:18px system-ui}input{font-size:20px}video{display:block;width:420px;max-width:100%}</style>
      <label>输入测试 <input id="reply"></label><video muted playsinline autoplay></video>
      <script>
        window.pointers=0;
        document.addEventListener('pointerdown',()=>pointers++);
        const video=document.querySelector('video');
        const canvas=document.createElement('canvas');
        canvas.width=320;canvas.height=180;
        const ctx=canvas.getContext('2d');
        setInterval(()=>{ctx.fillStyle='#075944';ctx.fillRect(0,0,320,180);ctx.fillStyle='white';ctx.font='26px sans-serif';ctx.fillText('Local stream',32,82);ctx.fillRect(16,116,(performance.now()/18)%290,4)},60);
        if(canvas.captureStream){video.srcObject=canvas.captureStream(15);video.play().catch(()=>{})}
      </script>`});
  }});
  await check(async()=>{
    const f=await ready();
    await button(f,'网页打开').waitFor();
    function sessions(){return requests.filter(r=>r.path.endsWith('/web-session')).length}
    assert.equal(sessions(),0);
    await button(f,'网页打开').evaluate(b=>{b.click();b.click()});
    const el=f.locator('iframe[title="Remote Fingerprint Browser"]');
    await el.waitFor();
    assert.equal((await el.boundingBox()).width > (width<660?width*.86:400),true);
    assert.equal(JSON.parse(requests.find(r=>r.path.endsWith('/web-session')).body).auto_start,false);
    assert.match(await el.getAttribute('allow'),/fullscreen/);
    const child=await el.elementHandle().then(n=>n.contentFrame());
    await child.locator('#reply').click();
    await page.keyboard.type('Next 817');
    assert.equal(await child.locator('#reply').inputValue(),'Next 817');
    assert.equal(await child.evaluate(()=>pointers),1);
    if(await child.evaluate(()=>!!document.createElement('canvas').captureStream)){
      await child.waitForFunction(()=>{const v=document.querySelector('video');return v.videoWidth===320 && v.currentTime>.1});
    }
    await shot(page,width<660?'remote-phone':'remote');
    const [old]=await Promise.all([page.context().waitForEvent('page'),button(page,'经典版').click()]);
    await old.waitForURL(classic+'/browser');
    assert.equal(sessions(),1);
    await old.close();
    await page.bringToFront();
    await f.locator('#root:not([inert])').waitFor();
    assert.equal(await child.locator('#reply').inputValue(),'Next 817');
    await button(f,'关闭画面').click();
    await el.waitFor({state:'detached'});
    await button(f,'在网页中打开画面').click();
    await el.waitFor();
    const ops=requests.filter(r=>r.path.startsWith('/api/browser/profiles/'));
    assert.deepEqual(ops.map(r=>[r.method,r.path,JSON.parse(r.body)?.auto_start]),Array(2).fill(['POST','/api/browser/profiles/demo/web-session',false]));
    console.log('✓ remote workspace, pointer, keyboard, media, Classic and reconnect without relaunch',width);
  });
}
async function remoteGuards(browser,root,classic) {
  const state={mode:'standalone',default_profile_id:'first',capabilities:{web_view:true,manage_profiles:true},
    profiles:[{id:'first',server:'pc',name:'工作电脑',status:'running',generation:5},
      {id:'second',server:'pc',name:'共享资料',status:'running',generation:2}],
    servers:[{id:'pc',online:true}]};
  const start=home+'?at='+encodeURIComponent('/browser');
  const defer=()=>{let resolve;const wait=new Promise(ok=>{resolve=ok});return {resolve,wait}};
  const posted=defer(),release=defer(),checked=defer(),read=defer();
  let pause=false;
  const {page,ready,requests,check}=await fixture(browser,root,{start,width:1540,response:(p,r)=>{
    if(p==='/api/browser/state'){
      if(!pause)return r.fulfill({json:state});
      checked.resolve();
      return read.wait.then(()=>r.fulfill({json:state}));
    }
    if(p.endsWith('/web-session')){
      posted.resolve();
      return release.wait.then(()=>r.fulfill({json:{session_id:'late'}}));
    }
  }});
  await check(async()=>{
    const f=await ready();
    const writes=()=>requests.filter(r=>r.path.startsWith('/api/browser/'));
    const older=f.locator('iframe[title="Remote Fingerprint Browser"]');
    try {
      await button(f,'网页打开').click();
      assert.equal(await Promise.race([posted.wait.then(()=>true),page.waitForTimeout(12000)]),true);
      await f.getByRole('button',{name:/共享资料/}).click();
      release.resolve();
      await f.waitForFunction(()=>![...document.querySelectorAll('button')].find(b=>b.innerText.includes('网页打开'))?.disabled);
      assert.equal(await older.count(),0);
      assert.deepEqual(writes().map(r=>r.path),['/api/browser/profiles/first/web-session']);
      await button(f,'停止').click();
      await f.getByText(/未提交的输入可能丢失/).waitFor();
      await button(f,'取消').click();
      state.profiles[1].status='stopped';
      await button(f,'网页打开').click();
      await button(f,'启动并打开').waitFor();
      assert.equal(writes().length,1);
      state.profiles[1].status='running';
      state.capabilities.native_window=true;
      await button(f,'启动并打开').click();
      await f.getByText(/已有的 Facet 窗口/).waitFor();
      assert.equal(writes().length,1);
      state.capabilities.native_window=false;
      pause=true;
      await button(f,'打开浏览器窗口').click();
      assert.equal(await Promise.race([checked.wait.then(()=>true),page.waitForTimeout(12000)]),true);
      const [old]=await Promise.all([page.context().waitForEvent('page'),button(page,'经典版').click()]);
      await old.waitForURL(classic+'/browser');
      await windowFocus(page,false);
      await f.waitForFunction(()=>document.getElementById('root').inert);
      read.resolve();
      await old.close();
      await page.bringToFront();
      await windowFocus(page,true);
      await f.locator('#root:not([inert])').waitFor();
      await button(f,'网页打开').waitFor();
      assert.equal(writes().length,1);
      assert.equal(await older.count(),0);
      console.log('✓ stale viewer, stop cancellation, old Windows, and switching away during a live state check');
    } finally {
      release.resolve();
      read.resolve();
    }
  });
}
const archiveCapabilities={private_work:true,device_artifact_versions:true,device_max_upload_bytes:1048576,version_max_bytes:65536};
async function teamArchive(browser,root,classic,{width,native=false,readOnly=false}){
  const org={id:'o731',slug:'studio',name:'示例工作室',status:readOnly?'read_only':'active',
    teams:[{id:'t917',numeric_id:'17',my_role:'member',name:'交付组',slug:'design',is_default:true}]};
  const prefix='/api/cloud/orgs/'+org.slug;
  const name='交付样稿 817.html';
  const source=Buffer.from('<!doctype html><title>817</title><h1>Preview 817</h1><script>document.title=window.opener||document.referrer?"unexpected":"isolated"</script>');
  const sha256=require('node:crypto').createHash('sha256').update(source).digest('hex');
  const preview='https://v-vabc234def567.preview.example.test/';
  const artifact='a817';
  const items=[],queries=[],uploaded=[],retrieved=[];
  const filePath=prefix+'/files/'+sha256;
  const version={id:'vabc234def567',numeric_id:'33',version_no:1,status:'published',preview_url:preview};
  let bytes;
  blobRoutes.set('POST '+prefix+'/files',(url,req,res)=>{
    uploaded.push(Object.fromEntries(url.searchParams));
    const chunks=[];
    req.on('data',chunk=>chunks.push(chunk));
    req.once('end',()=>{
      bytes=Buffer.concat(chunks);
      items.push({id:artifact,team_id:'17',title:name,visibility:'private',kind:'prototype',
        meta:{blob_sha256:sha256,filename:name,size:bytes.length,content_type:'text/html'},
        current_version_public_id:version.id,current_version_id:'33',version_no:1,preview_url:preview,static_preview:true});
      res.writeHead(201,{'content-type':'application/json'}).end(JSON.stringify({
        id:artifact,visibility:'private',version,version_id:version.id,
      }));
    });
  });
  blobRoutes.set('GET '+filePath,(url,req,res)=>{
    retrieved.push(Object.fromEntries(url.searchParams));
    if(!bytes)return res.writeHead(404).end();
    res.writeHead(200,{'content-type':'application/octet-stream',
      'content-length':bytes.length,'content-disposition':'attachment'}).end(bytes);
  });
  const {page,ready,requests,check}=await fixture(browser,root,{width,native,
    actor:{solo:false,user_id:'member1',org_id:org.id,team_id:'t917',role:'member'},
    start:native?home+'w/space':home,
    response:(p,r)=>{
      if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:'试用电脑',quick_workdir:workdir,
        account:{allowed:true,logged_in:true,user_id:'member1',server:'https://example.invalid'},
        capabilities:{os:'linux'},settings:{theme:'system'},plugins:[],instances}});
      if(p==='/api/cloud/orgs')return r.fulfill({json:{items:[org]}});
      if(!p.startsWith(prefix+'/'))return;
      const req=r.request(),query=new URL(req.url()).searchParams;
      if(blobRoutes.has(req.method()+' '+p))return r.continue();
      if(p===prefix+'/artifacts'){
        assert.equal(req.method(),'GET');
        queries.push(query.get('team_id'));
        return r.fulfill({json:{items,capabilities:archiveCapabilities}});
      }
      if(p===prefix+'/artifacts/'+artifact+'/versions/vabc234def567/preview-content') {
        return r.fulfill({json:{artifact_id:artifact,version_id:'vabc234def567',version_no:1,html:bytes.toString()}});
      }
      return r.fulfill({json:{items:[]}});
    }});
  await check(async()=>{
    const f=await ready();
    if(!native){
      if(width<700)await button(page,'打开导航').tap();
      await button(page,'工具').click();
      await button(page,'团队空间').click();
    }
    const area=f.locator('.cloud-space');
    await area.locator('h1').filter({hasText:org.name}).filter({hasText:'交付组'}).waitFor();
    await button(area,'云端档案柜').click();
    await area.getByText('档案柜还是空的',{exact:true}).waitFor();
    assert.ok(queries.length>0 && queries.every(x=>x==='t917'));
    const upload=area.locator('input[type=file]');
    const writes=()=>requests.filter(x=>x.path.startsWith(prefix+'/'));
    if(readOnly){
      assert.equal(await upload.count(),0);
      assert.equal(await button(area,'新建内容').count(),0);
      await area.getByText(/当前组织处于只读状态/).waitFor();
      assert.deepEqual(writes(),[]);
      await shot(page,'team-readonly-'+width);
      console.log('✓',width,'read-only organization shows the selected team without actions or mutations');
      return;
    }
    const [picker]=await Promise.all([page.waitForEvent('filechooser'),button(area,'上传文件 / 原型 HTML').click()]);
    await picker.setFiles({name,mimeType:'text/html',buffer:source});
    const card=area.locator('section').filter({hasText:name});
    const link=card.getByRole('link',{name:'打开预览'});
    await link.waitFor();
    assert.deepEqual(uploaded,[{name,team_id:'t917',visibility:'private'}]);
    assert.deepEqual(bytes,source);
    assert.equal(items[0].team_id,'17');
    assert.equal(items[0].kind,'prototype');
    assert.equal(items[0].title,name);
    const paths=[prefix+'/files'];
    assert.deepEqual(writes().map(x=>x.path),paths);
    assert.equal(await link.getAttribute('href'),preview);
    const download=card.locator('[download]');
    assert.equal(await download.getAttribute('download'),name);
    await f.getByText('文件已上传到云端档案柜',{exact:true}).waitFor({state:'hidden'});
    await shot(page,'team-archive-'+width);
    await button(card,'静态预览').click();
    const modal=f.locator('.next-archive-preview');
    const view=modal.locator('iframe');
    await view.waitFor();
    assert.equal(await view.getAttribute('sandbox'),'');
    assert.equal(await view.getAttribute('referrerpolicy'),'no-referrer');
    assert.equal(await view.evaluate(el=>el.contentDocument===null),true);
    const staticFrame=await (await view.elementHandle()).contentFrame();
    await staticFrame.getByRole('heading',{name:'Preview 817'}).waitFor();
    assert.equal(await staticFrame.locator('script').count(),0);
    assert.equal(await f.getByRole('heading',{name:'Preview 817'}).count(),0);
    assert.equal(await f.locator('.next-archive-preview .fv-viewport-tools button').count()>2,true);
    const interactive=modal.getByRole('link',{name:'交互预览'});
    assert.equal(await interactive.getAttribute('href'),preview);
    assert.equal(await interactive.getAttribute('rel'),'noopener noreferrer');
    await shot(page,'team-static-'+width);
    await button(modal,'关闭').click();
    await modal.waitFor({state:'hidden'});
    if(native){
      await link.click();
      await f.waitForFunction(()=>received.some(([kind])=>kind==='link'));
      assert.deepEqual(await f.evaluate(()=>received.filter(([k])=>k==='link')),[['link',preview]]);
      assert.ok(f.url().startsWith(root+home+'w/space'));
      await download.click();
      await button(f,'保存或分享').click();
      await f.locator('.dl-row.dl-shared').waitFor();
      const chunks=await f.evaluate(()=>received.filter(([k,v])=>k==='export' && v.bytes).map(([,v])=>v.bytes));
      assert.deepEqual(Buffer.concat(chunks.map(chunk=>Buffer.from(chunk,'base64'))),source);
      await button(f.locator('.dl-manager'),'关闭').click();
    }else{
      // Same policy as the preview response, served by a separate test origin.
      await page.context().route(preview,route=>route.fulfill({body:bytes,contentType:'text/html; charset=utf-8',
        headers:{'content-security-policy':"default-src 'self' 'unsafe-inline' data: blob:; worker-src 'none'; frame-ancestors 'self'",
          'referrer-policy':'no-referrer'}}));
      const [window]=await Promise.all([page.context().waitForEvent('page'),link.click()]);
      await window.getByRole('heading',{name:'Preview 817'}).waitFor();
      assert.equal(await window.title(),'isolated');
      assert.equal(window.url(),preview);
      await window.close();
      assert.equal(await page.locator('#classic-link').evaluate(a=>a.href),classic+'/space?tab=artifacts');
      assert.ok(!await page.evaluate(()=>JSON.stringify(received).includes('preview.example.test')));
      const [saved]=await Promise.all([page.waitForEvent('download'),download.click()]);
      assert.equal(saved.suggestedFilename(),name);
      assert.deepEqual(require('node:fs').readFileSync(await saved.path()),source);
    }
    assert.deepEqual(retrieved,[{artifact,version:version.id}]);
    await button(area.locator('.space-tabs'),'项目').click();
    await button(area,'云端档案柜').click();
    await download.waitFor();
    assert.equal(await link.getAttribute('href'),preview);
    assert.deepEqual(writes().map(x=>x.path),paths);
    console.log('✓',width,'team upload, version and download,',native?'native link confirmation request':'separate preview window and no opener');
  }).finally(()=>{
    blobRoutes.delete('POST '+prefix+'/files');
    blobRoutes.delete('GET '+filePath);
  });
}
async function archiveBoundaries(browser,root,classic) {
  const prefix='/api/cloud/orgs/studio';
  const org={id:'o1',slug:'studio',name:'设计团队',status:'active',teams:[
    {id:'design',numeric_id:'17',name:'交付组',slug:'design',my_role:'member',is_default:true},
    {id:'audit',numeric_id:'22',name:'核对组',slug:'audit',my_role:'viewer'},
  ]};
  const a={id:'art1',team_id:'17',kind:'prototype',title:'项目验收',current_version_id:'31',
    current_version_public_id:'ver1',version_no:1,static_preview:true,preview_url:'https://preview.example.test/first'};
  const b={...a,id:'art2',team_id:'22',title:'仅供核对',current_version_id:'41',current_version_public_id:'ver2'};
  const initial=home+'?at='+encodeURIComponent('/space?tab=artifacts');
  let orgOff=true,listOff=true,mode='restricted',stage=0;
  let projects=[],tasksOff=false;
  const views=[];
  const {page,ready,check,requests}=await fixture(browser,root,{start:initial,
    response:(p,r)=>{
      if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:'试用电脑',quick_workdir:workdir,
        account:{allowed:true,logged_in:true,user_id:'member1'},capabilities:{os:'linux'},settings:{theme:'system'},plugins:[],instances}});
      if(p==='/api/cloud/orgs')return orgOff?r.fulfill({status:404,json:{error:{code:'NOT_FOUND'}}}):r.fulfill({json:{items:[org]}});
      if(!p.startsWith(prefix+'/'))return;
      if(p===prefix+'/projects')return r.fulfill({json:{items:projects}});
      if(p===prefix+'/tasks' && tasksOff)return r.fulfill({status:503,json:{error:{code:'NETWORK'}}});
      if(p===prefix+'/tasks' && r.request().method()==='POST'){
        assert.deepEqual(r.request().postDataJSON(),{team_id:'design',title:'仅本人测试任务'});
        return r.fulfill({status:201,json:{id:'test-private',visibility:'private'}});
      }
      if(p===prefix+'/artifacts' && r.request().method()==='POST'){
        stage++;return r.fulfill({status:201,json:{id:'art3',visibility:'private'}});
      }
      if(p===prefix+'/artifacts/art3/versions'){
        stage++;return r.fulfill({status:500,json:{error:{code:'INTERNAL'}}});
      }
      if(p===prefix+'/artifacts')return listOff?r.fulfill({status:503,json:{error:{code:'NETWORK'}}}):
        r.fulfill({json:{items:[a,b],capabilities:archiveCapabilities}});
      if(p.endsWith('/preview-content')){
        views.push(p);
        if(mode==='restricted')return r.fulfill({status:451,body:''});
        if(mode==='disabled')return r.fulfill({status:403,json:{error:{code:'FORBIDDEN'}}});
        return r.fulfill({json:{artifact_id:'art2',version_id:'ver2',version_no:1,html:'<h1>Unrelated</h1>'}});
      }
      return r.fulfill({json:{items:[]}});
    }});
  await check(async()=>{
    const f=await ready();
    const area=f.locator('.cloud-space');
    await area.getByText(/当前入口不支持团队空间/).waitFor();
    orgOff=false;await button(area,'重新加载').click();
    await area.getByText(/暂时无法加载档案柜/).waitFor();
    assert.equal(await area.getByText('档案柜还是空的',{exact:true}).count(),0);
    listOff=false;await button(area,'刷新档案柜').click();
    await area.getByText(a.title,{exact:true}).waitFor();
    assert.equal(await area.getByText(b.title,{exact:true}).count(),0);
    assert.equal(await page.locator('#classic-link').evaluate(el=>el.href),classic+'/space?tab=artifacts');
    const modal=f.locator('.next-archive-preview');
    for(const [state,message] of [['restricted',/已被举报/],['disabled',/当前账号无权/],['other',/版本已变化/]]){
      mode=state;
      await button(area,'静态预览').click();
      await modal.getByText(message).waitFor();
      assert.equal(await modal.locator('iframe').count(),0);
      assert.equal(await modal.getByRole('link').count(),0);
      await button(modal,'关闭').click();
    }
    assert.deepEqual(views,Array(3).fill(prefix+'/artifacts/art1/versions/ver1/preview-content'));
    await button(area,'新建内容').click();
    await area.locator('form input').first().fill('送审草稿');
    await area.locator('form textarea').fill('这是需要保留的正文');
    await button(area.locator('form'),'取消').click();
    await area.locator('form textarea').waitFor({state:'hidden'});
    await button(area,'新建内容').click();
    assert.equal(await area.locator('form input').first().inputValue(),'送审草稿');
    assert.equal(await area.locator('form textarea').inputValue(),'这是需要保留的正文');
    await button(area.locator('form'),'保存').click();
    await area.getByText(/无法确认首个版本是否已保存/).waitFor();
    assert.equal(await area.locator('form textarea').inputValue(),'这是需要保留的正文');
    await button(area,'刷新档案柜').click();
    await area.getByText(a.title,{exact:true}).waitFor();
    assert.equal(stage,1);
    const writes=()=>requests.filter(x=>x.path.startsWith(prefix+'/'));
    assert.deepEqual(JSON.parse(writes()[0].body),{team_id:'design',kind:'doc',title:'送审草稿',visibility:'private',content:'这是需要保留的正文'});
    await button(area,'切换团队').click();
    assert.equal(await area.locator('[role=menuitemradio][aria-checked=true]').count(),1);
    await area.getByRole('menuitemradio',{name:'核对组'}).click();
    await area.getByText(b.title,{exact:true}).waitFor();
    assert.equal(await area.getByText(a.title,{exact:true}).count(),0);
    assert.equal(await area.locator('input[type=file],textarea').count(),0);
    assert.equal(await button(area,'新建内容').count(),0);
    assert.equal(writes().length,1);
    await shot(page,'team-viewer');
    console.log('✓ missing team endpoint, list retry, version errors, failed publish, no duplicate writes or cross-team actions');
    org.teams=org.teams.slice(0,1);
    const reload=()=>f.evaluate(()=>document.dispatchEvent(new Event('ll-cover')));
    await reload();
    await area.getByText(/上次选择的团队已不可用/).waitFor();
    assert.equal(await area.locator('form, input[type=file]').count(),0);
    await button(area,'切换团队').click();
    assert.equal(await area.locator('[role=menuitemradio][aria-checked=true]').count(),0);
    await area.getByRole('menuitemradio',{name:'交付组'}).click();
    await area.getByText(a.title,{exact:true}).waitFor();
    await button(area,'任务看板').click();
    const field=area.getByPlaceholder(/输入要派给/);
    const add=button(area,'新建任务');
    const selector=area.getByRole('combobox',{name:'项目',exact:true});
    await field.fill('仅本人测试任务');
    await selector.getByText('仅自己可见',{exact:true}).waitFor();
    await add.click();
    await f.waitForFunction(()=>document.querySelector('.cloud-space form input')?.value==='');
    assert.equal(writes().length,2);
    projects=[{id:'pa',name:'项目甲',team_id:'17',version:1,visibility:'private'}];
    await reload();
    await field.fill('任务草稿');
    await selector.getByText('仅自己可见',{exact:true}).waitFor();
    await selector.click();
    await f.getByRole('option',{name:'项目甲'}).click();
    await selector.getByText('项目甲 · 仅自己可见',{exact:true}).waitFor();
    assert.equal(await add.isEnabled(),true);
    tasksOff=true;
    await reload();
    await button(area,'重新加载').waitFor();
    assert.equal(await area.getByText('还没有任务',{exact:true}).count(),0);
    projects=[{id:'pb',name:'项目乙',team_id:'17',version:1,visibility:'team'}];
    tasksOff=false;
    await button(area,'重新加载').click();
    await field.waitFor();
    assert.equal(await field.inputValue(),'任务草稿');
    assert.equal(await add.isEnabled(),false);
    await selector.getByText(/项目已不可用/).waitFor();
    assert.equal(writes().length,2);
    await selector.click();
    await f.getByRole('option',{name:'仅自己可见'}).click();
    assert.equal(await add.isEnabled(),true);
    console.log('✓ removed team needs a new choice, task retry keeps the draft and never silently selects a replacement project');
  });
}
async function teamActions(browser,root,width){
  const org={id:'o1',slug:'studio',name:'设计团队',status:'active',teams:[
    {id:'design',numeric_id:'17',name:'交付组',slug:'design',my_role:'admin',is_default:true},
    {id:'audit',numeric_id:'22',name:'核对组',slug:'audit',my_role:'member'},
  ]};
  const prefix='/api/cloud/orgs/studio';
  const task={id:'ta',team_id:'17',version:3,project_version:4,visibility:'private',status:'todo',title:'核对试用记录'};
  const project={id:'pa',team_id:'17',version:4,name:'检查项目',visibility:'private',shared_teams:[]};
  const peer={...project,id:'pb',visibility:'team'};
  const nodes=[{id:'pc1',name:'测试电脑',online:true},{id:'pc2',name:'备用电脑',online:true}];
  const targets=[];
  let noTarget=false;
  const {page,ready,check,requests}=await fixture(browser,root,{width,
    start:home+'?at='+encodeURIComponent('/space?tab=tasks'),response:(p,r)=>{
      if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:'试用电脑',quick_workdir:workdir,
        account:{allowed:true,logged_in:true,user_id:'member1'},capabilities:{os:'linux'},settings:{theme:'system'},plugins:[],instances}});
      if(p==='/api/cloud/orgs')return r.fulfill({json:{items:[org]}});
      if(!p.startsWith(prefix+'/'))return;
      const req=r.request();
      if(p===prefix+'/projects')return r.fulfill({json:{items:[project,peer]}});
      if(p===prefix+'/projects/pa'&&req.method()==='PATCH'){
        const body=req.postDataJSON();
        if(body.version!==project.version)return r.fulfill({status:409,json:{error:{code:'CONFLICT'}}});
        Object.assign(project,body,{version:body.version+1});
        return r.fulfill({json:{ok:true,version:project.version}});
      }
      if(p===prefix+'/tasks'&&req.method()==='POST') {
        project.version++;project.visibility='org';
        return r.fulfill({status:409,json:{error:{code:'CONFLICT',params:{reason:'project_changed'}}}});
      }
      if(p===prefix+'/tasks')return r.fulfill({json:{items:[task]}});
      if(p===prefix+'/tasks/ta/run-target'){
        targets.push(new URL(req.url()).searchParams.get('device_id'));
        if(noTarget)return r.fulfill({status:409,json:{error:{code:'CONFLICT',params:{reason:'no_available_device'}}}});
        return r.fulfill({json:{task_pub:task.id,device_public_id:'pc1',name:'测试电脑'}});
      }
      if(p===prefix+'/tasks/ta/runs'){
        task.status='in_progress';task.version++;
        return r.fulfill({status:201,json:{id:'ra',task_pub:task.id,status:'queued',device_public_id:'pc1'}});
      }
      if(p===prefix+'/nodes')return r.fulfill({json:{items:nodes}});
      if(p===prefix+'/artifacts')return r.fulfill({json:{items:[],capabilities:archiveCapabilities}});
      return r.fulfill({json:{items:[]}});
    }});
  const writes=()=>requests.filter(x=>x.path.startsWith(prefix+'/'));
  await check(async()=>{
    const f=await ready();
    const area=f.locator('.cloud-space');
    const run=button(area,'派发执行');
    const box=f.getByRole('dialog',{name:'交给这台共享云机执行？'});
    await run.click();
    await box.getByText(/交付组.*核对试用记录.*测试电脑.*pc1/).waitFor();
    await shot(page,'team-machine-'+width);
    await button(box,'取消').click();
    assert.equal(writes().length,0);
    noTarget=true;
    await run.click();
    await area.getByText(/当前没有可用的执行电脑/).waitFor();
    assert.equal(writes().length,0);
    noTarget=false;
    const machine=area.getByRole('combobox',{name:/执行云机/});
    await machine.click();
    await f.getByRole('option',{name:/测试电脑/}).click();
    await run.click();
    await button(box,'确认派发').click();
    await run.waitFor({state:'hidden'});
    assert.deepEqual(targets,[null,null,'pc1']);
    assert.deepEqual(writes().map(x=>x.path),[prefix+'/tasks/ta/runs']);
    assert.deepEqual(JSON.parse(writes()[0].body),{device_id:'pc1',require_device:true,task_version:3,project_version:4});
    const selector=area.getByRole('combobox',{name:'项目',exact:true});
    const field=area.getByPlaceholder(/输入要派给/);
    await field.fill('对方不应收到这份草稿');
    await selector.click();
    await f.getByRole('option',{name:'检查项目 · 本组可见'}).waitFor();
    await f.getByRole('option',{name:'检查项目 · 仅自己可见'}).click();
    await button(area,'新建任务').click();
    await selector.getByText(/项目已不可用或已变化/).waitFor();
    assert.equal(await field.inputValue(),'对方不应收到这份草稿');
    assert.equal(await button(area,'新建任务').isEnabled(),false);
    assert.deepEqual(JSON.parse(writes()[1].body),{team_id:'design',project_id:'pa',project_version:4,title:'对方不应收到这份草稿'});
    await f.getByText('任务已在所选电脑上排队',{exact:true}).waitFor({state:'hidden'});
    await shot(page,'team-project-changed-'+width);
    project.version++;project.visibility='private';
    await button(area.locator('nav'),'项目').click();
    const sharing=button(area,'分享与权限');
    await sharing.click();
    const access=f.locator('dialog.share-dialog');
    await access.waitFor();
    // Cached project visibility can disagree with the fresh permissions.
    // The dialog stays disabled until the separate read has completed.
    await access.locator('fieldset.share-vis-group:not(:disabled)').waitFor();
    assert.equal(await access.locator('input[name=share-visibility]:checked').inputValue(),'private');
    assert.equal(await access.locator('input[type=email],input[type=checkbox]').count(),0);
    await access.locator('.share-vis-card').filter({hasText:'本组可见'}).click();
    await access.locator('label').filter({hasText:'核对组'}).click();
    await access.getByRole('combobox',{name:'权限'}).click();
    await f.getByRole('option',{name:'可编辑'}).click();
    const label=access.locator('label').filter({hasText:'核对组'}).locator('.ellipsis');
    assert.equal(await label.evaluate((el)=>el.scrollWidth<=el.clientWidth && el.clientWidth>28),true);
    await shot(page,'team-sharing-choice-'+width);
    await button(access,'保存').click();
    const modal=access.getByRole('dialog',{name:'扩大项目的可见范围？'});
    await modal.getByText(/检查项目.*本组可见.*核对组.*可编辑/).waitFor();
    await shot(page,'team-sharing-'+width);
    await button(modal,'取消').click();
    assert.equal(writes().length,2);
    await access.waitFor();
    await button(access,'保存').click();
    await button(modal,'确认更改权限').click();
    await access.waitFor({state:'hidden'});
    assert.deepEqual(writes().map(x=>x.method),['POST','POST','PATCH']);
    assert.deepEqual(JSON.parse(writes()[2].body),{visibility:'team',version:6,shared_teams:[{team_id:'22',permission:'write'}]});
    console.log('✓',width,'confirmed machine, cancelled and offline dispatch, project conflict, scope confirmation and numeric team grants');
  });
}
async function archiveCompatibility(browser,root,classic) {
  const org={id:'org1',slug:'studio',name:'设计团队',status:'active',
    teams:[{id:'alpha',numeric_id:'17',name:'交付组',slug:'alpha',my_role:'member',is_default:true}]};
  const prefix='/api/cloud/orgs/studio';
  const items=[{id:'art',team_id:'17',kind:'prototype',title:'核对原型',current_version_id:'33',
    current_version_public_id:'v3',version_no:3,static_preview:true,preview_url:'https://preview.example.test/current',
    meta:{blob_sha256:'a'.repeat(64),filename:'prototype.html'}}];
  const old={capabilities:{device_artifact_versions:true},items:[{id:'a',team_id:'17',kind:'file',title:'旧档案',current_version_id:'8',meta:items[0].meta}]};
  let allow, release;
  const gate=new Promise(done=>{allow=done});
  const late=new Promise(done=>{release=done});
  let reply={items:[]};
  const {page,ready,check,requests}=await fixture(browser,root,{width:390,
    start:home+'?at='+encodeURIComponent('/space?tab=artifacts'),
    response:(p,r)=>{
      if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:'试用电脑',quick_workdir:workdir,
        account:{allowed:true,logged_in:true,user_id:'member1'},capabilities:{os:'linux'},settings:{theme:'system'},plugins:[],instances}});
      if(p==='/api/cloud/orgs')return r.fulfill({json:{items:[org]}});
      if(p===prefix+'/artifacts'){
        const data=reply;
        return gate.then(()=>r.fulfill({json:data}));
      }
      if(p===prefix+'/search')return r.fulfill({json:{
        artifacts:[{id:'a',title:'旧档案'}, {id:'other',title:'另一团队'}],projects:[],tasks:[],
      }});
      if(p.endsWith('/preview-content')){
        return late.then(()=>r.fulfill({json:{artifact_id:'art',version_id:'v3',version_no:3,html:'<h1>Old view</h1>'}})).catch(()=>{});
      }
    }});
  await check(async()=>{
    const f=await ready();
    const area=f.locator('.cloud-space');
    const cover=hidden=>f.evaluate(hidden=>{
      Object.defineProperty(document,'hidden',{value:hidden,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    },hidden);
    const disabled=async()=>{
      assert.equal(await area.locator('input[type=file],[download]').count(),0);
      assert.equal(await button(area,'新建内容').count(),0);
      assert.equal(requests.filter(x=>x.path.startsWith(prefix+'/')).length,0);
    };
    await area.locator('.space-head h1').waitFor();
    await disabled();
    allow();
    await area.getByText(/这个入口暂不支持完整/).waitFor();
    await disabled();
    await button(area,'任务看板').click();
    await area.getByText(/暂时无法确认服务支持私密保存/).waitFor();
    assert.equal(await button(area,'新建任务').count(),0);
    await shot(page,'team-legacy-390');
    await button(area.locator('.space-tabs'),'项目').click();
    assert.equal(await button(area,'新建项目').count(),0);
    await button(area,'云端档案柜').click();
    await cover(true);
    reply={items,capabilities:archiveCapabilities};
    await cover(false);
    const upload=button(area,'上传文件 / 原型 HTML');
    await upload.waitFor();
    const [picker]=await Promise.all([page.waitForEvent('filechooser'),upload.click()]);
    await cover(true);
    await picker.setFiles({name:'report.html',mimeType:'text/html',buffer:Buffer.from('<p>Test</p>')});
    await cover(false);
    const confirm=area.getByText(/已选中.*report.html.*交付组/);
    await confirm.waitFor();
    await button(area,'取消').click();
    await confirm.waitFor({state:'hidden'});
    assert.equal(requests.filter(x=>x.path.startsWith(prefix+'/')).length,0);
    const [oversize]=await Promise.all([page.waitForEvent('filechooser'),upload.click()]);
    await oversize.setFiles({name:'huge.html',mimeType:'text/html',buffer:Buffer.alloc(1048577,97)});
    await area.getByText(/这个入口无法接收超过 1 MiB/).waitFor();
    await Promise.all([page.waitForRequest(r=>r.url().endsWith('/preview-content')),button(area,'静态预览').click()]);
    await cover(true);
    reply=old;
    await cover(false);
    await area.getByText('旧档案',{exact:true}).waitFor();
    release();
    await area.getByText(/这个入口暂不支持完整/).waitFor();
    assert.equal(await f.locator('.next-archive-preview').count(),0);
    assert.equal(await page.locator('#classic-link').evaluate(el=>el.href),classic+'/space?tab=artifacts');
    await disabled();
    await area.getByRole('searchbox').fill('档案');
    await area.getByText('📄 旧档案',{exact:true}).waitFor();
    assert.equal(await area.getByText(/另一团队/).count(),0);
    await disabled();
    console.log('✓ no writes before capability check, after downgrade, on oversized files or hidden picker, no late preview');
  }).finally(()=>{allow();release()});
}
async function permissions(browser,root) {
  const start=home;
  const hidden={...instance,id:'privatea',title:'不可见的私密会话',name:'不可见的私密会话',created_by:'other',private:true};
  const {page,check,ready}=await fixture(browser,root,{start,actor:{solo:false,user_id:'member1',team_id:'team',org_id:'org',role:'viewer'},
    response:(p,r)=>p==='/api/instances'?r.fulfill({json:{items:[instance,hidden]}}):undefined});
  await check(async()=>{
    const f=await ready();
    await button(page,'本周总结').waitFor();
    await f.evaluate(list=>window.changeList(list),[instance,hidden]);
    await page.waitForTimeout(300);
    assert.equal(await page.getByText(hidden.name).count(),0);
    assert.equal(await page.evaluate(()=>window.received.some(([kind,v])=>kind==='catalog'&&v?.canCreate)),false);
    assert.equal(await page.evaluate(()=>window.received.some(([kind,v])=>kind==='catalog'&&v?.menus?.some(x=>['system','members','ai','ssh'].includes(x)))),false);
    assert.ok(!await page.evaluate(()=>JSON.stringify(window.received).includes('不可见的私密会话')));
    await button(page,'工具').click();
    await button(page,'文件').waitFor();
    await shot(page,'viewer');
    console.log('✓ viewer permissions, private rows stay out of shell packets');
  });
}
async function queuedFirst(browser,root,classic){
  const text='等待中的首句原文';
  const start=home+'?at='+encodeURIComponent('/new');
  const {page,ready,requests,check}=await fixture(browser,root,{start,persistent:true,response:(p,r)=>{
    if (p==='/api/instances' && r.request().method()==='POST')return r.fulfill({json:instance});
    if(p.endsWith('/chat'))return r.fulfill({json:{...config,items:[],status:{...config.status,phase:'starting'}}});
  }});
  await check(async()=>{
    let f=await ready();
    // Starting to type intentionally locks the current agent, even if the
    // remote last-used agent has not arrived yet.
    await f.getByText('Codex',{exact:true}).first().click();
    await f.locator('.draft-input').fill(text);
    await f.locator('.draft-box input[type=file]').first().setInputFiles({name:'demo.txt',mimeType:'text/plain',buffer:Buffer.from('first attachment')});
    await f.locator('.attachment-card').first().waitFor();
    await f.locator('.draft-go:enabled').click();
    await page.waitForURL(new RegExp(id));
    await page.getByText('首句仍在等待发送。切回经典版后，请勿重复发送。').first().waitFor();
    const [old]=await Promise.all([page.context().waitForEvent('page'),button(page,'经典版').click()]);
    await old.waitForURL(classic+'/*/'+id+'*');
    await old.close();
    await page.reload();
    f=await ready();
    await button(f,'核对原文').click();
    assert.equal(await f.locator('.next-receipt pre').innerText(),text);
    const link=f.locator('.next-receipt a[download="demo.txt"]');
    await link.waitFor();
    assert.equal(await link.evaluate(async a=>(await fetch(a.href)).text()),'first attachment');
    assert.equal(requests.filter(x=>x.path==='/api/instances').length,1);
    assert.equal(JSON.parse(requests.find(x=>x.path==='/api/instances').body).launch,'codex');
    assert.equal(requests.filter(x=>x.path.endsWith('/input')).length,0);
    await shot(page,'queued');
    console.log('✓ first message waiting across fallback and reload, original and attachment recoverable');
  });
}
async function newDraft(f,text) {
  await f.getByText('Codex',{exact:true}).first().click();
  await f.locator('.draft-input').fill(text);
  await f.locator('.draft-go:enabled').waitFor();
}

// A stopped session may have received a message in another client. Taking a
// failed prompt back must never imply deletion, including during a late reply.
async function firstStop(browser,root,mode,width=1360) {
  const start=home+'?at='+encodeURIComponent('/new');
  const conflict=mode==='conflict';
  const fail=mode==='failed'||conflict;
  let stopped=fail,finish;
  const hold=new Promise(resolve=>{finish=resolve});
  const row=()=>({...instance,running:!stopped,error:fail?'COMMAND_NOT_FOUND':null});
  const {page,check,ready,requests}=await fixture(browser,root,{width,start,persistent:true,response:(p,r)=>{
    if(p==='/api/instances' && r.request().method()==='POST')return r.fulfill({json:row()});
    if(p==='/api/instances')return r.fulfill({json:{items:[row()]}});
    if(p==='/api/instances/'+id)return r.fulfill({json:row()});
    if(p.endsWith('/chat'))return r.fulfill({json:{...config,items:[],status:{...config.status,phase:fail?'starting':'idle'}}});
    if(p.endsWith('/chat/input')) {
      if(mode==='unknown')return r.abort();
      if(mode==='pending' || mode==='sent')return hold.then(()=>r.fulfill({json:{delivered:true}}));
    }
  }});
  const title='停止会话后核对首句 '+mode;
  await check(async()=>{
    try {
      const f=await ready();
      await newDraft(f,title);
      let source;
      if(conflict) {
        await f.locator('.draft-input').fill('');
        await f.locator('.draft-box input[type=file]').first().setInputFiles({name:'only-A.txt',mimeType:'text/plain',buffer:Buffer.from('A')});
        await f.locator('.attachment-card').first().waitFor();
        source=await f.evaluate(()=>Object.keys(localStorage).find(k=>k.includes('new-form')&&JSON.parse(localStorage.getItem(k))?.filesRevision));
        assert.ok(source);
      }
      await f.locator('.draft-go:enabled').click();
      await page.waitForURL(new RegExp(id));
      if(mode==='unknown') {
        // WebKit can abort before React paints the intermediate sending
        // state. Require the actual warning, original text and failed state.
        await f.getByText(/没收到完整的发送回执/).first().waitFor();
        await f.getByText(title,{exact:true}).first().waitFor();
        await poll(page,()=>received.some(([k,v])=>k==='pending' && v==='failed' ||
          k==='catalog' && v?.pending==='failed'));
        stopped=true;
      } else if(!fail) {
        await poll(page,()=>received.some(([k,v])=>k==='pending' && v==='sending' ||
          k==='catalog' && v?.pending==='sending'));
        if(mode==='sent') {
          finish();
          await poll(page,()=>received.filter(([k,v])=>k==='catalog' && v?.session).at(-1)?.[1].pending==='');
        }
        stopped=true;
      }
      const back=button(f,'回到草稿换一个');
      const notice=fail?back:f.getByText('这个终端还没有启动',{exact:true}).first();
      for(let i=0;i<24&&!await notice.isVisible();i++){
        await f.evaluate(row=>{window.changeList?.([row]);window.dispatchEvent(new Event('focus'))},row());
        await page.waitForTimeout(180);
      }
      await notice.waitFor();
      if(fail) {
        if(conflict) {
          await f.evaluate(key=>localStorage.setItem(key,JSON.stringify({text:'窗口 B 的新文字',revision:'B',filesRevision:null})),source);
          await back.click();
          await f.getByText(/这个项目已有另一份草稿/).first().waitFor();
          assert.equal(await f.evaluate(key=>JSON.parse(localStorage.getItem(key)).text,source),'窗口 B 的新文字');
          assert.ok(await back.isVisible());
          await f.evaluate(key=>localStorage.removeItem(key),source);
        }
        await back.click();
        const field=f.locator('.draft-input');
        await field.waitFor();
        assert.equal(await field.inputValue(),conflict?'':title);
        if(conflict)await f.locator('.attachment-card').filter({hasText:'only-A.txt'}).waitFor();
      } else {
        assert.equal(await back.count(),0);
        assert.equal(await f.getByText(/没能启动/).count(),0);
      }
      finish();
      await page.waitForTimeout(280);
      assert.equal(requests.filter(x=>x.method==='DELETE').length,0);
      assert.equal(requests.filter(x=>x.path.endsWith('/chat/input')).length,fail?0:1);
      assert.equal(requests.filter(x=>x.path.endsWith('/start')).length,0);
      console.log('✓ stopped first message',mode,width,'no deletion, restart or duplicate delivery');
    }finally{finish()}
  });
}

async function lateLaunch(browser,root) {
  let release;
  const gate=new Promise(resolve=>{release=resolve});
  const start=home+'?at='+encodeURIComponent('/new');
  const {page,ready,check,requests}=await fixture(browser,root,{width:390,start,persistent:true,response:(p,r)=>{
    if(p==='/api/draft/launch' && r.request().method()==='GET')
      return gate.then(()=>r.fulfill({json:{last:{launch:'codex',term:false}}}));
    if(p==='/api/tools')return r.fulfill({json:{tools:{codex:true,claude:true}}});
  }});
  await check(async()=>{
    try{
      const f=await ready();
      const field=f.locator('.draft-input');
      await field.waitFor();
      const current=f.locator('.draft-seg-tools .active');
      await current.filter({hasText:'Claude'}).waitFor();
      const incoming=page.waitForResponse(r=>r.url().endsWith('/api/draft/launch'));
      // A Chinese IME may begin composing before any string is committed.
      await field.evaluate(el=>{
        el.focus();
        el.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true,data:''}));
      });
      release();
      await incoming;
      await page.waitForTimeout(280);
      await field.fill('第一笔输入');
      await field.evaluate(el=>el.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:el.value})));
      assert.match(await current.innerText(),/Claude/);
      assert.equal(await field.inputValue(),'第一笔输入');
      assert.equal(requests.filter(x=>x.path==='/api/instances').length,0);
      console.log('✓ composing text takes precedence over a late tool preference');
    }finally{release()}
  });
}
async function createAway(browser,root) {
  let replied;
  const release=new Promise(resolve=>{replied=resolve});
  const start=home+'?at='+encodeURIComponent('/new');
  const {page,ready,check,requests}=await fixture(browser,root,{start,persistent:true,response:(p,r)=>{
    if(p==='/api/instances'&&r.request().method()==='POST'){
      return release.then(()=>r.fulfill({json:instance}));
    }
  }});
  await check(async()=>{
    const f=await ready();
    await newDraft(f,'保留创建中的输入');
    const starting=page.waitForRequest(r=>r.method()==='POST' && r.url().endsWith('/api/instances'));
    await f.locator('.draft-go:enabled').click();
    await starting;
    await f.evaluate(()=>{
      Object.defineProperty(document,'hidden',{value:true,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    });
    const response=page.waitForResponse(r=>r.url().endsWith('/api/instances') && r.request().method()==='POST');
    replied();
    await response;
    await f.evaluate(()=>{
      Object.defineProperty(document,'hidden',{value:false,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await f.getByText(/会话可能已创建/).first().waitFor();
    assert.equal(await f.locator('.draft-input').inputValue(),'保留创建中的输入');
    assert.equal(requests.filter(x=>x.path==='/api/instances').length,1);
    const later=requests.slice(requests.findIndex(x=>x.path==='/api/instances')+1);
    assert.deepEqual(later.filter(x=>x.path.endsWith('/input')||x.path==='/api/projects'||x.path==='/api/draft/launch'),[]);
    console.log('✓ leaving during creation keeps the draft, no hidden follow-up writes');
  });
}

async function missingDraftFiles(browser,root) {
  const {page,ready,check,requests}=await fixture(browser,root,{start:home+'?at=/new',persistent:true,response:(p,r)=>{
    if(p==='/api/tools')return r.fulfill({json:{tools:{codex:true,claude:true}}});
  }});
  await check(async()=>{
    let f=await ready();
    const prompt='附件需要核对';
    await newDraft(f,prompt);
    await f.locator('.draft-box input[type=file]').first().setInputFiles({name:'source.txt',mimeType:'text/plain',buffer:Buffer.from('local')});
    await f.locator('.attachment-card').first().waitFor();
    // A quota failure or an expired entry can leave a reference with no file.
    await f.evaluate(()=>{
      const key=Object.keys(localStorage).find(k=>k.includes('new-form')&&JSON.parse(localStorage.getItem(k))?.filesRevision);
      const draft=JSON.parse(localStorage.getItem(key));
      draft.filesRevision='missing-reference';
      localStorage.setItem(key,JSON.stringify(draft));
    });
    await page.reload();
    f=await ready();
    const dismiss=button(f,'不带附件继续');
    await dismiss.waitFor();
    assert.equal(await f.locator('.draft-input').inputValue(),prompt);
    assert.equal(await f.locator('.attachment-card').count(),0);
    assert.equal(await f.locator('.draft-go').isDisabled(),true);
    await f.locator('.draft-input').press('Enter');
    // Moving to an unused chat tool must not convert a blocked draft
    // into a sendable text-only message.
    const tools=f.locator('.draft-seg-tools');
    await tools.getByText('Claude',{exact:true}).click();
    await tools.locator('button[aria-pressed=true]').filter({hasText:'Claude'}).waitFor();
    assert.equal(await f.locator('.draft-input').inputValue(),'');
    assert.equal(await f.locator('.draft-go').isDisabled(),true);
    await tools.getByText('Codex',{exact:true}).click();
    await dismiss.waitFor();
    assert.equal(await f.locator('.draft-input').inputValue(),prompt);
    assert.equal(await f.locator('.draft-go').isDisabled(),true);
    await dismiss.click();
    await f.locator('.draft-go:enabled').waitFor();
    await page.reload();
    f=await ready();
    await f.locator('.draft-go:enabled').waitFor();
    assert.equal(await f.locator('.draft-input').inputValue(),prompt);
    assert.equal(await f.locator('.attachment-card').count(),0);
    assert.equal(requests.filter(r=>r.path==='/api/instances').length,0);
    console.log('✓ missing draft attachment blocks sending, does not restore another file, explicit dismissal persists');
  });
}

async function draftStorage(browser,root,mode) {
  const {page,ready,check,requests}=await fixture(browser,root,{
    start:home+'?at=/new',width:mode==='interrupted'?390:1360,persistent:true,
  });
  await check(async()=>{
    let f=await ready();
    const prompt='核对附件后再发';
    await newDraft(f,prompt);
    const attach=name=>f.locator('.draft-box input[type=file]').first().setInputFiles({
      name,mimeType:'text/plain',buffer:Buffer.from(name),
    });
    await f.evaluate(mode=>{
      const put=IDBObjectStore.prototype.put;
      const write=Storage.prototype.setItem;
      window.restoreWrites=()=>{
        IDBObjectStore.prototype.put=put;
        Storage.prototype.setItem=write;
      };
      if(mode==='memory'){
        Storage.prototype.setItem=function(k,v) {
          if(k.includes('new-form'))throw new DOMException('Full','QuotaExceededError');
          return write.call(this,k,v);
        };
        return;
      }
      IDBObjectStore.prototype.put=function(record,key){
        if(String(key).startsWith('new-session\n'))throw new DOMException('File refused','DataCloneError');
        return put.call(this,record,key);
      };
      // Force the same structured clone failure as a private WebKit
      // database and stop during the fallback read, before the next put.
      if(mode==='interrupted')File.prototype.arrayBuffer=()=>{
        window.waitingForBytes=true;
        return new Promise(()=>{});
      };
    },mode);
    await attach('first.txt');
    const box=f.locator('.draft-box');
    if(mode==='interrupted'){
      await f.waitForFunction(()=>window.waitingForBytes);
      await box.getByRole('status').filter({hasText:'正在保存附件'}).waitFor();
      await shot(page,'draft-writing');
      await page.reload();
      f=await ready();
      await button(f,'不带附件继续').waitFor();
      assert.equal(await f.locator('.draft-input').inputValue(),prompt);
      assert.equal(await f.locator('.draft-go').isDisabled(),true);
      await shot(page,'draft-interrupted');
      await attach('second.txt');
    }else{
      await box.getByRole('alert').filter({hasText:mode==='memory'?'只保留在当前页面':'附件未能保存'}).waitFor();
      assert.ok(await f.locator('.draft-go').isEnabled(),'local selection is still available for sending');
      await shot(page,'draft-'+mode);
      await f.evaluate(()=>window.restoreWrites());
      if(mode==='memory')await f.locator('.draft-input').fill(prompt+'。');
      else {
        await box.locator('.attachment-card button').last().click();
        await box.locator('.attachment-card').waitFor({state:'detached'});
        await attach('second.txt');
      }
    }
    await f.locator('.draft-box[data-backup=ready] .attachment-card').first().waitFor();
    await page.reload();
    f=await ready();
    const card=f.locator('.attachment-card');
    await card.filter({hasText:mode==='memory'?'first.txt':'second.txt'}).first().waitFor();
    assert.equal(await card.count(),1);
    assert.equal(await f.locator('.draft-input').inputValue(),mode==='memory'?prompt+'。':prompt);
    assert.equal(await f.locator('.draft-restore-warning').count(),0);
    assert.equal(requests.filter(r=>r.path==='/api/instances').length,0);
    if(mode==='interrupted')await shot(page,'draft-replaced');
    console.log('✓ '+mode+' draft storage, correct warning, explicit recovery and reload, no creation');
  });
}

async function changeToolWhileReading(browser,root) {
  const {page,ready,check,requests}=await fixture(browser,root,{start:home+'?at=/new',persistent:true,response:(p,r)=>{
    if(p==='/api/tools')return r.fulfill({json:{tools:{codex:true,claude:true}}});
  }});
  await check(async()=>{
    const f=await ready();
    await newDraft(f,'正在整理的内容');
    const switches=()=>requests.filter(r=>r.path==='/api/draft/launch'&&r.method==='POST').length;
    const before=switches();
    // Pause just the read of the other tool's IndexedDB attachment. The UI
    // must recheck the selected form and permission after this await.
    await f.evaluate(()=>{
      const get=IDBObjectStore.prototype.get;
      window.holdRead=()=>{
        window.releaseRead=null;
        IDBObjectStore.prototype.get=function(key){
          const req=get.call(this,key);
          if(String(key).includes('new-session')&&String(key).includes('claude')){
            IDBObjectStore.prototype.get=get;
            const tx=this.transaction;
            queueMicrotask(()=>{
              const done=tx.oncomplete;
              tx.oncomplete=()=>{window.releaseRead=()=>done.call(tx)};
            });
          }
          return req;
        };
      };
      window.holdRead();
    });
    const other=f.locator('.draft-seg-tools').getByText('Claude',{exact:true});
    await other.click();
    await f.waitForFunction(()=>!!window.releaseRead);
    await f.evaluate(()=>{
      Object.defineProperty(document,'hidden',{value:true,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
      window.releaseRead();
    });
    await page.waitForTimeout(250);
    await f.evaluate(()=>{
      Object.defineProperty(document,'hidden',{value:false,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await f.locator('.draft-input').waitFor();
    assert.equal(switches(),before);
    assert.equal(await f.locator('.draft-input').inputValue(),'正在整理的内容');
    await f.evaluate(()=>window.holdRead());
    await other.click();
    await f.waitForFunction(()=>!!window.releaseRead);
    const target=await f.evaluate(()=>{
      const cur=Object.keys(localStorage).find(k=>k.includes('new-form')&&k.includes('codex'));
      const key=cur.replace('codex','claude');
      localStorage.setItem(key,JSON.stringify({revision:'other',text:'另一窗口已更新',filesRevision:null}));
      window.releaseRead();
      return key;
    });
    await f.getByText(/另一窗口刚刚更新/).first().waitFor();
    assert.equal(switches(),before);
    assert.equal(await f.evaluate(k=>JSON.parse(localStorage.getItem(k)).text,target),'另一窗口已更新');
    assert.equal(await f.locator('.draft-input').inputValue(),'正在整理的内容');
    console.log('✓ changing tools cannot write after leaving or overwrite another window during a delayed read');
  });
}

async function parallelNew(browser,root){
  for(const replacement of ['both','text','files'])await overlappingDrafts(browser,root,replacement);
}
async function overlappingDrafts(browser,root,replacement){
  let accept;
  const gate=new Promise(resolve=>{accept=resolve});
  const start=home+'?at='+encodeURIComponent('/new');
  const context=await browser.newContext({locale:'zh-CN',viewport:{width:1360,height:860}});
  const first=await fixture(browser,root,{start,context,persistent:true,response:(p,r)=>{
    if(p==='/api/instances' && r.request().method()==='POST')return gate.then(()=>r.fulfill({json:instance}));
    if(p.endsWith('/chat'))return r.fulfill({json:{...config,items:[],status:{...config.status,phase:'starting'}}});
  }});
  await first.check(async()=>{
    const a=await first.ready();
    const second=await fixture(browser,root,{start,persistent:true,context:first.page.context()});
    await second.check(async()=>{
      let b=await second.ready();
      await newDraft(b,'另一个窗口');
      await newDraft(a,'先提交的草稿');
      await a.locator('.draft-box input[type=file]').first().setInputFiles({name:'a-only.txt',mimeType:'text/plain',buffer:Buffer.from('private A')});
      await a.locator('.attachment-card').filter({hasText:'a-only.txt'}).first().waitFor();
      const creating=first.page.waitForRequest(r=>r.method()==='POST' && r.url().endsWith('/api/instances'));
      await a.locator('.draft-go:enabled').click();
      await creating;
      if(replacement!=='files')await b.locator('.draft-input').fill('另一个窗口的新稿');
      if(replacement!=='text'){
        await b.locator('.draft-box input[type=file]').first().setInputFiles({name:'other.txt',mimeType:'text/plain',buffer:Buffer.from('belongs to B')});
        await b.locator('.attachment-card').first().waitFor();
      }
      if(replacement!=='text')await b.locator('.draft-box[data-backup=ready]').waitFor();
      accept();
      await first.page.waitForURL(new RegExp(id));
      await second.page.reload();
      b=await second.ready();
      await b.getByText('Codex',{exact:true}).first().click();
      await b.locator('.draft-go:enabled').waitFor();
      if(replacement!=='text')await b.locator('.attachment-card').filter({hasText:'other.txt'}).first().waitFor();
      assert.equal(await b.locator('.attachment-card').filter({hasText:'a-only.txt'}).count(),0,'A attachment must not enter B');
      assert.equal(await b.locator('.draft-input').inputValue(),replacement==='files'?'另一个窗口':'另一个窗口的新稿');
      assert.equal(first.requests.filter(x=>x.path==='/api/instances').length,1);
      console.log('✓ slow session creation preserves a second window’s own draft and attachments ('+replacement+')');
    });
  }).finally(()=>{accept();return context.close()});
}
async function delayedCopy(browser,root,mode) {
  const change=mode==='identity',read=mode==='loading',failed=mode==='failed';
  const actor={solo:true,user_id:'one',role:'owner'};
  let complete;
  const hold=new Promise(resolve=>{complete=resolve});
  const path='/api/instances/'+id+'/chat/branch';
  const {page,ready,check,requests}=await fixture(browser,root,{actor,response:(p,r)=>{
    if (p!==path) return;
    if (r.request().method()==='GET') {
      const reply=()=>r.fulfill({contentType:'application/json',body:'null'});
      return read?hold.then(reply).catch(()=>{}):reply();
    }
    if (failed)return r.fulfill({status:503,json:{error:{code:'INTERNAL'}}});
    return hold.then(()=>r.fulfill({json:{...instances[1],branch:true}})).catch(()=>{});
  }});
  await check(async()=>{
    const f=await ready();
    const cover=flag=>f.evaluate(flag=>{
      Object.defineProperty(document,'hidden',{value:flag,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    },flag);
    try {
      await f.locator(input).fill('原窗口的草稿');
      const row=f.locator('.chat-user:visible').first();
      await row.hover();
      const copy='从这里复制会话';
      const request=page.waitForRequest(r=>r.method()===(read?'GET':'POST') && r.url().endsWith(path));
      await button(row,copy).click();
      const dialog=f.getByRole('dialog').filter({hasText:copy});
      if(!read) {
        await dialog.getByRole('checkbox',{name:/放入草稿/}).check();
        await button(dialog,copy).click();
      }
      await request;
      if(failed)await button(dialog,'重试').waitFor();
      await cover(true);
      assert.equal(await f.evaluate(()=>document.getElementById('root').inert),true);
      if(change)actor.user_id='two';
      await cover(false);
      await f.waitForFunction(()=>!document.getElementById('root').inert);
      await button(page,'专注阅读').waitFor();
      if(change) {
        await dialog.waitFor({state:'hidden'});
        assert.equal(await f.locator(input).inputValue(),'');
        await f.locator(input).fill('另一个账号自己的草稿');
      } else {
        await dialog.getByText(read?/重新选择要复制/:/副本可能已经创建/).waitFor();
        assert.equal(await button(dialog,'重试').count(),0);
        assert.equal(await button(dialog,copy).count(),0);
        if(mode==='pending')await shot(page,'branch-check');
        // Do not require a stalled response in order to close a dialog.
        await button(dialog,'关闭').click();
        await dialog.waitFor({state:'hidden'});
      }
      const returned=failed?null:page.waitForResponse(r=>r.url().endsWith(path));
      complete();
      if(returned)await returned;
      await page.waitForTimeout(650);
      assert.equal(new URL(page.url()).searchParams.get('at'),'/s/'+id);
      assert.equal(await f.locator(input).inputValue(),change?'另一个账号自己的草稿':'原窗口的草稿');
      assert.equal(requests.filter(r=>r.path===path).length,read?0:1);
      assert.equal(await f.evaluate(()=>Object.keys(localStorage).filter(k=>k.startsWith('looklook.next.looklook.chat-draft.') && k.includes('testzzzz')).length),0);
      console.log('✓ delayed branch response respects the current account, conversation and draft after handoff',mode);
    } finally { complete(); }
  });
}
async function actorChange(browser,root) {
  const actor={solo:true,user_id:'one',role:'owner'};
  const {page,ready,check}=await fixture(browser,root,{actor});
  await check(async()=>{
    const f=await ready();
    await button(page,'专注阅读').waitFor();
    const original='只属于账号 A 的草稿';
    await f.locator(input).fill(original);
    await page.waitForTimeout(380);
    const change=async id=>{
      actor.user_id=id;
      await Promise.all([page.waitForResponse(r=>r.url().endsWith('/api/me')),f.evaluate(()=>window.dispatchEvent(new Event('ll-me')))]);
      await page.waitForTimeout(300);
      await button(page,'专注阅读').waitFor();
    };
    await change('two');
    assert.equal(await f.locator(input).inputValue(),'');
    await f.locator(input).fill('来自账号 B');
    await page.waitForTimeout(380);
    await change('one');
    assert.equal(await f.locator(input).inputValue(),original);
    // A browser may go back to the same Classic tab again without pressing
    // the Classic action a second time.
    for(const [user,text] of [['two','来自账号 B'],['one',original]]){
      await f.evaluate(()=>{
        Object.defineProperty(document,'hidden',{value:true,configurable:true});
        document.dispatchEvent(new Event('visibilitychange'));
      });
      assert.equal(await f.evaluate(()=>document.querySelector('#root').inert),true);
      actor.user_id=user;
      await f.evaluate(()=>{
        Object.defineProperty(document,'hidden',{value:false,configurable:true});
        document.dispatchEvent(new Event('visibilitychange'));
      });
      await f.waitForFunction(()=>!document.querySelector('#root').inert);
      await button(page,'专注阅读').waitFor();
      assert.equal(await f.locator(input).inputValue(),text);
    }
    console.log('✓ repeated account switches and A → B → A tab returns keep same-ID drafts separate');
  });
}
// WebKitGTK may first give the iframe keyboard focus on mouse-down. Its
// second event (the real click) still belongs to the resume button. Removing
// that button early loses focus and can let a pointer-up reach a terminal UI.
async function terminalReturn(browser,root) {
  const {ready,page,check}=await fixture(browser,root,{native:'linux',start:home+'w/s/'+id,response:(p,r)=>{
    if(p.startsWith('/i/'))return r.fulfill({contentType:'text/html',body:
      '<textarea></textarea><script>const textarea=document.querySelector("textarea");'+
      'window.term={textarea,focus:()=>textarea.focus()};window.clicks=[];'+
      'for(const ev of ["pointerdown","pointerup","click"])addEventListener(ev,()=>clicks.push(ev));</script>'});
  }});
  await check(async()=>{
    const f=await ready();
    await f.getByRole('tab',{name:'终端',exact:true}).first().click();
    await f.locator('.term-frame iframe:visible').first().waitFor();
    const child=page.frames().find(frame=>frame.url().includes('/i/'+id+'/'));
    assert.ok(child);
    await child.locator('textarea').focus();
    const resume=f.locator('.next-terminal-return');
    for(const method of ['mouse','keyboard','direct']) {
      await f.evaluate(()=>window.emitHost('covered',true));
      await f.waitForFunction(()=>document.documentElement.hasAttribute('data-next-covered'));
      await child.evaluate(()=>{Object.defineProperty(document,'hasFocus',{configurable:true,value:()=>false})});
      await f.evaluate(()=>window.emitHost('covered',false));
      await resume.waitFor();
      const rect=await resume.boundingBox();
      await page.mouse.move(rect.x+rect.width/2,rect.y+rect.height/2);
      await child.evaluate(async()=>{
        delete document.hasFocus;
        window.term.focus();
        window.dispatchEvent(new Event('focus'));
        await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve())));
      });
      assert.equal(await resume.isVisible(),true,'auto-focus must not remove a target before the click');
      if(method==='mouse') {
        await page.mouse.down();
        await page.waitForTimeout(110);
        assert.equal(await resume.isVisible(),true,'target must stay until pointer up');
        await page.mouse.up();
      } else if(method==='keyboard'){
        await resume.focus();
        await page.keyboard.press('Enter');
      } else await child.locator('textarea').click();
      await resume.waitFor({state:'hidden'});
      if(method!=='direct')assert.deepEqual(await child.evaluate(()=>window.clicks),[]);
      assert.equal(await child.evaluate(()=>document.hasFocus() && document.activeElement===term.textarea),true);
      await page.keyboard.type('ok');
    }
    assert.equal(await child.locator('textarea').inputValue(),'okokok');
    console.log('✓ Linux resume survives WebView auto-focus and delayed pointer-up, no click leaks to terminal');
  });
}

async function removedPhone(browser,root){
  let reads=0;
  const {page,ready,check,requests}=await fixture(browser,root,{
    width:390,native:true,rtcDefault:'different',start:home+'w/?d=old',
    response:()=>{reads++},
  });
  await check(async()=>{
    const f=await ready();
    await f.getByRole('alert').filter({hasText:'所选电脑已不可用'}).waitFor();
    assert.ok(await f.evaluate(()=>received.some(([k,v])=>k==='failure' && v==='device')));
    assert.equal(reads,0);
    assert.deepEqual(requests,[]);
    console.log('✓ removed remembered device refuses a different RTC default before any console request');
  });
}

async function networkReturn(browser,root){
  const {page,ready,check,requests}=await fixture(browser,'https://mobile.invalid',{
    assetHost:root,native:true,width:390,start:home+'w/s/'+id,
  });
  await check(async()=>{
    const f=await ready();
    const draft=f.locator(input).first();
    await draft.fill('尚未提交');
    const start=await f.evaluate(()=>window.chatOpens);
    const field=await draft.elementHandle();
    await page.context().setOffline(true);
    try {
      await f.getByText('网络已断开，联网后自动继续',{exact:true}).waitFor();
      await draft.fill('离线时补写的草稿');
      assert.ok(await f.locator('.chat-send.btn-primary').first().isDisabled());
      assert.equal(await f.evaluate(()=>window.chatOpens),start);
    } finally { await page.context().setOffline(false); }
    await f.waitForFunction(()=>document.querySelector('.chat-send.btn-primary')?.disabled===false);
    await page.waitForTimeout(700);
    assert.equal(await f.evaluate(()=>window.chatOpens),start+1);
    assert.equal(await draft.inputValue(),'离线时补写的草稿');
    assert.equal(await f.evaluate(el=>el.isConnected,field),true);
    assert.ok(!requests.some(r=>r.path.includes('/chat/input')));
    console.log('✓ browser goes offline and comes back, stops retry while offline, one automatic stream, intact draft and no write');
  });
}

async function stalledSubscription(browser,root){
  let revoked=false, probes=0;
  const {page,ready,check,requests}=await fixture(browser,root,{
    native:true,width:390,start:home+'w/s/'+id,
    response:(path,route)=>{
      if(revoked && path.endsWith('/chat')){
        probes++;
        return route.fulfill({status:403,json:{error:{code:'FORBIDDEN'}}});
      }
    },
  });
  await check(async()=>{
    const f=await ready();
    const area=f.locator(input).first();
    const privateDraft='草稿只给当前会话';
    await area.fill(privateDraft);
    await page.waitForTimeout(400);
    const original=await f.evaluate(()=>window.chatOpens);
    revoked=true;
    await f.evaluate(()=>disconnectChat());
    await f.waitForFunction(n=>window.chatOpens>n,original);
    // The browser has reported a new connection, but no initial snapshot
    // arrives. A timed read discovers the lost permission and stops retrying.
    const retry=button(f.locator('.chat-detached'),'重新连接');
    await retry.waitFor({timeout:34000});
    const denied=await f.evaluate(()=>window.chatOpens);
    await f.evaluate(()=>window.dispatchEvent(new Event('online')));
    await page.waitForTimeout(1800);
    assert.equal(await f.evaluate(()=>window.chatOpens),denied);
    assert.equal(probes,1);
    assert.equal(await f.getByText('整理一下本周的进展。',{exact:true}).count(),0);
    assert.equal(await area.count(),0);
    revoked=false;
    await f.evaluate(()=>{window.holdChat=false});
    await retry.click();
    await area.waitFor();
    assert.equal(await area.inputValue(),privateDraft);
    assert.ok(!requests.some(r=>r.path.includes('/chat/input')));
    console.log('✓ silent subscription times out, revoked access removes content and stops reconnect until an explicit fresh check');
  });
}

async function connectionRecovery(browser,root){
  const {page,ready,check,requests}=await fixture(browser,root,{native:true,width:390,start:home+'w/s/'+id});
  await check(async()=>{
    const f=await ready();
    const box=f.locator(input).first();
    const send=f.locator('.chat-send.btn-primary').first();
    const list=f.locator('.chat-main > .chat-list').first();
    await box.fill('第一段还没发。');
    await f.evaluate(()=>{
      const items=Array.from({length:50},(_,i)=>({k:'user',key:'old'+i,text:'过往上下文 '+i}));
      refreshChat({},{items,total:items.length});
    });
    await f.getByText('过往上下文 49',{exact:true}).first().waitFor();
    await list.evaluate(el=>{el.dispatchEvent(new WheelEvent('wheel',{deltaY:-120}));el.scrollTop=190});
    await page.waitForTimeout(350);
    const before=await list.evaluate(el=>el.scrollTop);
    assert.ok(before>0);
    const original=await box.elementHandle();
    const writes=()=>requests.filter(r=>/\/chat\/(input|permission|plan|dialog)$/.test(r.path));
    const connected=await f.evaluate(()=>window.chatOpens);
    await f.evaluate(()=>disconnectChat());
    await f.waitForFunction(()=>received.some(([k,v])=>k==='stream' && v==='lost'));
    await f.waitForFunction(n=>window.chatOpens===n+1,connected);
    assert.ok(await send.isDisabled());
    await box.fill('掉线时也继续写。');
    await box.press('Control+Enter');
    assert.deepEqual(writes(),[]);
    assert.equal(await box.inputValue(),'掉线时也继续写。');
    assert.equal(await list.evaluate(el=>el.scrollTop),before);
    await shot(page,'offline-draft');
    const initial=await f.evaluate(()=>window.chatOpens);
    await f.evaluate(()=>{
      const catalog=received.filter(([k,v])=>k==='catalog' && v?.scope).at(-1)[1];
      const resume={scope:catalog.scope,device:catalog.selected,manual:true};
      emitHost('resume',{...resume,scope:'replaced'});
      emitHost('resume',resume);
      emitHost('resume',resume);
    });
    await f.waitForFunction(n=>window.chatOpens>n,initial);
    await page.waitForTimeout(280);
    assert.equal(await f.evaluate(()=>window.chatOpens),initial+1);
    assert.ok(await send.isDisabled());
    await f.evaluate(()=>{window.holdChat=false;refreshChat()});
    await f.waitForFunction(()=>document.querySelector('.chat-send.btn-primary')?.disabled===false);
    assert.equal(await box.inputValue(),'掉线时也继续写。');
    assert.equal(await f.evaluate(el=>el.isConnected,original),true);
    assert.equal(await list.evaluate(el=>el.scrollTop),before);
    assert.deepEqual(writes(),[]);
    await f.evaluate(()=>refreshChat({phase:'approval',pending:{kind:'plan',id:87,input:{plan:'断线时不提交审批'}}}));
    const approve=f.locator('.chat-ask .chat-acts button.btn-primary').first();
    await approve.waitFor();
    const beforeApproval=await f.evaluate(()=>window.chatOpens);
    await f.evaluate(()=>disconnectChat());
    await f.waitForFunction(()=>document.querySelector('.chat-ask .chat-acts button.btn-primary')?.disabled);
    await approve.evaluate(el=>el.click());
    await f.waitForFunction(n=>window.chatOpens===n+1,beforeApproval);
    await f.evaluate(()=>refreshChat({phase:'idle',pending:null}));
    await approve.waitFor({state:'detached'});
    assert.deepEqual(writes(),[]);
    assert.equal(await box.inputValue(),'掉线时也继续写。');
    await f.evaluate(()=>{
      window.history.pushState({...history.state,llLayer:1},'');
      emitHost('back',1);
      emitHost('back',1);
    });
    await f.waitForFunction(()=>!history.state?.llLayer);
    assert.equal(await f.evaluate(()=>received.filter(([k,v])=>k==='backResult' && v?.ticket===1 && !v.root).length),1);
    assert.equal(await box.inputValue(),'掉线时也继续写。');
    console.log('✓ phone disconnect keeps scroll, text and composer, one targeted reconnect, no replay or stale approval, one system back step');
  });
}

async function webBack(browser,root){
  const {page,ready,check}=await fixture(browser,root,{width:390});
  await check(async()=>{
    const f=await ready();
    await f.locator(input).fill('保留阅读位置');
    await button(page,'打开导航').tap();
    await button(page,'工具').waitFor();
    await f.waitForFunction(()=>history.state?.llLayer>0);
    // Joint session history changes inside the iframe. The parent never
    // fires a load event, which page.goBack would wait for.
    await page.evaluate(()=>history.back());
    await button(page,'工具').waitFor({state:'hidden'});
    await f.waitForFunction(()=>!history.state?.llLayer);
    assert.equal(await f.locator(input).inputValue(),'保留阅读位置');
    await button(page,'专注阅读').tap();
    await button(page,'完整对话').waitFor();
    await f.waitForFunction(()=>history.state?.llLayer>0);
    await page.evaluate(()=>history.back());
    await button(page,'完整对话').waitFor({state:'hidden'});
    assert.equal(await f.locator(input).inputValue(),'保留阅读位置');
    console.log('✓ browser Back closes mobile navigation and focus reader one at a time without abandoning the conversation');
  });
}

async function mobileBridge(browser,root){
  let rejectStatus=false;
  const actor={solo:true,user_id:'a',role:'owner'};
  const bytes=Buffer.alloc(103293,91);
  const {page,ready,check,requests}=await fixture(browser,root,{
    native:true,width:390,start:home+'w/s/'+id,actor,
    response:(p,r)=>{
      if(p==='/api/status' && rejectStatus)return r.fulfill({status:502,json:{error:{code:'NETWORK'}}});
      if(p==='/api/fs/download')return r.fulfill({body:bytes,headers:{'content-type':'application/octet-stream','content-length':String(bytes.length)}});
    },
  });
  await check(async()=>{
    const f=await ready();
    const box=f.locator(input);
    const draft='保留这条草稿，不要自动提交';
    await box.fill(draft);
    await page.waitForTimeout(380);
    await f.evaluate(()=>{
      window.open('/t/abcde234?d=device1&token=hidden','_blank');
      const a=document.createElement('a');
      a.href='https://login.example.test/account';
      a.target='_blank';document.body.append(a);a.click();a.remove();
    });
    assert.deepEqual(await f.evaluate(()=>received.filter(([k])=>['link','panel'].includes(k))),[
      ['panel','/t/abcde234?d=device1'],['link','https://login.example.test/account'],
    ]);
    await f.evaluate(()=>window.emitHost('covered',true));
    assert.equal(await f.evaluate(()=>document.getElementById('root').inert),true);
    rejectStatus=true;
    await f.evaluate(()=>window.emitHost('covered',false));
    await f.locator('dialog.next-reconnect[open]').waitFor();
    assert.equal(await box.isVisible(),false);
    rejectStatus=false;
    await f.locator('dialog.next-reconnect button').click();
    await box.waitFor();
    assert.equal(await box.inputValue(),draft);
    await f.evaluate(()=>{
      const a=document.createElement('a');
      a.download='sample.bin';a.href='/api/fs/download?path=test.bin';
      document.body.append(a);a.click();a.remove();
    });
    const save=button(f,'保存或分享');
    await save.waitFor();
    assert.equal(await f.evaluate(()=>received.some(([k])=>k==='export')),false);
    await f.evaluate(()=>window.shareResult='dismissed');
    await save.click();
    await f.waitForFunction(()=>received.some(([k,v])=>k==='export' && v.op==='finish'));
    await f.locator('.dl-row.dl-ready').waitFor();
    const packets=await f.evaluate(()=>received.filter(([k])=>k==='export').map(([,v])=>v));
    assert.deepEqual(packets.map(x=>x.op),['begin','chunk','chunk','chunk','finish']);
    assert.deepEqual(Buffer.concat(packets.filter(x=>x.bytes).map(x=>Buffer.from(x.bytes,'base64'))),bytes);
    await f.evaluate(()=>window.shareResult='shared');
    await save.click();
    await f.locator('.dl-row.dl-shared').waitFor();
    await shot(page,'mobile-handoff');
    await f.evaluate(()=>window.emitHost('covered',true));
    actor.user_id='b';
    await f.evaluate(()=>window.emitHost('covered',false));
    await box.waitFor();
    assert.equal(await box.inputValue(),'');
    await f.evaluate(()=>window.dispatchEvent(new Event('ll-downloads-changed')));
    await f.locator('.dl-empty').waitFor();
    assert.equal(await f.getByText('sample.bin').count(),0);
    assert.equal(requests.filter(x=>x.path.endsWith('/input')).length,0);
    console.log('✓ simulated mobile host, native links, blocked return, reconnect, byte-checked export, account switch clears downloads');
  });
}

async function narrow(browser,root){
  const {page,ready,check}=await fixture(browser,root,{width:320,locale:'en-US'});
  await check(async()=>{
    const f=await ready();
    await f.locator(input).waitFor();
    await button(page,'Open navigation').tap();
    await button(page,'本周总结').waitFor();
    await shot(page,'narrow-en');
    await button(page,'Tools').tap();
    await button(page,'All navigation & projects').click();
    await f.waitForFunction(()=>document.documentElement.classList.contains('next-full'));
    await button(page,'Back to Next').waitFor();
    await button(page,'Back to Next').tap();
    await f.waitForFunction(()=>!document.documentElement.classList.contains('next-full'));
    await button(page,'Focus').tap();
    await button(page,'Full chat').waitFor();
    assert.ok(await page.evaluate(()=>document.body.scrollWidth===window.innerWidth));
    await shot(page,'narrow-focus');
    console.log('✓ compact English navigation at 320px, original tools and reader');
  });
}
async function pluginHandoff(browser,root,classic){
  const {page,ready,check,requests}=await fixture(browser,root,{response:(p,r)=>{
    if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:'测试电脑',settings:{},account:{allowed:true,logged_in:false},
      plugins:[{name:'sample',title:{'zh-CN':'插件样例'}}],capabilities:{os:'linux'},instances}});
    if(p==='/p/sample/')return r.fulfill({contentType:'text/html; charset=utf-8',body:`<!DOCTYPE html><meta charset="utf-8">
      <body>test plugin<script>
        try { document.body.textContent=parent.document.title }
        catch { document.body.textContent='隔离已启用' }
        window.addEventListener('message',e=>{
          if(e.data?.type!=='sep1865/init')return;
          const channel=e.ports[0];
          channel.onmessage=m=>{document.body.textContent=m.data.error};
          channel.postMessage({id:2,nonce:e.data.nonce,method:'ui/openExternal',params:{url:'https://example.invalid/'}});
        });
      </script>`});
  }});
  await check(async()=>{
    const f=await ready();
    await button(page,'工具').click();
    await button(page,'插件样例').click();
    const child=f.frameLocator('iframe.plugin-frame');
    await child.getByText('隔离已启用').waitFor();
    const external=f.getByRole('alertdialog');
    await external.getByText('https://example.invalid/').waitFor();
    await button(external,'取消').click();
    await child.getByText('USER_CANCELLED').waitFor();
    assert.equal(await f.locator('.plugin-frame').getAttribute('sandbox'),'allow-scripts');
    assert.equal(page.context().pages().length,1);
    const [old]=await Promise.all([page.context().waitForEvent('page'),button(f,'在经典版打开此插件').click()]);
    await old.waitForURL(classic+'/plugin/sample');
    await old.close();
    assert.ok(!requests.some(r=>r.path.includes('plugin-store')));
    console.log('✓ isolated plugin iframe, external link cancellation and handoff to the same plugin in Classic');
  });
}

async function addProject(browser,root,width){
  let items=[];
  const other={workdir:'/home/another-window',pinned:true};
  const created='/home/Real Project';
  const {page,ready,check,requests}=await fixture(browser,root,{width,response:(p,r)=>{
    if(p==='/api/fs/list'){
      const folder=new URL(r.request().url()).searchParams.get('path');
      return r.fulfill({json:{home:'/home',path:folder===created?created:'/home',
        exists:!folder || folder===created,os:'linux',entries:[]}});
    }
    if(p==='/api/fs/mkdir'){
      // A peer saved a different project while the dialog was open.
      items=[other];
      return r.fulfill({json:{path:created}});
    }
    if(p==='/api/projects'){
      if(r.request().method()==='PUT')items=r.request().postDataJSON().items;
      return r.fulfill({json:{items}});
    }
  }});
  await check(async()=>{
    const f=await ready();
    await f.locator(input+':enabled').waitFor();
    if(width<800)await button(page,'打开导航').tap();
    await button(page,'项目').click();
    await button(page,'添加项目').click();
    const dialog=f.getByRole('dialog',{name:'添加项目'});
    await dialog.getByPlaceholder('搜文件夹，或粘贴路径').fill('/home/real project');
    await button(dialog,'添加').click();
    await f.locator('.proj-head').filter({hasText:'Real Project'}).waitFor();
    assert.equal(new URL(f.url()).searchParams.get('w'),created);
    const writes=requests.filter(r=>['/api/fs/mkdir','/api/projects'].includes(r.path));
    assert.deepEqual(writes.map(r=>r.path),['/api/fs/mkdir','/api/projects']);
    assert.deepEqual(JSON.parse(writes[0].body),{path:'/home',name:'real project'});
    assert.deepEqual(JSON.parse(writes[1].body).if_items,[other]);
    assert.deepEqual(items.map(p=>p.workdir),[created,other.workdir]);
    assert.deepEqual(items[1],other);
    console.log('✓',width,'open the created directory and keep the project pinned by another window');
  });
}

async function guardedPaths(browser,root){
  for(const width of [1360,390])await addProject(browser,root,width);
  const local='client-A';
  const other='client-B';
  const work='/home/user/same-folder';
  const devices=(p,r)=>{
    if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:'A',shared_pcs:true,
      account:{allowed:true,logged_in:false},capabilities:{os:'linux'},settings:{},plugins:[],instances:[]}});
    if(p==='/api/rtc/devices')return r.fulfill({json:{default:local,items:[],local_only:true}});
  };
  for(const name of ['files','docs','project']){
    const at='/'+name+'?'+new URLSearchParams({[name==='files'?'path':'w']:work,d:other});
    const accessed=[];
    const {page,ready,check}=await fixture(browser,root,{start:home+'?at='+encodeURIComponent(at),response:(p,r)=>{
      if(decodeURIComponent(r.request().url()).includes(work)||r.request().postData()?.includes(work))accessed.push(p);
      return devices(p,r);
    }});
    await check(async()=>{
      const f=await ready();
      await f.getByRole('alert').filter({hasText:other}).first().waitFor();
      await page.waitForTimeout(240);
      assert.deepEqual(accessed,[]);
      assert.equal(await page.locator('#classic-link').evaluate(el=>new URL(el.href).searchParams.get('d')),other);
      if(name==='files')await shot(page,'blocked-computer');
    });
  }
  console.log('✓ files, project and docs refuse an explicit path on an unavailable computer');
  for(const status of [404,503]){
    let failed=true, reads=0, writes=0;
    const at='/project?'+new URLSearchParams({w:work,d:local});
    const {page,ready,check}=await fixture(browser,root,{start:home+'?at='+encodeURIComponent(at),response:(p,r)=>{
      if(p==='/api/projects'){
        if(r.request().method()!=='GET')writes++;
        else reads++;
        if(failed)return r.fulfill({status,json:{error:{code:'NETWORK'}}});
      }
      return devices(p,r);
    }});
    await check(async()=>{
      const f=await ready();
      if(status===503){
        const retry=button(f.locator('.proj[role=alert]'),'重试');
        await retry.waitFor();
        failed=false;
        await retry.click();
      }
      await f.locator('.proj-head').filter({hasText:'same-folder'}).waitFor();
      assert.ok(reads>=1);
      assert.equal(writes,0);
      console.log('✓ single computer opens explicit project, project list HTTP '+status+', no writes');
    });
  }
}

async function fileOwner(browser,root){
  const calls=[];
  const a='owner-a',b='owner-b',file='/tmp/same.txt';
  const {page,ready,check}=await fixture(browser,root,{width:390,start:home+'?d='+a,response:(p,r)=>{
    const target=r.request().headers()['x-ll-device']||a;
    if(p==='/api/rtc/devices')return r.fulfill({json:{default:a,items:[
      {id:a,os:'linux',name:'电脑 A',online:true},{id:b,os:'linux',name:'电脑 B',online:true},
    ]}});
    if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:target,shared_pcs:true,
      account:{allowed:true,logged_in:false},capabilities:{os:'linux'},settings:{},plugins:[],instances:[]}});
    if(!p.startsWith('/api/fs/'))return;
    const path=new URL(r.request().url()).searchParams.get('path');
    if(path!==file && path!=='/tmp')return;
    calls.push([target,p]);
    if(p==='/api/fs/list')return r.fulfill({json:{path:'/tmp',entries:[{name:'same.txt',size:7,mtime_ms:123}]}});
    if(p==='/api/fs/read')return r.fulfill({json:{text:target,encoding:'UTF-8',size:7,end:7,offset:0,mtime_ms:123}});
    if(p==='/api/fs/stat')return r.fulfill({json:{exists:true,size:7,mtime_ms:123}});
    if(p==='/api/fs/download')return r.fulfill({contentType:'text/plain',body:target});
  }});
  await check(async()=>{
    const f=await ready();
    await f.evaluate(()=>{
      Object.defineProperty(navigator,'canShare',{value:()=>true});
      Object.defineProperty(navigator,'share',{value:async({files})=>{window.lastCopy=await files[0].text()}});
    });
    const open=device=>f.evaluate(({device,file})=>{
      history.replaceState({},'','/static/next/w/view?'+new URLSearchParams({path:file,device}));
      window.dispatchEvent(new PopStateEvent('popstate'));
    },{device,file});
    await open(b);
    await f.locator('.view-page .cm-content').filter({hasText:b}).waitFor();
    await button(f.locator('.view-page'),'分享').click();
    await f.waitForFunction(b=>window.lastCopy===b,b);
    assert.ok(calls.some(([,p])=>p==='/api/fs/download'));
    assert.ok(calls.every(([dev])=>dev===b),JSON.stringify(calls));
    await open('removed-device');
    await f.getByRole('alert').filter({hasText:'removed-device'}).first().waitFor();
    assert.ok(calls.every(([dev])=>dev===b));
    await open(a);
    await f.locator('.view-page .cm-content').filter({hasText:a}).waitFor();
    await button(f.locator('.view-page'),'分享').click();
    await f.waitForFunction(a=>window.lastCopy===a,a);
    assert.deepEqual(calls.filter(([,p])=>p==='/api/fs/download').map(([dev])=>dev),[b,a]);
    console.log('✓ file page reads and shares only from its explicit computer, never from a same-named file on a different device');
  });
}

async function fileBatchOwner(browser,root,reverse=false,changeIdentity=false){
  const a='batch-a',b='batch-b',downloads=[];
  const path='/tmp/same-directory';
  const [source,destination]=reverse?[b,a]:[a,b];
  const start=home+'?d='+a+'&at='+encodeURIComponent('/files?path='+encodeURIComponent(path)+'&d='+source);
  let resume;
  const gate=new Promise(resolve=>{resume=resolve});
  const {page,ready,check}=await fixture(browser,root,{start,response:(p,r)=>{
    const target=r.request().headers()['x-ll-device']||a;
    if(p==='/api/rtc/devices')return r.fulfill({json:{default:a,items:[
      {id:a,os:'linux',name:'电脑 A',online:true},{id:b,os:'linux',name:'电脑 B',online:true},
    ]}});
    // Two authorized computers on one account should not retarget the next
    // file. A different signed-out host, however, ends the first identity.
    if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:target,shared_pcs:true,
      account:changeIdentity?{allowed:true,logged_in:false}:{allowed:true,logged_in:true,session:{user:{id:'owner'}}},
      capabilities:{os:'linux'},settings:{},plugins:[],instances:[]}});
    if(p==='/api/fs/list')return r.fulfill({json:{home:path,path,exists:true,os:'linux',
      entries:['01.txt','02.txt',target+'.txt'].map(name=>({name,size:7,mtime_ms:123}))}});
    if(p==='/api/fs/download'){
      downloads.push([target,new URL(r.request().url()).searchParams.get('path')]);
      const name=downloads.at(-1)[1].split('/').at(-1);
      const submit=()=>r.fulfill({contentType:'text/plain',body:target+' '+name});
      return downloads.length===1?gate.then(submit):submit();
    }
  }});
  await check(async()=>{
    const f=await ready();
    const row=name=>f.locator('.fb-row[data-name="'+name+'"]');
    const saves=[];
    page.on('download',d=>saves.push(d.suggestedFilename()));
    try{
      await row(source+'.txt').waitFor();
      for(const n of ['01.txt','02.txt'])await row(n).getByRole('checkbox').check();
      await row('01.txt').getByText('01.txt',{exact:true}).click({button:'right'});
      await Promise.all([
        page.waitForRequest('**/api/fs/download?**'),
        f.getByRole('menuitem',{name:'下载',exact:true}).click(),
      ]);
      await page.getByRole('button',{name:/^(所有电脑|电脑 [AB])$/}).first().click();
      await button(page,reverse?'电脑 A':'电脑 B').click();
      await row(destination+'.txt').waitFor();
      assert.deepEqual(downloads,[[source,path+'/01.txt']]);
      if(changeIdentity){
        const reply=page.waitForResponse('**/api/fs/download?**01.txt');
        resume();
        await reply;
        await page.waitForTimeout(900);
        assert.deepEqual(downloads,[[source,path+'/01.txt']]);
        assert.deepEqual(saves,[]);
        console.log('✓ pending transfers from a previous identity cannot save or start another download');
        return;
      }
      const collected=Promise.all(['01.txt','02.txt'].map(async name=>{
        const d=await page.waitForEvent('download',d=>d.suggestedFilename()===name);
        return require('node:fs/promises').readFile(await d.path(),'utf8');
      }));
      resume();
      assert.deepEqual(await collected,[source+' 01.txt',source+' 02.txt']);
      assert.deepEqual(downloads,[[source,path+'/01.txt'],[source,path+'/02.txt']]);
      console.log('✓ file bytes and source stay together across a computer switch',source,'→',destination);
    }catch(e){debug('Batch requests and files',downloads,saves);throw e}
    finally{resume()}
  });
}

async function desktopQueue(browser,root,pinned){
  const files=[],posted=[],body=Buffer.from('remote file for testing');
  const old={id:'old',state:'failed',filename:'old.txt',device:'dev-b',started_at:123,error:'interrupted'};
  const {page,ready,check}=await fixture(browser,root,{native:'linux',start:home+'w/s/'+id,response:(p,r)=>{
    if(p==='/api/desktop/downloads' && r.request().method()==='GET'){
      return r.fulfill({json:{items:[old],...(pinned?{pinned_device_downloads:true}:{})}});
    }
    if(p.startsWith('/api/desktop/downloads')){
      posted.push([p,r.request().postDataJSON()]);
      return r.fulfill({json:{id:'new'}});
    }
    if(p==='/api/fs/download'){
      files.push(r.request().headers()['x-ll-device']);
      if(files.length===1)return r.fulfill({status:409,json:{error:{code:'DEVICE_OFFLINE'}}});
      return r.fulfill({body,contentType:'application/octet-stream'});
    }
  }});
  await check(async()=>{
    const f=await ready();
    await f.locator(input).waitFor();
    const request=name=>f.evaluate(name=>{
      const a=document.createElement('a');
      a.download=name;
      a.href='/api/fs/download?path='+name+(name==='local.txt'?'':'&__lldev=dev-b');
      document.body.append(a);a.click();a.remove();
    },name);
    await request('remote.txt');
    const oldRow=f.locator('.dl-row').filter({hasText:'old.txt'});
    await oldRow.waitFor();
    if(pinned){
      assert.deepEqual(files,[]);
      assert.deepEqual(posted,[['/api/desktop/downloads',{url:'/api/fs/download?path=remote.txt',filename:'remote.txt',device:'dev-b'}]]);
      console.log('✓ compatible desktop queue receives the original computer and remote filename');
      return;
    }
    await button(oldRow,'重新下载').click();
    await f.getByText(/旧版服务无法核对这条下载记录的来源/).first().waitFor();
    const row=f.locator('.dl-row').filter({hasText:'remote.txt'});
    await button(row,'重新下载').click();
    const [download]=await Promise.all([page.waitForEvent('download'),button(row,'保存或分享').click()]);
    assert.equal(download.suggestedFilename(),'remote.txt');
    assert.deepEqual(await require('node:fs/promises').readFile(await download.path()),body);
    assert.deepEqual(files,['dev-b','dev-b']);
    assert.deepEqual(posted,[]);
    const next=page.waitForRequest(r=>r.method()==='POST' && r.url().endsWith('/api/desktop/downloads'));
    await request('local.txt');
    const local=await next;
    assert.deepEqual(local.postDataJSON(),{url:'/api/fs/download?path=local.txt',filename:'local.txt'});
    console.log('✓ old desktop preserves local downloads, refuses stale history and keeps remote retry on the original computer');
  });
}

async function fileDevices(browser,root){
  const calls=[];
  const pc1='alpha-pc',pc2='beta-pc';
  const start=home+'?d='+pc1+'&at='+encodeURIComponent('/files?path='+encodeURIComponent('/home/alpha/only-A')+'&d='+pc1);
  const {page,check,ready}=await fixture(browser,root,{start,response:(p,r)=>{
    const h=r.request().headers();
    const target=h['x-ll-device']||pc1;
    if(p==='/api/rtc/devices')return r.fulfill({json:{default:pc1,items:[
      {id:pc1,os:'linux',name:'电脑 A',online:true},{id:pc2,os:'linux',name:'电脑 B',online:true},
    ]}});
    if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:target,shared_pcs:true,
      account:{allowed:true,logged_in:false},capabilities:{os:'linux'},settings:{},plugins:[],instances:[]}});
    if(p==='/api/fs/list'){
      const home=target===pc1?'/home/alpha':'/home/beta';
      const requested=new URL(r.request().url()).searchParams.get('path')||'';
      if(r.request().url().includes('files='))calls.push({target,requested});
      return r.fulfill({json:{home,path:requested||home,exists:true,parent:'/home',os:'linux',entries:[]}});
    }
  }});
  await check(async()=>{
    await ready();
    await page.frameLocator('iframe[title*="工作区"]').locator('.fb-crumb-btn[aria-current]').filter({hasText:'only-A'}).waitFor();
    await button(page,'所有电脑').click();
    await button(page,'电脑 B').click();
    await page.frameLocator('iframe[title*="工作区"]').locator('.fb-crumb-btn[aria-current]').filter({hasText:'beta'}).waitFor();
    await page.waitForFunction(()=>new URL(document.querySelector('#classic-link').href).searchParams.get('path')==='/home/beta');
    const old=new URL(await page.locator('#classic-link').getAttribute('href'));
    assert.equal(old.searchParams.get('d'),pc2);
    const assertRoute=()=>{
      const shell=new URL(page.url());
      assert.equal(shell.searchParams.get('d'),pc1);
      assert.equal(new URL(shell.searchParams.get('at'),root).searchParams.get('d'),pc2);
    };
    assertRoute();
    await page.reload();
    await ready();
    await page.frameLocator('iframe[title*="工作区"]').locator('.fb-crumb-btn[aria-current]').filter({hasText:'beta'}).waitFor();
    assertRoute();
    assert.ok(calls.some(x=>x.target===pc2));
    assert.ok(!calls.some(x=>x.target===pc2&&x.requested.includes('only-A')));
    console.log('✓ switching computers clears the previous folder, handoff keeps the new computer and actual folder');
  });
}

// Re-reading a directory also invalidates pages in flight for that same
// directory. They may have been requested with an obsolete offset.
async function filePagination(browser,root) {
  let release,started;
  const gate=new Promise(r=>{release=r});
  const pending=new Promise(r=>{started=r});
  let version=1;
  const {page,ready,check}=await fixture(browser,root,{
    start:home+'?at='+encodeURIComponent('/files'),response:(p,r)=>{
      if (p!=='/api/fs/list')return;
      const q=new URL(r.request().url()).searchParams;
      const offset=Number(q.get('offset')||0);
      const file=(offset?'end':'start')+version+'.txt';
      const respond=()=>r.fulfill({json:{path:'/sandbox',home:'/sandbox',os:'linux',exists:true,total:2,
        entries:[{name:file,is_dir:false,size:1,mtime_ms:1}],
      }});
      if (version===1 && offset) {
        started();
        return gate.then(respond).catch(()=>{});
      }
      return respond();
    },
  });
  await check(async()=>{
    const f=await ready();
    const more=f.locator('.fb-more-rows');
    const row=name=>f.locator('.fb-row[data-name="'+name+'.txt"]');
    try {
      await row('start1').waitFor();
      await more.click();
      await pending;
      version=2;
      await button(f.locator('.fb-tools'),'刷新').click();
      await row('start2').waitFor();
      const returned=page.waitForResponse(r=>new URL(r.url()).searchParams.get('offset')==='1');
      release();
      await returned;
      await more.click();
      await row('end2').waitFor();
      assert.equal(await f.locator('.fb-row').count(),2);
      assert.equal(await row('end1').count(),0);
      console.log('✓ late directory page cannot append stale file names after a refresh');
    } finally {release()}
  });
}

async function fileStart(browser,root,width) {
  const dir='/home/alex',project=dir+'/项目 A';
  const start=home+'?at='+encodeURIComponent('/files');
  let removed=false;
  const {page,ready,check}=await fixture(browser,root,{width,start,response:(p,r)=>{
    if(p!=='/api/fs/list')return;
    const selected=new URL(r.request().url()).searchParams.get('path')||dir;
    const exists=!(removed && selected.startsWith(project));
    const path=exists?selected:dir;
    return r.fulfill({json:{path,home:dir,exists,os:'linux',parent:path.slice(0,path.lastIndexOf('/')),
      entries:[{name:path===dir?'项目 A':'docs',is_dir:true}]}});
  }});
  await check(async()=>{
    let f=await ready();
    const at=name=>f.locator('.fb-crumb-btn[aria-current]').filter({hasText:name}).waitFor();
    const settings=()=>f.locator('.files-heading .btn').filter({hasText:'起始目录'}).click();
    const reopen=async()=>{
      await page.goto(root+start,{waitUntil:'domcontentloaded'});
      f=await ready();
    };
    await at('alex');
    await settings();
    await f.locator('.files-start-option').last().click();
    await f.locator('.picker-list button').filter({hasText:'项目 A'}).click();
    await f.locator('.picker-selected').filter({hasText:project}).waitFor();
    await f.locator('.picker .modal-actions .btn-primary').click();
    await at('alex');
    await reopen();
    await at('项目 A');
    await page.waitForFunction(path=>new URL(document.querySelector('#classic-link').href).searchParams.get('path')===path,project);
    assert.equal(new URL(page.url()).searchParams.get('at'),'/files');
    await settings();
    await f.locator('.files-start-option').nth(1).click();
    await f.locator('.fb-list').getByText('docs',{exact:true}).first().click();
    await at('docs');
    await page.goBack();
    await at('项目 A');
    await page.goForward();
    await at('docs');
    await reopen();
    await at('docs');
    assert.equal(await f.evaluate(()=>localStorage.getItem('ll-files-start:')),null);
    assert.equal(await f.evaluate(()=>Object.keys(localStorage).filter(k=>k.startsWith('looklook.next.ll-files-start:')).length),1);
    removed=true;
    await reopen();
    await at('alex');
    await f.getByText(/无法访问.*项目 A/).waitFor();
    console.log('✓ fixed and last directory, history, unavailable folder and Classic isolation',width);
  });
}

async function phoneAlerts(browser,root) {
  const warning='此设备负载较高，正在运行的外部进程持续占用资源';
  const {page,ready,check,requests}=await fixture(browser,root,{width:390,start:home+'?at=/new',persistent:true,response:(p,r)=>{
    if(p==='/api/resource/status')return r.fulfill({json:{alerts:[{title:warning,severity:'warning'}]}});
    if(p==='/api/resource/snooze')return r.fulfill({status:503,json:{error:{code:'NETWORK'}}});
    if(p==='/api/tools')return r.fulfill({json:{tools:{codex:true,claude:true}}});
  }});
  await check(async()=>{
    const f=await ready();
    await f.locator('.draft-input').tap();
    await f.locator('.draft-input').fill('保留提醒，同时继续填写');
    await f.getByText(warning,{exact:true}).waitFor();
    const shell=f.locator('.draft-seg-shell');
    await shell.waitFor();
    await f.waitForFunction(()=>{
      const button=document.querySelector('.draft-seg-shell');
      const pos=button.getBoundingClientRect();
      return button.contains(document.elementFromPoint(pos.x+pos.width/2,pos.y+pos.height/2));
    },undefined,{timeout:3500});
    await f.locator('.draft-seg-tools').getByText('Codex',{exact:true}).tap();
    assert.equal(await f.getByText(warning,{exact:true}).isVisible(),true);
    assert.equal(await f.locator('.draft-input').inputValue(),'保留提醒，同时继续填写');
    assert.equal(requests.filter(r=>r.path.endsWith('/snooze')||r.path==='/api/instances').length,0);
    await shot(page,'phone-alert');
    console.log('✓ phone resource alert stays visible without covering the tool picker or triggering a write');
    await f.locator('.notice-resource .notice-link').tap();
    const error=f.locator('.toast.error').filter({hasText:'静默提醒失败'});
    await error.waitFor();
    await error.locator('.toast-close').tap();
    assert.equal(await f.locator('.draft-input').inputValue(),'保留提醒，同时继续填写');
    await f.getByText(warning,{exact:true}).tap();
    await f.locator('.drawer[role="dialog"]').waitFor();
    assert.deepEqual(requests.filter(r=>r.path.endsWith('/snooze')).map(r=>JSON.parse(r.body)),[{minutes:120}]);
    console.log('✓ snooze failure restores the alert and opens its details without retrying the write');
  });
  for(const width of [1440,390]){
    const test=await fixture(browser,root,{width,start:home+'?at=/settings',response:(p,r)=>{
      if(p==='/api/resource/status')return r.fulfill({json:{alerts:[{title:warning,severity:'warning'}]}});
    }});
    await test.check(async()=>{
      const f=await test.ready();
      const dialog=f.locator('.win-settings');
      const message=f.getByText(warning,{exact:true});
      await dialog.waitFor();
      await message.waitFor({state:'attached'});
      assert.equal(await message.isVisible(),false);
      await dialog.locator('.sw-item').filter({hasText:'外观'}).first().click();
      if(width<720)await dialog.locator('.sw-back').click();
      await dialog.locator('.sw-list-head button,.sw-head button[aria-label="关闭"]').first().click();
      await message.waitFor();
      const alert=f.locator('.notice-resource');
      const main=f.locator('.console-main');
      const [bounds,content]=await Promise.all([alert.boundingBox(),main.boundingBox()]);
      assert.ok(bounds.y+bounds.height<=content.y+1,'persistent alert stays out of workspace controls');
      await alert.locator('.notice-x').click();
      await message.waitFor({state:'detached'});
      assert.equal(test.requests.filter(r=>r.path.endsWith('/snooze')).length,0);
      console.log('✓',width,'resource alert makes way for Settings and returns without a snooze');
    });
  }
}

async function phoneNavigation(browser,root) {
  const {ready,page,check}=await fixture(browser,root,{width:390,start:home+'?at='+encodeURIComponent('/t/'+id)});
  await check(async()=>{
    const f=await ready();
    const field=f.locator(input);
    await field.fill('继续整理上面的记录');
    await button(page,'打开导航').tap();
    await button(page,'工具').tap();
    await button(page,'完整导航与项目管理').tap();
    const drawer=f.getByRole('dialog',{name:'会话与项目',exact:true});
    await drawer.waitFor({timeout:7500});
    await button(drawer,'显示方式').click();
    await f.getByText('已归档会话',{exact:true}).last().click();
    await f.getByRole('dialog',{name:'已归档会话'}).waitFor();
    await shot(page,'phone-archive');
    await button(f.getByRole('dialog',{name:'已归档会话'}),'关闭').click();
    await shot(page,'phone-projects');
    await button(page,'返回 Next').tap();
    await drawer.waitFor({state:'hidden'});
    assert.equal(await field.inputValue(),'继续整理上面的记录');
    assert.ok(new URL(page.url()).searchParams.get('at').includes(id));
    console.log('✓ phone terminal opens original project and archive controls, returns with draft intact');
  });
}

async function readerKeys(browser,root) {
  const {page,ready,requests,check}=await fixture(browser,root);
  await check(async()=>{
    const f=await ready();
    const draft=f.locator(input);
    const open=button(page,'专注阅读');
    const back=button(page,'完整对话');
    const text='核对时保留我';
    const match=()=>f.evaluate(()=>{
      const selection=window.getSelection();
      selection.removeAllRanges();
      const found=window.find('工作进展',false,false,true);
      selection.removeAllRanges();
      return found;
    });
    const start=async()=>{
      await open.click();
      await back.waitFor();
    };
    const closed=async()=>{
      await back.waitFor({state:'hidden'});
      await f.locator('.chat-main:not([inert]) .chat-list').first().waitFor();
      assert.equal(await draft.inputValue(),text);
    };
    await open.waitFor();
    assert.equal(await match(),true);
    // Keep a nontrivial scroll position to catch display:none or a remount.
    await f.evaluate(()=>{
      const items=Array.from({length:44},(_,i)=>({k:'user',key:'older'+i,text:'已读消息 '+i}));
      refreshChat({},{items:[...items,...chatState.items],total:items.length+chatState.items.length});
    });
    await f.getByText('已读消息 43',{exact:true}).first().waitFor();
    const list=f.locator('.chat-main > .chat-list').first();
    // As in the recovery test, scroll like a reader. A bare scrollTop write
    // leaves auto-follow on, so a late layout pass can still pin the bottom.
    await list.evaluate(el=>{
      el.dispatchEvent(new WheelEvent('wheel',{deltaY:-120}));
      el.scrollTop=126;
    });
    await page.waitForTimeout(350);
    const metrics=()=>list.evaluate(el=>[el.scrollTop,el.clientHeight,el.scrollHeight]);
    const before=await metrics();
    assert.ok(before[0]>0 && before[0]+before[1]<before[2]);
    await start();
    assert.equal(await match(),false,'Covered frame is not a second find result');
    assert.equal(await list.evaluate(el=>!!el.closest('[inert]')),true);
    assert.deepEqual(await metrics(),before);
    await draft.fill(text);
    assert.ok(await draft.evaluate(el=>el===document.activeElement && !el.closest('[inert]')));
    await back.focus();
    await page.keyboard.press('Enter');
    await closed();
    assert.deepEqual(await metrics(),before);
    assert.equal(await match(),true);
    await start();
    await draft.press('Control+f');
    await closed();
    const search=f.locator('.chat-find input');
    await search.waitFor();
    await f.waitForFunction(()=>document.activeElement?.matches('.chat-find input'));
    await page.keyboard.type('43');
    await f.getByText('1 / 1',{exact:true}).first().waitFor();
    await shot(page,'visible-find');
    await search.press('Escape');
    await start();
    await draft.press('Alt+ArrowUp');
    await closed();
    await start();
    // Tabbing from the NSH toolbar enters a workspace tab with no keydown
    // in the child frame. It must not keep taking input behind the reader.
    await button(page,'完整导航').focus();
    await page.keyboard.press('Tab');
    await closed();
    assert.ok(await f.evaluate(()=>document.hasFocus() && document.activeElement!==document.body &&
      !document.activeElement.closest('[inert],[hidden]') && !!document.activeElement.getClientRects().length));
    assert.equal(requests.filter(r=>/\/chat\/(input|plan|permission)$/.test(r.path)).length,0);
    console.log('✓ no hidden duplicate find result, retained scroll, visible find and Tab targets, intact draft');
  });
}

async function readerApprovals(browser,root) {
  const {page,ready,requests,check}=await fixture(browser,root,{width:390,rows:[{...instance,super_session:true},instances[1]]});
  await check(async()=>{
    const f=await ready();
    const open=button(page,'专注阅读');
    const back=button(page,'完整对话');
    await open.waitFor();
    await f.waitForFunction(()=>typeof window.refreshWorkers==='function');
    const draft=f.locator(input);
    await draft.fill('待审核时保留');
    await open.tap();
    await back.waitFor();
    await f.evaluate(()=>refreshWorkers([{task_id:'a',agent:'codex',worker:'worker01',status:'approval',
      approval:{kind:'permission',id:'request',tool:'Shell',input:{command:'echo review'}}}]));
    await back.waitFor({state:'hidden'});
    await f.locator('.super-approval').waitFor();
    await open.waitFor({state:'hidden'});
    await button(f,'拒绝').focus();
    assert.ok(await button(f,'拒绝').evaluate(el=>el===document.activeElement && !el.closest('[inert]')));
    assert.equal(await draft.inputValue(),'待审核时保留');
    await shot(page,'reader-worker-approval');
    await f.evaluate(()=>refreshWorkers([]));
    await open.waitFor();
    assert.equal(await back.count(),0);
    assert.equal(requests.filter(r=>/\/chat\/(input|plan|permission)$/.test(r.path)).length,0);
    console.log('✓ a worker permission request returns to full chat without sending, approving or discarding text');
  });
}

async function semantics(browser,root){
  const {page,ready,check}=await fixture(browser,root);
  await check(async()=>{
    const f=await ready();
    await f.locator(input).waitFor();
    const key=button(page,'专注阅读');
    await key.waitFor();
    await f.evaluate(()=>refreshChat({phase:'approval',pending:{id:'pause',kind:'plan',input:{plan:'临时暂停'}}}));
    await key.waitFor({state:'hidden'});
    const search=page.getByPlaceholder('搜索会话、项目或工具').first();
    await search.fill('本周');
    await f.evaluate(()=>refreshChat({phase:'idle',pending:null}));
    await key.waitFor();
    await page.waitForTimeout(260);
    assert.ok(await search.evaluate(el=>el===document.activeElement),'A newly enabled chat input must not steal focus from search');
    await search.fill('');
    await key.focus();
    assert.ok(await key.evaluate(el=>el===document.activeElement));
    await page.keyboard.press('Enter');
    await button(page,'完整对话').waitFor();
    // A script can set a Range on non-selectable DOM. Exercise the actual
    // mouse path over the user bubble and a rendered Markdown heading.
    for (const text of ['整理一下本周的进展。','工作进展']) {
      await page.getByText(text,{exact:true}).first().waitFor();
      const box=await page.evaluate(text=>{
        const walk=document.createTreeWalker(document.body,NodeFilter.SHOW_TEXT);
        for(let node; (node=walk.nextNode());) {
          if(node.nodeValue.trim()!==text)continue;
          const range=document.createRange();
          range.selectNodeContents(node);
          const {x,y,width,height}=range.getBoundingClientRect();
          if(width>0 && height>0 && y>=0 && y+height<=innerHeight)
            return {x,y:y+height/2,right:x+width};
        }
      },text);
      assert.ok(box,'Visible DOM text for '+text);
      await page.mouse.move(box.x+1,box.y);
      await page.mouse.down();
      await page.mouse.move(box.right-1,box.y,{steps:14});
      await page.mouse.up();
      assert.equal((await page.evaluate(()=>getSelection()?.toString())).trim(),text);
    }
    await shot(page,'selectable-text');
    assert.equal(await page.evaluate(()=>[...document.querySelectorAll('canvas')].filter(el=>{
      const r=el.getBoundingClientRect();return r.width>=innerWidth*.9 && r.height>=innerHeight*.9;
    }).length),0);
    await button(page,'完整对话').click();
    await f.locator(input).fill('保留输入');
    await button(page,'完整导航').click();
    await f.waitForFunction(()=>document.documentElement.classList.contains('next-full'));
    assert.equal(await f.locator(input).inputValue(),'保留输入');
    await button(page,'返回 Next').click();
    assert.equal(await f.locator(input).inputValue(),'保留输入');
    console.log('✓ keyboard entry, selectable DOM text, no full page canvas, original navigation without remount');
  });
}
// Repeat the RTC nesting with a real service worker. A direct fetch of the
// same script from the parent (NSH's error diagnostic) is not a successful boot.
async function rtcRealm(browser,root,classic,wrongPage) {
  const start='/p/next-test/boot.html', script='/p/next-test/worker.js';
  blobRoutes.set('GET '+start,(_,req,res)=>res.writeHead(200,{'content-type':'text/html'}).end(
    '<!doctype html><html><body><script>'+
    'window.__llrtc={proto:1};window.seen=[];const sw=navigator.serviceWorker;'+
    'sw.onmessage=e=>window.seen.push(e.data);'+
    'function start(){const f=document.createElement("iframe");f.id="next";f.width=1200;f.height=740;'+
    'f.src="/static/next/";document.body.append(f)}'+
    'sw.register("'+script+'",{scope:"/"}).then(()=>sw.ready).then(()=>'+
    'sw.controller ? start() : sw.addEventListener("controllerchange",start,{once:true}));'+
    '</script></body></html>'));
  blobRoutes.set('GET '+script,(_,req,res)=>res.writeHead(200,{
    'content-type':'text/javascript','service-worker-allowed':'/','cache-control':'no-store',
  }).end(
    'self.addEventListener("activate",e=>e.waitUntil(self.clients.claim()));'+
    'self.addEventListener("fetch",e=>{const path=new URL(e.request.url).pathname;'+
    'if(!path.startsWith("/static/next/"))return;'+
    'e.waitUntil(self.clients.matchAll({type:"window"}).then(list=>list.forEach(c=>{'+
    'if(c.frameType==="top-level")c.postMessage(path.split("/").pop())})));'+
    (wrongPage?'if(path==="/static/next/realm.html")return e.respondWith(new Response("<title>Sign in</title>",{headers:{"content-type":"text/html"}}));':'')+
    'e.respondWith(fetch(e.request))});'));
  try{
    const {page,check}=await fixture(browser,root,{start,fail:wrongPage?'realm':''});
    await check(async()=>{
      const next=page.frameLocator('#next');
      await page.waitForFunction(()=>seen.includes('realm.html'));
      if(wrongPage){
        await page.waitForFunction(()=>!document.querySelector('#next').contentDocument.querySelector('iframe'));
        const [old]=await Promise.all([page.context().waitForEvent('page'),next.locator('#classic-link').click()]);
        await old.waitForURL(classic+'/');
        await old.close();
        assert.equal(await page.evaluate(()=>seen.includes('bootstrap.js')),false);
        console.log('✓ unexpected RTC realm document stops bootstrap and leaves Classic available');
        return;
      }
      await next.locator('html.next-ready').waitFor({state:'attached'});
      await button(next,'经典版').waitFor();
      await page.waitForFunction(()=>['bootstrap.js','realm.js','loader.js'].every(name=>seen.includes(name)));
      assert.ok(page.frames().some(f=>f.url().startsWith(root+home+'w/')));
      // The remote parent has already moved the frame above the keyboard.
      // It forwards safe areas on the document, not in this frame's env().
      await page.evaluate(()=>{
        const outer=document.getElementById('next');
        outer.height=410;
        const doc=outer.contentDocument;
        for(const [key,value] of Object.entries({sat:24,sab:15,sal:12,sar:17}))
          doc.documentElement.style.setProperty('--'+key,value+'px');
        const vv=outer.contentWindow.visualViewport;
        Object.defineProperty(vv,'height',{value:280,configurable:true});
        vv.dispatchEvent(new Event('resize'));
      });
      await page.waitForFunction(()=>{
        const doc=document.getElementById('next').contentDocument;
        const rect=doc.querySelector('#app').getBoundingClientRect();
        const frame=doc.querySelector('iframe[title*="工作区"]').getBoundingClientRect();
        return rect.top===24 && rect.left===12 && rect.right===1183 && rect.bottom===395 && Math.abs(frame.bottom-395)<2;
      });
      console.log('✓ remote NSH realm loads bootstrap, modules and interactive workspace via service worker');
    });
  }finally{
    blobRoutes.delete('GET '+start);
    blobRoutes.delete('GET '+script);
  }
}
async function waitingWorkspace(browser,root) {
  const modules=Promise.withResolvers();
  const {page,check,ready}=await fixture(browser,root,{width:390,modulesReady:modules.promise});
  await check(async()=>{
    try {
      const progress=page.frameLocator('iframe[title*="工作区"]').locator('#next-opening');
      await progress.waitFor();
      await poll(page,()=>{
        const win=document.querySelector('iframe[title*="工作区"]').contentWindow;
        const node=win.document.getElementById('next-opening');
        return node && win.getComputedStyle(node).opacity==='1' && win.getComputedStyle(node).pointerEvents==='none';
      });
      await shot(page,'workspace-wait');
    } finally { modules.resolve() }
    const f=await ready();
    await f.locator(input).waitFor();
    assert.equal(await f.locator('#next-opening').isVisible(),false);
    console.log('✓ waiting for workspace scripts has a non-blocking indicator, gone before input');
  });
}
async function main(){
  const {localServer}=await import('../scripts/serve.mjs');
  const old=createServer((req,res)=>{
    const url=new URL(req.url,'http://127.0.0.1');
    const route=blobRoutes.get(req.method+' '+url.pathname);
    if(route)return route(url,req,res);
    res.writeHead(200,{'Content-Type':'text/html'}).end('<body>Classic</body>');
  });
  const classic=await listen(old);
  const server=localServer({upstream:old.address().port});
  const root=await listen(server);
  let browser;
  try {
    const engine=webkit?pw.webkit:pw.chromium;
    browser=await engine.launch({executablePath:webkit?process.env.PLAYWRIGHT_WEBKIT_EXECUTABLE_PATH:process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH});
    const html=async()=>{
      for(const native of [false,true])await htmlPreview(browser,root,{fixture,button,shot,home},native);
    };
    if(process.env.NEXT_HTML_ONLY)return await html();
    if(process.env.NEXT_STALLED_ONLY)return await stalledSubscription(browser,root);
    if(process.env.NEXT_CONNECTION_ONLY){
      await removedPhone(browser,root);
      await networkReturn(browser,root);
      await connectionRecovery(browser,root);
      await webBack(browser,root);
      await conversation(browser,root,390);
      return await narrow(browser,root);
    }
    const keyboard=async()=>{
      for(const width of [390,320])await viewport(browser,root,{fixture,button,shot,input},width);
      await explicitApproval(browser,root);
    };
    if(process.env.NEXT_APPROVAL_ONLY)return await explicitApproval(browser,root);
    if(process.env.NEXT_VIEWPORT_ONLY)return await keyboard();
    if(process.env.NEXT_PAGES_ONLY)return await filePagination(browser,root);
    const copyHandoff=async()=>{for(const mode of ['identity','pending','loading','failed'])await delayedCopy(browser,root,mode)};
    if(process.env.NEXT_DELAYED_COPY)return await copyHandoff();
    const legacy=()=>compatibility(browser,root,{fixture,button,shot,home,id,instance,instances,workdir,input});
    if(process.env.NEXT_LEGACY_ONLY)return await legacy();
    if(process.env.NEXT_REALM_ONLY){
      for(const wrong of [false,true])await rtcRealm(browser,root,classic,wrong);
      return;
    }
    const startupFailures=async()=>{
      await waitingWorkspace(browser,root);
      await stalledBoot(browser,root,classic);
      for(const mode of ['cancel','navigate','classic','menu','failure','wasm'])await delayedReader(browser,root,mode);
    };
    if(process.env.NEXT_BOOT_ONLY)return await startupFailures();
    if(process.env.NEXT_READER_TIP_ONLY){
      await readingTip(browser,root);
      return await touchHandoff(browser,root);
    }
    const team=async()=>{
      await teamArchive(browser,root,classic,{width:1360});
      await teamArchive(browser,root,classic,{width:390,native:true});
      await teamArchive(browser,root,classic,{width:390,readOnly:true});
      await archiveBoundaries(browser,root,classic);
      await archiveCompatibility(browser,root,classic);
      for (const width of [1360,390]) await teamActions(browser,root,width);
    };
    if(process.env.NEXT_TEAM_ACTIONS_ONLY){
      for (const width of [1360,390]) await teamActions(browser,root,width);
      return;
    }
    if(process.env.NEXT_HANDOFF_ONLY){
      await addresses(browser,root,classic);
      await separateWindow(browser,root);
      return;
    }
    if(process.env.NEXT_TEAM_ONLY)return await team();
    if(process.env.NEXT_RESUME_ONLY)return await terminalReturn(browser,root);
    if(process.env.NEXT_START_ONLY){
      for(const width of [1360,390])await delayedNavigation(browser,root,width);
      return;
    }
    const remoteChecks=async()=>{
      for(const width of [1360,390]){
        await remote(browser,root,classic,width);
        await workspace(browser,root,{fixture,button,home,shot},width);
      }
      await remoteGuards(browser,root,classic);
    };
    if(process.env.NEXT_REMOTE_ONLY)return await remoteChecks();
    if(process.env.NEXT_PLUGIN_ONLY)return await pluginHandoff(browser,root,classic);
    if(process.env.NEXT_PATHS_ONLY)return await guardedPaths(browser,root);
    if(process.env.NEXT_ALERT_ONLY)return await phoneAlerts(browser,root);
    if(process.env.NEXT_MENU_ONLY)return await phoneNavigation(browser,root);
    if(process.env.NEXT_MISSING_ONLY){
      await missingDraftFiles(browser,root);
      for(const mode of ['interrupted','failed','memory'])await draftStorage(browser,root,mode);
      return;
    }
    if(process.env.NEXT_TRANSFER_ONLY)return await changeToolWhileReading(browser,root);
    if(process.env.NEXT_CONFLICT_ONLY)return await firstStop(browser,root,'conflict');
    if(process.env.NEXT_IME_ONLY)return await lateLaunch(browser,root);
    if(process.env.NEXT_READER_KEYS){
      await readerKeys(browser,root);
      return await readerApprovals(browser,root);
    }
    if(process.env.NEXT_KEYBOARD_ONLY){
      for(let i=0;i<Number(process.env.NEXT_REPEAT||1);i++)await semantics(browser,root);
      return;
    }
    if(process.env.NEXT_PARALLEL_ONLY)return await parallelNew(browser,root);
    if(process.env.NEXT_BATCH_ONLY) {
      for(const reverse of [false,true])await fileBatchOwner(browser,root,reverse);
      await fileBatchOwner(browser,root,false,true);
      return;
    }
    if(process.env.NEXT_QUEUE_ONLY){
      for(const pinned of [false,true])await desktopQueue(browser,root,pinned);
      return;
    }
    if(process.env.NEXT_FILES_ONLY) {
      await fileOwner(browser,root);
      for(const reverse of [false,true])await fileBatchOwner(browser,root,reverse);
      await fileBatchOwner(browser,root,false,true);
      for(const pinned of [false,true])await desktopQueue(browser,root,pinned);
      await fileDevices(browser,root);
      await filePagination(browser,root);
      for(const width of [1360,390])await fileStart(browser,root,width);
      return;
    }
    if(!process.env.NEXT_BRIDGE_ONLY && !process.env.NEXT_FILES_ONLY){
      for(const mode of ['failed','pending','unknown','sent','conflict'])await firstStop(browser,root,mode);
      await firstStop(browser,root,'failed',390);
      await lateLaunch(browser,root);
      await createAway(browser,root);
      await changeToolWhileReading(browser,root);
      await missingDraftFiles(browser,root);
      for(const mode of ['interrupted','failed','memory'])await draftStorage(browser,root,mode);
      await parallelNew(browser,root);
      if(process.env.NEXT_FIRST_ONLY)return;
    }
    await removedPhone(browser,root);
    await networkReturn(browser,root);
    await connectionRecovery(browser,root);
    await stalledSubscription(browser,root);
    await webBack(browser,root);
    await mobileBridge(browser,root);
    if(process.env.NEXT_BRIDGE_ONLY)return;
    await terminalReturn(browser,root);
    for(const width of [1360,390])await delayedNavigation(browser,root,width);
    await semantics(browser,root);
    await keyboard();
    await readerKeys(browser,root);
    await readerApprovals(browser,root);
    await phoneNavigation(browser,root);
    await phoneAlerts(browser,root);
    await guardedPaths(browser,root);
    await fileOwner(browser,root);
    for(const reverse of [false,true])await fileBatchOwner(browser,root,reverse);
    await fileBatchOwner(browser,root,false,true);
    for(const pinned of [false,true])await desktopQueue(browser,root,pinned);
    await fileDevices(browser,root);
    await filePagination(browser,root);
    for(const width of [1360,390])await fileStart(browser,root,width);
    await narrow(browser,root);
    await queuedFirst(browser,root,classic);
    await actorChange(browser,root);
    await copyHandoff();
    await conversation(browser,root,1360);
    await conversation(browser,root,390);
    await uncertain(browser,root,classic);
    await addresses(browser,root,classic);
    await separateWindow(browser,root);
    await pluginHandoff(browser,root,classic);
    await remoteChecks();
    await permissions(browser,root);
    await team();
    await html();
    await legacy();
    await readingTip(browser,root);
    await touchHandoff(browser,root);
    await startupFailures();
    for(const wrong of [false,true])await rtcRealm(browser,root,classic,wrong);
    for(const type of ['wasm','js'])await fallback(browser,root,classic,type);
  } finally {await browser?.close();server.close();old.close()}
}
main().catch(e=>{console.error(e);process.exitCode=1});
