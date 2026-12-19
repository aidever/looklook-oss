// Run after npm run build, with Playwright available. No login or live API calls.
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require('playwright');
const root = path.resolve(__dirname, '..',process.env.CHAT_BUILD || 'static');
const server = require('node:http').createServer((req,res)=>{
  const p = new URL(req.url,'http://127.0.0.1').pathname;
  if (/^\/assets\/[\w.-]+$/.test(p) || p.startsWith('/t/')) {
    res.setHeader('Content-Type',p.endsWith('.css')?'text/css':p.endsWith('.js')?'text/javascript':'text/html');
    require('node:fs').createReadStream(path.join(root,p.startsWith('/t/')?'index.html':p)).pipe(res);
  } else res.writeHead(204).end();
});
const shots = process.env.CHAT_SHOTS;
const log = (...args) => { if (process.env.DEBUG_CHAT) console.log(...args) };
const input = '.chat-input-box > textarea';
const send = '.chat-send:not(.chat-stop)';
const stop = '.chat-stop';
const settle = page => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));

async function session(browser, { width, height = 800, agent = 'codex', locale = 'zh-CN', phase = 'running', count = 51, touch = width < 800 }) {
  const page = await browser.newPage({ viewport: { width, height }, isMobile: touch, hasTouch: touch, locale, deviceScaleFactor: touch ? 2 : 1 });
  page.setDefaultTimeout(15000);
  const errors = [], requests = [];
  page.on('pageerror', e => {errors.push(e.message); log(e.stack)});
  page.on('console', e => {if (e.type() === 'error') log(e.text().slice(0,400))});
  const id = 'x4sytest';
  const workdir = '/workspace/demo-project';
  const inst = { id, launch:agent, running:true, chat_ui:true, name:'添加开发机资源监控', title:'添加开发机资源监控', workdir };
  const status = { agent, phase, session_id:'mobile-test', cwd:workdir, model:'gpt-6.3-astra', actual_model:'gpt-6.3-astra', effort:'xhigh', mode:agent==='codex'?'workspaceWrite':'default', caps:{sdk:true}, context:46000 };
  const items = [
    { k:'user', key:'first', text:'检查移动会话页面，以及已有功能的显示。' },
    { k:'assistant', key:'work', blocks:[
      {t:'tool_use', id:'a',name:'Bash',input:{command:'pwd; ls -la /tmp/watch/monitoring/page'}},
      {t:'tool_use', id:'b',name:'Agent',input:{description:'mobile_review'}},
    ]},
    { k:'user',key:'follow',text:'检查一下移动端输入框，记得测试极端输入情况。' },
  ];
  const snapshot = { status, items, start:0, total:items.length };
  await page.addInitScript(snapshot => {
    window.WebSocket = undefined;
    window.EventSource = class extends EventTarget {
      constructor(url) {
        super();
        this.readyState=1;
        if (url.includes('/chat/events')) {
          window.chatState = snapshot;
          window.refreshChat = (patch={},extra={}) => {
            Object.assign(snapshot.status,patch);
            Object.assign(snapshot,extra);
            this.dispatchEvent(new MessageEvent('snapshot',{data:JSON.stringify(snapshot)}));
          };
          queueMicrotask(() => window.refreshChat());
        }
      }
      close() { this.readyState=2 }
    };
  }, snapshot);
  await page.route('**/*', route => {
    const r = route.request(), url = new URL(r.url()), p = url.pathname;
    if (url.hostname !== '127.0.0.1') return route.abort();
    if (!p.startsWith('/api/')) return route.continue();
    if (process.env.DEBUG_API) log(r.method(),p);
    if (r.method() === 'POST') requests.push({ path:p, body:r.postData() });
    if (p.includes('/assistant/of/')) return route.fulfill({status:204});
    const json =
      p === '/api/tips' ? {seen:['sess.chat_term2']} :
      p.endsWith('/uploads') ? {id:'up'+requests.length,path:'/tmp/file-'+requests.length+'.txt'} :
      p.startsWith('/api/uploads/') ? {received:3} :
      p === '/api/status' ? { access:'local', account:{allowed:true,logged_in:false}, capabilities:{os:'linux'}, settings:{theme:'light'}, plugins:[], instances:[inst] } :
      p === '/api/pets/version' ? { version:'1' } :
      p === '/api/me' ? {solo:true} :
      p === '/api/instances' ? [inst] :
      p === '/api/instances/'+id ? inst :
      p.endsWith('/chat') ? snapshot :
      p.endsWith('/chat/artifacts') ? {items:Array.from({length:count},(_,n)=>({path:'demo-'+n+'.png'}))} :
      p.endsWith('/chat/models') ? {options:[{value:status.model,label:'GPT-6.3-Astra',default_effort:'xhigh'}]} :
      p.endsWith('/chat/usage') ? {context:46000,window:100000} :
      {items:[]};
    return route.fulfill({ json });
  });
  try {
    await page.goto('http://127.0.0.1:'+server.address().port+'/t/'+id, {waitUntil:'domcontentloaded',timeout:45000});
    await page.waitForSelector(input+':enabled');
    await settle(page);
  } catch (e) {
    console.log((await page.locator('body').innerText()).slice(0,800),errors);
    throw e;
  }
  const shot = async name => {
    if (shots) await page.screenshot({path:path.join(shots,name+'.png'),animations:'disabled'});
  };
  return { page, shot, requests, errors };
}
const selector = '.chat-input-tools, .chat-input-context, .chat-ways';
async function checkFit(page, { running = true, typing = false, mobile = true } = {}) {
  await settle(page);
  const failures = await page.evaluate(({selector,mobile})=>{
    const problems = [];
    const visible = el => el.getBoundingClientRect().width > 0;
    const controls = [...document.querySelectorAll('.chat-input-tools button')].filter(visible);
    for (const el of document.querySelectorAll(selector)) if (el.scrollWidth > el.clientWidth + 1)
      problems.push([el.className, 'horizontal overflow', el.scrollWidth, el.clientWidth]);
    for (const el of controls) {
      const r = el.getBoundingClientRect(), hit = document.elementFromPoint(r.x + r.width/2, r.y + r.height/2);
      if (!el.contains(hit) || r.top < 0 || r.right > innerWidth + 1 || r.bottom > visualViewport.height + visualViewport.offsetTop + 1)
        problems.push([el.className,'obstructed',r.toJSON(),hit?.className]);
      if (mobile && r.height < 43) problems.push([el.className,'too short',r.height]);
      if (mobile && el.matches('.chat-send') && Math.abs(r.width-r.height)>1) problems.push(['distorted action',r.toJSON()]);
      if (el.matches('.chat-model-btn') && el.querySelector('.ellipsis').clientWidth<30) problems.push(['model collapsed',r.toJSON()]);
    }
    return problems;
  },{selector,mobile});
  assert.deepEqual(failures,[]);
  assert.equal(await page.locator(stop).isVisible(),running);
  assert.equal(await page.locator(send).isVisible(),!running || typing);
}

async function viewport(page,height,offsetTop=0) {
  await page.evaluate(({height,offsetTop})=>{
    for (const [key,value] of Object.entries({height,offsetTop})) {
      if (height == null) delete visualViewport[key]; else Object.defineProperty(visualViewport,key,{configurable:true,value});
    }
    visualViewport.dispatchEvent(new Event('resize'));
  },{height,offsetTop});
  await settle(page);
}

async function composition(page) {
  await page.locator(input).evaluate(el=>{
    el.focus();
    const enter = opts => el.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,cancelable:true,key:'Enter',...opts}));
    el.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));
    enter({isComposing:true}); enter({ctrlKey:true,keyCode:229});
    el.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:'输入'}));
    enter({});
  });
  await settle(page);
}

async function checkQuotaConsent(browser) {
  for(const agent of ['codex','claude','agy']) for(const width of [390,1366]) {
    const {page,requests,errors}=await session(browser,{agent,width,phase:'idle'});
    const at=Date.now()+600000;
    await page.evaluate(at=>window.refreshChat({phase:'idle',limit:{resume_at:at,guess:true,operation:'test-operation',authorized:false}}),at);
    const banner=page.locator('.chat-limit-dock').last();
    await banner.waitFor({state:'visible'});
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/resume-once')||r.path.endsWith('/chat/usage')).length,0);
    const button=banner.locator('.chat-limit-dock-acts button').first();
    await Promise.all([
      page.waitForRequest(r => r.method() === 'POST' && new URL(r.url()).pathname.endsWith('/chat/resume-once')),
      button.click({timeout:6000})
    ]);
    const sent=requests.filter(r=>r.path.endsWith('/chat/resume-once'));
    assert.equal(sent.length,1);
    assert.deepEqual(JSON.parse(sent[0].body),{at,operation:'test-operation'});
    assert.deepEqual(errors,[]);
    console.log(agent,width,'ok');
    await page.close();
  }
}

async function run(browser) {
  await checkQuotaConsent(browser);
  if (process.env.QUOTA_ONLY) return;
  const {page,shot,requests,errors} = await session(browser,{width:390});
  const area = page.locator(input);
  const sent = () => requests.filter(r=>r.path.endsWith('/chat/input'));
  for (const width of [390,430,360,320]) {
    await page.setViewportSize({width,height:800});
    await checkFit(page,{workspace:true});
    await shot('mobile-'+width);
    await area.fill('继续检查移动端');
    await checkFit(page,{typing:true,workspace:true});
    await page.evaluate(()=>window.refreshChat({phase:'idle'}));
    await checkFit(page,{running:false,typing:true,workspace:true});
    await area.fill('');
    await checkFit(page,{running:false,workspace:true});
    await page.evaluate(()=>window.refreshChat({phase:'running'}));
  }
  log('widths ok');
  for (const [i,expected] of [[1,'@'],[2,'$'],[3,null]]) {
    await page.locator('.chat-add-btn').tap();
    await page.locator('.chat-add-menu button').nth(i).tap();
    if (expected) {
      assert.equal(await area.inputValue(),expected);
      await area.fill('');
    } else {
      await page.waitForSelector('.chat-inputs');
      await page.keyboard.press('Escape');
    }
    await settle(page);
  }
  log('add menu ok');
  for (const selector of ['.chat-chip-mode','.chat-model-btn']) {
    await page.locator(selector).tap();
    await page.waitForSelector('.chat-pop');
    await page.keyboard.press('Escape');
    await settle(page);
  }
  await area.fill('移动输入法');
  await composition(page);
  await page.keyboard.press('Enter');
  assert.equal(await area.inputValue(),'移动输入法\n');
  await area.fill('');
  assert.equal(requests.filter(r=>r.path.endsWith('/chat/interrupt')).length,0,'dismissing a menu must not stop the turn');
  log('IME ok');

  const long = '多行粘贴🧑‍💻中文\n' + 'https://example.invalid/' + 'x'.repeat(10000) + '\n' + '测试消息😃abc'.repeat(400) + '\n' + '粘贴后的光标位置。\n'.repeat(160) + '最后一行';
  await page.context().grantPermissions(['clipboard-read','clipboard-write']);
  await page.evaluate(value=>navigator.clipboard.writeText(value),long);
  await page.keyboard.press('Control+v');
  await page.waitForFunction(length=>document.querySelector('.chat-input-box > textarea').value.length === length,long.length);
  await settle(page);
  const [h,delta] = await area.evaluate(el=>[el.clientHeight,el.scrollHeight-el.clientHeight-el.scrollTop]);
  assert.ok(h<=160 && Math.abs(delta)<2,'pasted text must scroll to its end');
  await page.keyboard.press('ArrowUp');
  const cursor = await area.evaluate(el=>el.selectionStart);
  await page.keyboard.insertText('改');
  assert.equal((await area.inputValue())[cursor],'改');
  assert.ok(await area.evaluate(el=>el.scrollTop>0),'editing in the middle must not jump to top');
  log('paste ok');
  await page.locator('.chat-add-btn').tap();
  const chooser = page.waitForEvent('filechooser');
  await page.locator('.chat-add-menu button').first().tap();
  await (await chooser).setFiles(Array.from({length:10},(_,i)=>({name:'文档-'+i+'-report'.repeat(18)+'.txt',mimeType:'text/plain',buffer:Buffer.from('foo')})));
  await page.waitForFunction(()=>document.querySelectorAll('.chat-file[data-state="ok"]').length===10);
  await page.evaluate(()=>{
    for(let i=0;i<5;i++)dispatchEvent(new CustomEvent('ll-chat-quote:x4sytest',{detail:{quote:'引文'.repeat(100)+i,note:'注意这里',focus:false}}));
  });
  await checkFit(page,{typing:true,workspace:true});
  await shot('stress-320');
  assert.ok(await page.locator('.chat-files').evaluate(el=>el.scrollWidth>el.clientWidth && el.clientHeight<72));
  await page.locator('.chat-file button').last().tap();
  assert.equal(await page.locator('.chat-file').count(),9);
  log('uploads ok');
  await area.focus();
  await area.evaluate(el=>el.setSelectionRange(el.value.length,el.value.length));
  await page.evaluate(()=>document.documentElement.style.setProperty('--sab','18px'));
  for (const height of [420,335,250]) {
    await viewport(page,height);
    await checkFit(page,{typing:true});
    assert.ok(await area.evaluate(el=>Math.abs(el.scrollHeight-el.clientHeight-el.scrollTop)<2),'keyboard must not cover the caret at the end');
    assert.equal(await page.locator('.term-tabbar').isVisible(),false);
    await shot('keyboard-'+height);
  }
  await page.locator('.chat-add-btn').tap();
  await page.waitForSelector('.chat-add-menu');
  await page.keyboard.press('Escape');
  await viewport(page,null);
  await checkFit(page,{typing:true,workspace:true});
  assert.ok(await page.locator('.term-tabbar').isVisible());
  assert.equal(sent().length,0);
  const draft = await area.inputValue();
  await page.locator(stop).tap();
  await page.waitForFunction(()=>document.querySelector('.chat-stop')?.getAttribute('aria-busy')==='true');
  assert.equal(sent().length,0);
  assert.equal(await area.inputValue(),draft);
  assert.equal(requests.filter(r=>r.path.endsWith('/chat/interrupt')).length,1);
  await page.locator(send).tap();
  await page.waitForFunction(()=>!document.querySelector('.chat-file'));
  assert.equal(sent().length,1);
  const body = JSON.parse(sent()[0].body);
  assert.ok(body.text.includes(draft) && body.text.includes('注意这里') && body.text.includes('file-'));
  assert.deepEqual(errors,[]);
  await page.close();
  console.log('PASS mobile widths, controls, IME, long paste, quotes, uploads, keyboard, stop/send');

  for (const agent of ['codex','claude','agy']) {
    const s = await session(browser,{width:320,locale:'en-US',agent,count:12345});
    log('checking',agent);
    await s.page.locator(input).fill('英文 & 中文 Mixed input');
    await checkFit(s.page,{typing:true,workspace:agent==='codex'});
    await s.shot('en-'+agent);
    await s.page.evaluate(()=>window.refreshChat({actual_model:'a'.repeat(200),context:100000,fast:true}));
    await checkFit(s.page,{typing:true});
    if (agent==='claude') assert.ok(await s.page.locator('.chat-ways .chat-now-btn').isVisible());
    assert.deepEqual(s.errors,[]);
    await s.page.close();
  }
  console.log('PASS English long counts and model, Codex/Claude/Antigravity');
  const desktop=await session(browser,{width:1280});
  await checkFit(desktop.page,{workspace:true,mobile:false});
  await desktop.page.locator(input).fill('输入法');
  await composition(desktop.page);
  assert.equal(desktop.requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
  await checkFit(desktop.page,{typing:true,mobile:false});
  await desktop.shot('desktop');
  const filePicker = desktop.page.locator('.chat-input-box input[type=file]');
  await filePicker.setInputFiles(Array.from({length:8},(_,i)=>({name:'report-'+i+'-test'.repeat(19)+'.txt',mimeType:'text/plain',buffer:Buffer.from('foo')})));
  await desktop.page.waitForFunction(()=>document.querySelectorAll('.chat-file[data-state="ok"]').length===8);
  assert.ok(await desktop.page.locator('.chat-files').evaluate(el=>el.clientHeight > 80 && el.scrollWidth===el.clientWidth),'wide layouts should still wrap attachments');
  await desktop.page.locator('.chat-tab').evaluate(el=>el.style.width='360px');
  await checkFit(desktop.page,{typing:true,workspace:true});
  assert.deepEqual(desktop.errors,[]);
  await desktop.page.close();
  console.log('PASS desktop and narrow column');
}
(async () => {
  const browser=await chromium.launch({headless:true,executablePath:process.env.CHROMIUM_PATH,args:['--disable-dev-shm-usage','--no-sandbox']});
  try {await new Promise(done=>server.listen(0,'127.0.0.1',done)); await run(browser)} finally {server.close(); await browser.close()}
})().catch(e=>{console.error(e); process.exitCode=1});
