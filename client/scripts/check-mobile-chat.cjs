// Run after npm run build, with Playwright available. No login or live API calls.
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require('playwright');
const root = path.resolve(__dirname, '..',process.env.CHAT_BUILD || 'static');
const server = require('node:http').createServer((req,res)=>{
  const p = new URL(req.url,'http://127.0.0.1').pathname;
  const appPage = /^\/[st]\//.test(p) || p === '/new' || p === '/settings';
  if (/^\/assets\/[\w.-]+$/.test(p) || appPage) {
    res.setHeader('Content-Type',p.endsWith('.css')?'text/css':p.endsWith('.js')?'text/javascript':'text/html');
    require('node:fs').createReadStream(path.join(root,appPage?'index.html':p)).pipe(res);
  } else res.writeHead(204).end();
});
const shots = process.env.CHAT_SHOTS;
const log = (...args) => { if (process.env.DEBUG_CHAT) console.log(...args) };
const input = '.chat-input-box > textarea';
const send = '.chat-send:not(.chat-stop)';
const stop = '.chat-stop';
const settle = page => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));

async function session(browser, { settings, menuFiles = false, modelOptions, desktopApp = false, translation, code = '', route = 't', width, height = 800, agent = 'codex', locale = 'zh-CN', phase = 'running', draft = false, sidebar = false, collaboration = false, unbound = false, routing = false, focus = false, count = 51, touch = width < 800 }) {
  const page = await browser.newPage({ viewport: { width, height }, isMobile: touch, hasTouch: touch, locale, deviceScaleFactor: touch ? 2 : 1 });
  if (desktopApp) await page.addInitScript(() => { window.__LOOKLOOK_DESKTOP__ = true; });
  page.setDefaultTimeout(15000);
  const errors = [], requests = [];
  page.on('pageerror', e => {errors.push(e.message); log(e.stack)});
  page.on('console', e => {if (e.type() === 'error') log(e.text().slice(0,400))});
  const id = 'x4sytest';
  const workdir = '/workspace/demo-project';
  const inst = { id, super_session:collaboration, launch:agent, running:true, chat_ui:true, name:'添加开发机资源监控', title:'添加开发机资源监控', workdir };
  const instances = focus ? [
    { ...inst, chat:{board:'attn',pending:'question',attn:{kind:'question',detail:'选哪个颜色？',pending_id:'p1',question:'选哪个颜色？',options:['蓝色','黄色']}},focus:{id:'question'} },
    { ...inst,id:'result',name:'导出报表',workdir:'/second',chat:{board:'ended',turn:{summary:'文件已导出'}},focus:{id:'done'} },
    { ...inst,id:'running',name:'读取文件',workdir:'/third',chat:{board:'working',phase:'running'} },
  ] : draft ? [inst, {...inst,id:'other',workdir:'/workspace/other-project'}] : [inst];
  const status = { agent, phase, session_id:unbound ? null : 'mobile-test', cwd:workdir, model:modelOptions?.[0].value ?? 'gpt-6.3-astra', actual_model:modelOptions?.[0].value ?? 'gpt-6.3-astra', effort:'xhigh', mode:agent==='codex'?'workspaceWrite':'default', caps:{sdk:true,route_selection:routing}, context:46000 };
  const items = [
    { k:'user', key:'first', text:'检查移动会话页面，以及已有功能的显示。' },
    { k:'assistant', key:'work', blocks:[
      {t:'tool_use', id:'a',name:'Bash',input:{command:'pwd; ls -la /tmp/watch/monitoring/page'}},
      {t:'tool_use', id:'b',name:'Agent',input:{description:'mobile_review'}},
    ]},
    { k:'user',key:'follow',text:'检查一下移动端输入框，记得测试极端输入情况。' },
  ];
  if (translation) items.push({k:'assistant',key:'answer',blocks:[{t:'text',text:'Start. Retry three times.' + code}]});
  const snapshot = { status, items, start:0, total:items.length };
  await page.addInitScript(({snapshot,inst,draft,instances,sidebar}) => {
    if (draft) localStorage.setItem('looklook.last-launch',JSON.stringify({launch:inst.launch,term:false}));
    window.WebSocket = undefined;
    window.EventSource = class extends EventTarget {
      constructor(url) {
        super();
        this.readyState=1;
        if (url.includes('/chat/super/events')) {
          queueMicrotask(()=>this.onmessage?.({data:JSON.stringify({session:snapshot.status.session_id,slots:2,ceiling:0,paused:false,unresolved:[{task_id:'old',agent:'codex',workspace:'/demo'}],engines:[{engine:'codex',name:'Team',origin:'https://provider.test',enabled:false,revision:'v1'},{engine:'agy',name:'Work',enabled:true,revision:'v2'}],tasks:[
            {task_id:'one',agent:'codex',objective:'验证文件',status:'queued',criteria:'保留现有文件',after:['two'],wait_reason:'prerequisite',access:'review'},
            {task_id:'two',agent:'agy',objective:'核对差异',status:'running',worker:'worker1'},
          ]})}));
        }
        if (sidebar && url.includes('/history/folders/events')) {
          const conv = {id:'past',agent:inst.launch,workdir:inst.workdir,title:'历史会话',updated_at:new Date().toISOString()};
          const data = {persistent:true,items:[{workdir:inst.workdir,total:1,items:[conv]}]};
          queueMicrotask(() => this.dispatchEvent(new MessageEvent('snapshot',{data:JSON.stringify({data})})));
        }
        if (url.includes('/instances/events')) {
          queueMicrotask(() => this.dispatchEvent(new MessageEvent('snapshot',{data:JSON.stringify({data:{items:instances}})})));
        }
        if (url.includes('/chat/events')) {
          window.chatState = snapshot;
          window.disconnectChat = () => this.onerror?.(new Event('error'));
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
  }, {snapshot,inst,draft,instances,sidebar});
  await page.route('**/*', route => {
    const r = route.request(), url = new URL(r.url()), p = url.pathname;
    if (url.hostname !== '127.0.0.1') return route.abort();
    if (!p.startsWith('/api/')) return route.continue();
    if (process.env.DEBUG_API) log(r.method(),p);
    if (r.method() === 'POST') requests.push({ path:p, body:r.postData() });
    if (p === '/api/instances/' + id + '/fs') {
      if (menuFiles) return route.fulfill({json:{path:workdir,os:'linux',home:'/work',parent:'/workspace',
        entries:['A.md','B.md'].map(name=>({name,is_dir:false,size:4}))}});
      const path = url.searchParams.get('path') || '/work';
      const name = path === '/work' ? 'parent' : path === '/work/parent' ? 'child' : 'demo.md';
      return route.fulfill({ json: { path, os: 'linux', home: '/work', parent: path.slice(0, path.lastIndexOf('/')),
        entries: [{ name, is_dir: name !== 'demo.md', size: 4 }] } });
    }
    if (p.endsWith('/chat/branch') && url.searchParams.has('key')) {
      return route.fulfill({json:{preview:{version:'range1',first:'原始问题',count:2,partial:true,native:false}}});
    }
    if (p.endsWith('/chat/branch') && r.method()==='POST') {
      const next = {...inst,id:'copyabcd',branch:true,super_session:false};
      instances.push(next);
      return route.fulfill({json:next});
    }
    if (p === '/api/instances/copyabcd') return route.fulfill({json:instances.find(i=>i.id==='copyabcd')});
    if (p.endsWith('/copyabcd/chat/branch')) return route.fulfill({json:{name:'source',from:id,messages:[{role:'user',text:'分支快照'}]}});
    if (p.includes('/assistant/of/')) return route.fulfill({status:204});
    const json =
      p === '/api/usage-stats' ? usageFixture() :
      p === '/api/bridge/meta' ? {profiles:{},origins:[],keys:[],sessions:[]} :
      translation && p.endsWith('/translator/session/'+id) ? {enabled:true,user_lang:'zh-CN',pinned_lang:'en',display_mode:translation} :
      translation && p.endsWith('/translator/blocks') ? {results:r.postDataJSON().items.map(item=>({...item,text:'开始。重试三次。' + code}))} :
      p.endsWith('/chat/commands') || p.endsWith('/draft/commands') ? {
        items:[{name:agent==='codex'?'$pdf':'/pdf',source:agent==='codex'?'codex_user':'user_skill',description:'Read documents'}]
      } :
      (sidebar || draft) && p === '/api/projects' ? {items:[{id:'demo',workdir}]} :
      p === '/api/draft/models' ? {options:modelOptions ?? [{value:'alt',label:'Alternate model'}]} :
      p === '/api/draft/launch' ? {last:{launch:agent,term:false}} :
      p === '/api/skills' ? {items:[{name:'pdf',source:'user',tools:[agent]}]} :
      p === '/api/tips' ? {seen:['sess.chat_term2']} :
      p.endsWith('/uploads') ? {id:'up'+requests.length,path:'/tmp/file-'+requests.length+'.txt'} :
      p.startsWith('/api/uploads/') ? {received:3} :
      p === '/api/status' ? { quick_workdir:'/workspace/quick-chats/personal',access:'local', account:{allowed:true,logged_in:false,server:'https://example.test'}, capabilities:{os:'linux',persistent:draft || sidebar}, settings:{theme:'light'}, plugins:[], instances:[inst] } :
      p === '/api/pets/version' ? { version:'1' } :
      p === '/api/me' ? {solo:true} :
      p === '/api/instances' ? {items:instances} :
      p === '/api/tools' ? {tools:{codex:true,claude:true,agy:true}} :
      p === '/api/instances/'+id ? inst :
      p.endsWith('/chat') ? snapshot :
      p.endsWith('/chat/artifacts') ? {items:Array.from({length:count},(_,n)=>({path:'demo-'+n+'.png'}))} :
      routing && p.endsWith('-profiles') ? {default:'a',model_proxy:true,profiles:[
        {id:'a',name:'Alpha',base_url:'https://alpha.test',kind:'api',proxy:{enabled:true},key_set:true},
        {id:'b',name:'Beta',base_url:'https://beta.test',route_revision:'beta-v1',kind:'api',proxy:{enabled:true},key_set:true},
      ]} :
      p.endsWith('/chat/models') ? {provider:routing?{name:'Alpha'}:null,options:modelOptions ?? [{value:status.model,label:'GPT-6.3-Astra',default_effort:'xhigh'}]} :
      p.endsWith('/chat/swarm-board') ? {members:[{name:'Scout'}],posts:[{seq:1,agent:'Scout',text:'Board ready'}]} :
      p.endsWith('/chat/usage') ? {context:46000,window:100000} :
      {items:[]};
    return route.fulfill({ json });
  });
  try {
    await page.goto('http://127.0.0.1:'+server.address().port+(settings?'/settings#'+settings:draft?'/new':'/'+route+'/'+id), {waitUntil:'domcontentloaded',timeout:45000});
    await page.waitForSelector(settings ? '.agent-tab' : draft ? '.draft-input' : input+':enabled');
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
    if (mobile) {
      const tools = document.querySelector('.chat-input-tools').getBoundingClientRect();
      const action = controls.find(el => el.matches('.chat-send:not(.chat-stop)'))?.getBoundingClientRect();
      if (action && (Math.abs(action.right - tools.right) > 1 || Math.abs(action.top - tools.top) > 1))
        problems.push(['send wrapped or displaced', action.toJSON(), tools.toJSON()]);
      const list = document.querySelector('.chat-list').getBoundingClientRect();
      for (const el of document.querySelectorAll('.chat-main > :is(.ct-rules, .chat-side-toggle)'))
        if (el.getBoundingClientRect().bottom > list.top) problems.push(['overlaps messages', el.className]);
    }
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
    await page.evaluate(at=>window.refreshChat({phase:'idle',limit:{resume_at:at,guess:true,operation:'test-operation',authorized:true}}),at);
    const banner=page.locator('.chat-limit-dock').last();
    await banner.waitFor({state:'visible'});
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/resume-once')||r.path.endsWith('/chat/usage')).length,0);
    assert.equal(await banner.locator('.chat-limit-cancel').count(),1);
    await page.evaluate(at=>window.refreshChat({phase:'idle',limit:{resume_at:at,guess:true,operation:'test-operation',authorized:false}}),at);
    const button=banner.locator('.chat-limit-dock-acts button').first();
    await Promise.all([
      page.waitForResponse(r => r.request().method() === 'POST' && new URL(r.url()).pathname.endsWith('/chat/resume-once')),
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

async function checkSkillRefs(browser) {
  for (const draft of [false,true]) for (const width of [390,1280]) {
    const agent = width === 390 ? 'claude' : 'codex';
    const {page,requests,errors} = await session(browser,{agent,width,draft,phase:'idle'});
    const field = page.locator(draft ? '.draft-input' : input);
    const token = 'pdf';
    if (!draft) await checkFit(page,{running:false,mobile:width<800});
    await field.fill('请用$pd');
    const option = page.locator('.chat-slash button').filter({hasText:token}).first();
    await option.waitFor({state:'visible'});
    if (width === 390) await option.tap();
    else await field.press('Tab');
    const chip = page.locator('.skill-refs .skill-ref');
    await chip.waitFor();
    if (!draft) await checkFit(page,{running:false,mobile:width<800});
    assert.match(await chip.innerText(),/pdf/);
    assert.equal(await field.inputValue(),'请用');
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    await chip.locator('.skill-change').click();
    const search = page.locator('.skill-picker input');
    await search.fill('documents');
    await page.locator('.skill-picker [role=option]').waitFor();
    await search.press('Escape');
    await chip.locator('button:last-child').click();
    await chip.waitFor({state:'hidden'});
    assert.equal((await field.inputValue()).trim(),'请用');
    if (!draft && width === 1280) {
      await page.evaluate(() => {
        const items = [...window.chatState.items,
          {k:'user',key:'skill',text:'用 $pdf 读文档'},
          {k:'assistant',key:'answer',blocks:[{t:'text',text:'Doubleclick this word'}]}];
        window.refreshChat({}, {items,total:items.length});
      });
      await page.locator('.chat-user .skill-ref').first().waitFor();
      const reply = page.getByText('Doubleclick this word',{exact:true}).first();
      await reply.dblclick({position:{x:16,y:9}});
      await page.locator('.chat-sel-bar button').first().click();
      const note = page.locator('.chat-quote-n');
      await note.fill('前文');
      const cdp = await page.context().newCDPSession(page);
      await cdp.send('Input.imeSetComposition',{text:'pinyin',selectionStart:6,selectionEnd:6});
      await page.keyboard.press('Escape');
      assert.ok(await note.evaluate(el=>document.activeElement===el));
      await cdp.send('Input.imeSetComposition',{text:'',selectionStart:0,selectionEnd:0});
      assert.equal(await note.inputValue(),'前文');
    }
    assert.deepEqual(errors,[]);
    await page.close();
  }
  for (const agent of ['codex','claude','agy']) {
    const {page,requests,errors} = await session(browser,{agent,width:1280,phase:'idle'});
    const area = page.locator(input);
    await area.fill('请读附件');
    await area.evaluate(el=>el.setSelectionRange(1,2));
    await page.locator('.chat-trigger-btn[aria-label="技能"]').click();
    await page.locator('.skill-picker [role=option]').first().click();
    assert.deepEqual(await area.evaluate(el=>[el.value,el.selectionStart,el.selectionEnd]),['请读附件',1,2]);
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/chat/input')), page.locator(send).click()]);
    await page.waitForFunction(()=>!document.querySelector('.skill-change'));
    assert.deepEqual(requests.filter(r=>r.path.endsWith('/chat/input')).map(r=>JSON.parse(r.body).text),
      [agent==='codex'?'$pdf 请读附件':'/pdf 请读附件']);
    await area.fill('/clear');
    await page.locator('.chat-slash button').filter({hasText:'/clear'}).first().click();
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,1);
    assert.deepEqual(errors,[]);
    await page.close();
  }
  {
    const {page,errors} = await session(browser,{agent:'codex',width:390,draft:true});
    const field = page.locator('.draft-input');
    await field.fill('请读$pd');
    await page.locator('.chat-slash button').first().tap();
    await page.locator('.draft-box input[type=file]').setInputFiles({name:'test.txt',mimeType:'text/plain',buffer:Buffer.from('data')});
    await page.locator('.attachment-card').first().waitFor();
    await page.locator('.draft-seg-tools button').filter({hasText:'Claude'}).click();
    await page.locator('.skill-ref[data-invalid=true]').waitFor();
    assert.equal(await field.inputValue(),'请读');
    assert.ok(await page.locator('.draft-go').isDisabled());
    assert.ok(await page.locator('.attachment-card').first().isVisible());
    await page.locator('.draft-seg-tools button').filter({hasText:'Codex'}).click();
    await page.locator('.draft-go:enabled').waitFor();
    assert.equal(await field.inputValue(),'请读');
    assert.deepEqual(errors,[]);
    await page.close();
  }
  {
    const {page,requests,errors} = await session(browser,{agent:'codex',width:1280,phase:'idle'});
    let broken = true, mtime = 1;
    await page.route('**/api/skills?*', r => broken ? r.abort() : r.fulfill({json:{
      items:[{name:'pdf',tools:['codex'],source:'user',path:'/test/pdf',mtime}],
    }}));
    const area = page.locator(input);
    await area.fill('读附件');
    await page.locator('.skill-trigger').click();
    const modal = page.locator('.skill-picker');
    await modal.locator('[role=status] button').waitFor();
    broken = false;
    await modal.locator('[role=status] button').click();
    await modal.locator('[role=option]').click();
    mtime++;
    await page.locator(send).click();
    await page.locator('.skill-ref[data-invalid=true]').waitFor();
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    await page.locator('.skill-change').click();
    await modal.locator('[role=option]').click();
    await page.route('**/chat/input', r=>r.fulfill({json:{delivered:false}}));
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/chat/input')),page.locator(send).click()]);
    await page.locator('.skill-change').waitFor();
    assert.equal(await area.inputValue(),'读附件');
    assert.deepEqual(errors,[]);
    await page.close();
  }
  {
    const {page,errors} = await session(browser,{agent:'codex',width:390,draft:true,phase:'idle'});
    await page.route('**/api/instances',r=>r.request().method()==='POST'
      ? r.fulfill({json:{id:'x4sytest',chat_ui:true,launch:'codex'}}) : r.fallback());
    await page.route('**/chat/input', r=>r.fulfill({json:{delivered:false}}));
    await page.locator('.draft-input').fill('请读文件');
    await page.locator('.draft-box .skill-trigger').tap();
    await page.locator('.skill-picker [role=option]').tap();
    await page.locator('.draft-box input[type=file]').setInputFiles({name:'test.txt',mimeType:'text/plain',buffer:Buffer.from('abc')});
    await page.locator('.attachment-card').first().waitFor();
    const [post] = await Promise.all([page.waitForRequest(r=>r.url().endsWith('/chat/input')),page.locator('.draft-go').tap()]);
    assert.match(post.postDataJSON().text,/^\$pdf 请读文件\n\n\[Attached file:/);
    await page.locator('.chat-first-fail button').last().click();
    await page.locator('.skill-change').waitFor();
    await page.locator('.chat-send:enabled').first().waitFor();
    assert.equal(await page.locator(input).inputValue(),'请读文件');
    assert.ok(await page.locator('.attachment-card').first().isVisible());
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS inline skills in chat and draft, desktop and mobile');
}

async function checkAccountMismatch(browser) {
  for (const width of [390,1280]) {
    const {page,requests,errors} = await session(browser,{width,phase:'idle'});
    await page.locator(input).fill('保留这句话');
    await page.evaluate(()=>window.refreshChat({phase:'detached',reason:'profile_unavailable',error:'ASSISTANT_PROFILE_MISMATCH'}));
    const card = page.locator('.chat-detached');
    await card.waitFor();
    assert.match(await card.innerText(),/请重新选择账号/);
    assert.doesNotMatch(await page.locator('body').innerText(),/LocalError|ASSISTANT_PROFILE_MISMATCH|Codex 没能启动/);
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/chat/relaunch')),card.locator('button').click()]);
    await page.evaluate(()=>window.refreshChat({phase:'idle',reason:null,error:null}));
    await page.waitForSelector(input+':enabled');
    assert.equal(await page.locator(input).inputValue(),'保留这句话');
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/relaunch')).length,1);
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS account mismatch, retry and preserved draft');
}

async function checkTools(browser) {
  for (const width of [390, 1280]) {
    const {page, errors, requests, shot} = await session(browser, {width, phase:'idle'});
    const drawer = page.locator('.drawer:has(.ct)');
    const label = name => drawer.getByRole('button',{name, exact:true});
    const editor = page.locator(input);
    const plugin = { id:'figma@demo', name:'Figma', market:'demo', description:'读取设计稿', enabled:true };
    let catalogs = 0, installed = false, authorized = false;
    await page.route('**/chat/plugins*', route => {
      const r = route.request();
      if (r.method()==='POST') {
        assert.equal(r.postDataJSON().op,'install');
        installed = true;
        return route.fulfill({json:{ok:true,result:{appsNeedingAuth:[{id:'app',name:'Design',installUrl:'https://example.org/authorize'}]}}});
      }
      const local = new URL(r.url()).searchParams.get('installed_only') === 'true';
      if (!local && ++catalogs === 1) return route.fulfill({status:503,json:{code:'CODEX_APP_SERVER'}});
      return route.fulfill({json:{installed:installed?[plugin]:[],available:local||installed?[]:[plugin]}});
    });
    await page.route('**/chat/codex-apps*', route => {
      const q = new URL(route.request().url()).searchParams;
      assert.equal(q.get('plugin'),'figma@demo');
      assert.equal(q.get('refresh'),String(authorized));
      return route.fulfill({json:{items:[{id:'app',name:'Design',accessible:authorized}]}});
    });
    await page.route('**/chat/codex-skills', route => route.fulfill({json:{items:[{name:'review',path:'/project/SKILL.md',enabled:true,scope:'repo'}]}}));
    await page.route('**/chat/codex-mcp', route => route.fulfill({json:{items:[{name:'Looklook',tools:1,tool_names:['read_sessions'],status:null}]}}));
    await editor.fill('原草稿');
    if (width < 600) {
      await page.locator('.chat-add-btn').tap();
      await page.locator('.chat-add-menu').getByText('工具',{exact:true}).tap();
    } else await page.locator('.ct-open').click();
    await drawer.getByText('Looklook',{exact:true}).waitFor();
    await shot('tools-'+width);
    assert.equal(catalogs,0);
    assert.ok(await drawer.locator('.drawer-body').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await drawer.getByText('已列出工具',{exact:true}).waitFor();
    await drawer.getByText('Looklook',{exact:true}).click();
    await drawer.locator('summary').click();
    await drawer.getByText('read_sessions',{exact:true}).waitFor();
    await label('返回').click();
    await label('可安装').click();
    await label('重试').click();
    await drawer.getByText('Figma',{exact:true}).click();
    assert.equal(installed,false);
    await label('确认安装').click();
    await drawer.locator('a[href="https://example.org/authorize"]').waitFor();
    await shot('plugin-grant-'+width);
    assert.equal(await label('在对话中使用').isDisabled(),true);
    authorized = true;
    await label('检查连接').click();
    await label('在对话中使用').click();
    await drawer.waitFor({state:'detached'});
    assert.ok((await editor.inputValue()).startsWith('原草稿 '));
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    await page.locator('.ct-rules').click();
    await page.locator('textarea.ct-edit').fill('中文回答');
    await page.locator('.modal-actions').getByText('保存',{exact:true}).click();
    await editor.fill('question');
    await Promise.all([page.waitForRequest(r=>r.url().endsWith('/chat/input')), page.locator(send).click()]);
    const payload = JSON.parse(requests.find(r=>r.path.endsWith('/chat/input')).body);
    assert.ok(payload.text.startsWith('question') && payload.text.endsWith('中文回答'));
    await page.evaluate(()=>window.refreshChat({session_id:'second'}));
    await page.locator('.ct-rules:not([data-set])').waitFor();
    await page.evaluate(()=>window.refreshChat({}, {items:[
      {k:'user',key:'x',text:'帮我对照设计稿'},
      {k:'assistant',key:'y',blocks:[{t:'text',text:'请先安装 Figma 插件。'}]},
    ], total:2}));
    await page.getByText('查找 Figma 插件',{exact:true}).click();
    assert.equal(await drawer.getByRole('searchbox').inputValue(), 'Figma');
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS Codex tools, sign-in checks, draft preservation and conversation scope');
}

async function checkSessionFocus(browser) {
  const mobile = await session(browser,{width:390,focus:true});
  await mobile.page.evaluate(() => sessionStorage.setItem('looklook.query', JSON.stringify('另一组搜索条件')));
  await mobile.page.locator('.term-bar').getByRole('button',{name:/1 条待处理/}).click();
  await mobile.page.locator('.sdisc-focus').first().waitFor();
  assert.equal(await mobile.page.locator('.sdisc-focus').count(),1);
  await mobile.shot('focus-mobile');
  await mobile.page.locator('.sdisc-focus:visible').getByText('回答',{exact:true}).click();
  await Promise.all([mobile.page.waitForResponse(r=>r.url().endsWith('/chat/permission')), mobile.page.getByText('蓝色',{exact:true}).click()]);
  assert.equal(await mobile.page.evaluate(() => JSON.parse(sessionStorage.getItem('looklook.query'))),'另一组搜索条件');
  const reply = JSON.parse(mobile.requests.find(r=>r.path.endsWith('/chat/permission')).body);
  assert.deepEqual(reply,{id:'p1',decision:'answer',answers:{'选哪个颜色？':'蓝色'}});
  assert.deepEqual(mobile.errors,[]);
  await mobile.page.close();
  const {page,errors,requests,shot} = await session(browser,{width:1280,draft:true,focus:true});
  const shelf = page.locator('.sdisc-focus');
  assert.equal(await shelf.count(),0);
  const list = page.locator('.slist:visible');
  await list.locator('.slist-search input').fill('不相关的项目');
  await list.locator('.sdisc-overview [data-kind="results"]').click();
  await shelf.getByText('文件已导出').waitFor();
  await page.keyboard.press('Escape');
  await list.locator('.sdisc-overview [data-kind="waiting"]').click();
  assert.equal(await list.locator('.slist-search input').inputValue(),'不相关的项目');
  await shelf.getByText('选哪个颜色？',{exact:false}).waitFor();
  await shot('focus-desktop');
  assert.equal(await shelf.getByText('已看',{exact:true}).count(),0);
  await Promise.all([page.waitForResponse(r => r.url().endsWith('/focus')),shelf.getByText('30 分钟后提醒').click()]);
  const results = shelf.getByText('未读结果',{exact:false});
  if (await results.getAttribute('aria-expanded') !== 'true') await results.click();
  await shelf.getByText('文件已导出').waitFor();
  await Promise.all([page.waitForResponse(r => r.url().endsWith('/focus')),shelf.getByText('已看',{exact:true}).click()]);
  const sent = requests.filter(r=>r.path.endsWith('/focus')).map(r=>JSON.parse(r.body));
  assert.deepEqual(sent,[{id:'question',action:'later'},{id:'done',action:'seen'}]);
  await shelf.getByText('进行中',{exact:false}).click();
  await shelf.getByText('读取文件',{exact:true}).waitFor();
  assert.deepEqual(errors,[]);
  await page.close();
  console.log('PASS session focus, reminders and results');
}

async function checkDraftTab(browser) {
  const {page,errors} = await session(browser,{width:1280,draft:true});
  const field = page.locator('.draft-input');
  const tab = page.locator('.stab-draft [role=tab]');
  const leave = async () => {
    await page.locator('.stab-asst .stab-main').click();
    await field.waitFor({state:'detached'});
  };
  await page.locator('.draft-proj').click();
  await page.locator('.ppick-row[aria-selected=false]').first().click();
  const project = await page.locator('.draft-proj').innerText();
  await field.fill('继续这份草稿');
  await page.locator('.srow:not(.srow-draft) .srow-main:visible').first().click();
  await page.waitForURL('**/s/*');
  assert.equal(await tab.getAttribute('aria-selected'),'false');
  await tab.click();
  assert.equal(await field.inputValue(),'继续这份草稿');
  assert.equal(await page.locator('.draft-proj').innerText(),project);
  await field.fill('');
  await leave();
  assert.equal(await tab.count(),0);
  await page.locator('.stabs-new').click();
  await page.locator('.draft-box input[type=file]').setInputFiles({name:'only.txt',mimeType:'text/plain',buffer:Buffer.from('data')});
  await page.locator('.attachment-card').first().waitFor();
  await leave();
  await page.locator('.stabs-more').click();
  await page.locator('.stabs-row-main').filter({hasText:await tab.innerText()}).click();
  await page.locator('.attachment-card').first().waitFor();
  await leave();
  await page.locator('.stab-draft').hover();
  await page.locator('.stab-draft .stab-x').click();
  assert.equal(await tab.count(),0);
  assert.deepEqual(errors,[]);
  await page.close();
  console.log('PASS desktop draft tab');
}

async function checkNewSessionDraft(browser) {
  for (const width of [390,1280]) {
    const {page,errors} = await session(browser,{width,draft:true});
    const field = page.locator('.draft-input');
    const tool = async label => {
      await page.locator('.draft-seg-tools button').filter({hasText:label}).click();
      await page.locator('.draft-seg-tools button[aria-pressed=true]').filter({hasText:label}).waitFor();
    };
    const name = page.locator('.start-advanced input[maxlength="40"]');
    assert.match(await page.locator('.draft-proj').innerText(),/随手聊/);
    assert.equal(await page.locator('.draft-full').getAttribute('aria-pressed'),'false');
    await field.fill('Codex draft');
    await page.waitForFunction(() => localStorage.getItem('looklook.draft-models')?.includes('Alternate model'));
    const modelPicker = page.locator('.draft-model');
    if (width < 800) await modelPicker.tap();
    else await modelPicker.click();
    await page.locator('.menu-pop-list').getByText('Alternate model',{exact:true}).click();
    await page.keyboard.press('Escape');
    await page.locator('.draft-seg-kind button').last().click();
    await page.locator('.draft-more').click();
    await name.fill('my session');
    await page.locator('.draft-full').click();
    const access = await page.locator('.draft-full').getAttribute('aria-pressed');
    await page.locator('.draft-box input[type=file]').setInputFiles({name:'test.txt',mimeType:'text/plain',buffer:Buffer.from('data')});
    await page.locator('.attachment-card').first().waitFor();
    const switchProject = async () => {
      await page.locator('.draft-proj').click();
      await page.locator('.ppick-row[aria-selected=false]').first().click();
    };
    await switchProject();
    assert.equal(await field.inputValue(),'');
    await field.fill('other draft');
    await switchProject();
    assert.equal(await field.inputValue(),'Codex draft');
    await tool('Claude');
    // First switch into an unused tool carries text and attachments. Later edits stay independent.
    assert.equal(await field.inputValue(),'Codex draft');
    await page.locator('.attachment-card').first().waitFor();
    await field.fill('Claude draft');
    await tool('命令');
    const command = page.locator('.draft-cmd input');
    assert.equal(await command.inputValue(),'');
    await command.fill('echo test');
    await tool('Codex');
    assert.equal(await field.inputValue(),'Codex draft');
    assert.equal(await name.inputValue(),'my session');
    assert.equal(await page.locator('.draft-full').getAttribute('aria-pressed'),access);
    assert.match(await page.locator('.draft-model').innerText(),/Alternate model/);
    assert.equal(await page.locator('.draft-seg-kind button').last().getAttribute('aria-pressed'),'true');
    let fail = true;
    await page.route('**/api/instances',route => {
      if (route.request().method() !== 'POST') return route.fallback();
      const first = route.request().postDataJSON();
      assert.equal(first.quick_chat,true);
      assert.equal(first.workdir,'/workspace/quick-chats/personal');
      return fail ? route.fulfill({status:400,json:{error:'test failure'}})
        : route.fulfill({json:{id:'x4sytest',chat_ui:true}});
    });
    await page.locator('.draft-go').click();
    await page.locator('.draft-go:enabled').waitFor();
    await page.reload();
    await page.locator('.attachment-card').first().waitFor();
    assert.equal(await field.inputValue(),'Codex draft');
    assert.equal(await name.inputValue(),'my session');
    await tool('命令');
    assert.equal(await command.inputValue(),'echo test');
    await tool('Claude');
    assert.equal(await field.inputValue(),'Claude draft');
    await field.fill('');
    await tool('Codex');
    await tool('Claude');
    assert.equal(await field.inputValue(),'');
    await tool('Codex');
    fail = false;
    await page.locator('.draft-go').click();
    await page.waitForFunction(() => {
      const drafts = Object.keys(localStorage).filter(k => k.startsWith('looklook.new-form:')).map(k => JSON.parse(localStorage[k]).text);
      return !drafts.includes('Codex draft') && drafts.includes('other draft') && drafts.includes('echo test');
    });
    assert.deepEqual(errors,[]);
    await page.close();
    console.log('PASS new session drafts',width);
  }
}

async function checkTranslatedQuotes(browser) {
  for (const width of [375, 1280]) {
    const translation = width === 375 ? 'translated' : 'bilingual';
    const {page,requests,errors} = await session(browser,{width,agent:'claude',phase:'idle',translation});
    const reply = page.locator('.chat-reply-end .tr-primary p').last();
    await reply.waitFor();
    const calls = () => requests.filter(r=>r.path.endsWith('/translator/blocks')).length;
    const before = calls();
    await reply.evaluate(el => {
      const node = el.firstChild;
      const start = node.textContent.indexOf('三次');
      window.getSelection().setBaseAndExtent(node,start,node,start+2);
    });
    const badge = page.locator('.chat-sel-bar .quote-scope');
    await badge.waitFor();
    assert.equal(await badge.innerText(),'引用原句');
    assert.equal(await badge.getAttribute('title'),'Retry three times.');
    const bar = page.locator('.chat-sel-bar');
    assert.ok(await bar.evaluate(el=>el.scrollWidth<=el.clientWidth && el.getBoundingClientRect().right<=innerWidth));
    const comment = bar.locator('button').first();
    if (width === 375) await comment.tap();
    else await comment.click();
    await page.locator('.chat-quote-n').fill('改成五次');
    assert.ok((await page.locator('.chat-quote-q').innerText()).includes('三次'));
    const pending = page.waitForRequest(r=>r.url().endsWith('/chat/input'));
    await page.locator(send).click();
    const body = (await pending).postDataJSON();
    assert.equal(body.text,'> Retry three times.\n改成五次');
    assert.deepEqual(body.source_quotes,[[0,1]]);
    assert.equal(calls(),before);
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS translated quote selection, badge and submission on mobile and desktop');
}

async function checkTranslatedCode(browser) {
  const code = '\n\n```\n' + 'long line '.repeat(50) + '\n```';
  for (const width of [375, 1280]) {
    for (const translation of ['translated', 'bilingual']) {
      const {page} = await session(browser, {width, translation, code, agent:'claude', phase:'idle'});
      const block = page.locator('.chat-reply-end .tr-primary pre');
      await block.waitFor();
      assert.equal(await page.locator('.chat-reply-end .tr-original-box').count() > 0, translation === 'bilingual');
      const sizes = await block.evaluate(el => {
        const wrap = el.closest('.tr-wrap');
        el.scrollLeft = el.scrollWidth;
        return {column: wrap.clientWidth, content: wrap.scrollWidth, scroll: el.scrollLeft};
      });
      assert.ok(sizes.content <= sizes.column && sizes.scroll > 0, JSON.stringify({width, translation, sizes}));
      await page.close();
    }
  }
  console.log('PASS translated and bilingual code scrolls inside the reply');
}

async function checkOrbitDock(browser) {
  for (const [width, agent] of [[390, 'codex'], [1360, 'claude'], [360, 'agy']]) {
    const { page, errors, shot, requests } = await session(browser, { width, agent, routing: true });
    const scheme = agent === 'claude' ? 'dark' : 'light';
    await page.emulateMedia({ colorScheme: scheme });
    const press = locator => width < 800 ? locator.tap() : locator.click();
    const toggle = page.locator('.chat-side-toggle');
    const dock = page.locator('.chat-orbit-stage');
    const pin = dock.locator('.chat-orbit-pin');
    const tabs = dock.locator('.chat-orbit-tabs');
    const select = name => press(tabs.getByText(name, { exact: true }));
    try {
      const bar = page.locator(width < 800 ? '.term-tabbar' : '.term-tabs').first();
      await page.locator(input).fill('切换后仍保留');
      await page.locator(input).blur();
      await press(bar.getByRole('tab', { name: '进展' }));
      await page.locator('.session-progress .progress-request').waitFor();
      const theme = await page.locator('.session-progress').evaluate(el => {
        const css = getComputedStyle(el);
        return [css.colorScheme, css.backgroundColor, css.getPropertyValue('--bg').trim(), el.scrollWidth <= el.clientWidth];
      });
      assert.equal(theme[0], scheme);
      assert.equal(theme[1], await page.evaluate(bg => {
        const probe = document.createElement('div');
        probe.style.backgroundColor = bg;
        document.body.append(probe);
        const color = getComputedStyle(probe).backgroundColor;
        probe.remove();
        return color;
      }, theme[2]));
      assert.ok(theme[3]);
      await shot('progress-' + agent);
      await press(bar.getByRole('tab', { name: /对话/ }));
      assert.equal(await page.locator(input).inputValue(), '切换后仍保留');
      await page.locator(input).fill('');
      await page.locator(input).blur();
      await press(toggle);
      await dock.waitFor();
      await dock.evaluate(el => Promise.all(el.getAnimations().map(a => a.finished)));
      await shot('orbit-' + agent);
      assert.ok(await tabs.evaluate(el => el.scrollWidth <= el.clientWidth));
      assert.ok(await tabs.getByText(agent === 'claude' ? '后台任务' : '子代理').isVisible());
      assert.equal(await tabs.getByText('文件与链接').isVisible(), agent === 'codex');
      const settings = dock.locator('.chat-side-tools').getByText('设置');
      await settings.waitFor();
      if (agent !== 'codex') {
        await press(settings);
        assert.equal(await settings.locator('..').getAttribute('aria-current'), 'true');
      }
      await press(dock.locator('.chat-side-switch'));
      await page.locator('.menu-pop-list').waitFor();
      await page.keyboard.press('Escape');
      await page.locator('.menu-pop-list').waitFor({ state: 'hidden' });
      await select('我的消息');
      await dock.getByText('检查移动会话页面', { exact: false }).first().waitFor();
      await press(dock.locator('.chat-side-acct-btn'));
      await tabs.locator('[aria-current=true]').getByText('用量').waitFor();
      await dock.locator('.chat-side-tools').getByText('上下文').waitFor();
      await select('临时问答');
      const draft = dock.locator('textarea');
      await draft.fill('未发出的临时问题');
      await press(pin);
      await press(page.locator(input));
      assert.equal(await pin.getAttribute('aria-pressed'), 'true');
      await press(pin);
      await press(page.locator(input));
      await dock.waitFor({ state: 'hidden' });
      await press(toggle);
      await select('临时问答');
      assert.equal(await draft.inputValue(), '未发出的临时问题');
      await press(pin);
      await press(toggle);
      await dock.waitFor({ state: 'hidden' });
      await press(toggle);
      assert.equal(await pin.getAttribute('aria-pressed'), 'false');
      await press(pin);
      await press(page.locator(input));
      await page.keyboard.press('Escape');
      await dock.waitFor({ state: 'hidden' });
      assert.ok(!requests.some(r => r.path.endsWith('/chat/interrupt')));
      assert.deepEqual(errors, []);
    } finally {
      await page.close();
    }
  }
  console.log('PASS orbit navigation, pin, outside click and draft recovery');
}

async function checkMobileBack(browser) {
  const { page, requests, errors } = await session(browser, { width: 390 });
  const back = () => page.evaluate(() => history.back());
  const area = page.locator(input);
  try {
    await page.locator('.chat-model-btn').tap();
    await page.locator('.chat-pop').waitFor();
    await back();
    await page.locator('.chat-pop').waitFor({ state: 'hidden' });
    await page.locator('.chat-side-toggle').tap();
    await page.locator('.chat-side').waitFor();
    await back();
    await page.locator('.chat-side').waitFor({ state: 'hidden' });
    const tab = name => page.locator('.term-tabbar').getByRole('tab', { name });
    const row = name => page.locator('.fb-row[data-name="' + name + '"] .fb-name');
    await tab('文件').tap();
    await row('parent').tap();
    await row('child').tap();
    await row('demo.md').waitFor();
    await back();
    await row('child').waitFor();
    await back();
    await row('parent').tap();
    await row('child').waitFor();
    await tab('对话').tap();
    await page.waitForFunction(() => !history.state?.llLayer);
    await area.fill('设置下方的草稿');
    await page.evaluate(() => {
      history.pushState({ llDrawer: 1 }, '', '/settings');
      dispatchEvent(new PopStateEvent('popstate'));
    });
    await page.locator('.win-settings .sw-me').tap();
    await page.waitForURL('**/settings#account');
    await back();
    await page.locator('.win-settings .sw-me').waitFor();
    await back();
    await page.waitForURL('**/t/x4sytest');
    assert.equal(await area.inputValue(), '设置下方的草稿');
    await area.fill('立即返回也保留最后几个字');
    await back();
    await page.waitForFunction(() => location.pathname === '/' &&
      JSON.parse(localStorage.getItem('looklook.chat-draft.x4sytest'))?.text === '立即返回也保留最后几个字');
    assert.ok(!requests.some(r => /chat\/(input|interrupt)$/.test(r.path)));
    assert.deepEqual(errors, []);
    console.log('PASS mobile back, settings, draft and no remote actions');
  } finally { await page.close(); }
}

async function checkChatDraftConflict(browser) {
  for (const width of [390, 1280]) {
    const { page, requests, errors } = await session(browser, { width, phase:'idle' });
    const [other] = await Promise.all([page.waitForEvent('popup'),page.evaluate(()=>{ window.open('about:blank'); })]);
    await page.bringToFront();
    const key = 'looklook.chat-draft.x4sytest';
    await page.evaluate(key => {
      const save = Storage.prototype.setItem;
      Storage.prototype.setItem = function (k,v) {
        if (k === key) throw new DOMException('Full', 'QuotaExceededError');
        return save.call(this,k,v);
      };
      window.recover = () => { Storage.prototype.setItem = save; };
    }, key);
    await page.locator(input).fill('本页未保存的修改');
    await page.getByText(/草稿仅保存在当前页面/).waitFor();
    const change = text => other.evaluate(({key,text}) => {
      if (text) localStorage.setItem(key, JSON.stringify({text,at:Date.now()}));
      else localStorage.removeItem(key);
    }, {key,text});
    await change('另一窗口的新版本');
    await page.getByText(/另一窗口更新或清空了草稿/).waitFor();
    await page.evaluate(()=>{ window.recover(); dispatchEvent(new Event('pagehide')); });
    assert.equal(await other.evaluate(k=>JSON.parse(localStorage.getItem(k)).text,key),'另一窗口的新版本');
    assert.equal(await page.locator(input).inputValue(),'本页未保存的修改');
    await page.getByText('查看另一窗口的草稿').click();
    await page.getByText('另一窗口的新版本',{exact:true}).waitFor();
    await page.getByRole('button',{name:'保留本页版本'}).click();
    await change('确认过程中又改了');
    await page.getByRole('dialog').locator('.btn-primary').click();
    await page.getByText('确认过程中又改了',{exact:true}).waitFor();
    await page.getByRole('button',{name:'采用另一窗口版本'}).click();
    await page.getByRole('dialog').locator('.btn-primary').click();
    await page.waitForFunction(sel=>document.querySelector(sel).value==='确认过程中又改了',input);
    await change('');
    await page.getByText(/另一窗口更新或清空了草稿/).waitFor();
    await page.evaluate(()=>dispatchEvent(new Event('pagehide')));
    assert.equal(await other.evaluate(k=>localStorage.getItem(k),key),null);
    assert(!requests.some(x=>x.path.endsWith('/chat/input')));
    assert.deepEqual(errors,[]);
    await page.close();
    console.log('PASS draft conflict, confirmation and clear',width);
  }
}

async function checkSessionBranches(browser) {
  {
    const {page, errors, requests} = await session(browser, {width:390, phase:'idle', collaboration:true, unbound:true});
    await page.locator('.super-progress > button').first().click();
    await page.getByRole('button',{name:'核对任务',exact:true}).click();
    await page.getByRole('dialog').getByText(/此操作不会停止进程/).waitFor();
    await page.keyboard.press('Escape');
    assert(!requests.some(x=>x.path.endsWith('/super/control')));
    await page.getByRole('button',{name:'核对任务',exact:true}).click();
    const sent = page.waitForRequest(r=>r.url().endsWith('/super/control'));
    await page.getByRole('button',{name:'已停止，解除占用'}).click();
    assert.deepEqual((await sent).postDataJSON(),{action:'review_previous',session:'',task:'old',confirmed_stopped:true});
    assert.deepEqual(errors,[]);
    await page.close();
    console.log('PASS unbound workspace review and cancel');
  }
  for (const width of [390,1280]) {
    const {page,errors,requests}=await session(browser,{width,phase:'idle',collaboration:true,translation:'original',agent:'claude'});
    await page.getByText(/超级会话 · 执行/).first().click();
    assert.equal(await page.locator('.chat-view[data-agent-flow]').count(),0);
    await page.locator('.super-task summary').filter({hasText:'验证文件'}).click();
    await page.getByText(/保留现有文件/).waitFor();
    await page.getByText('等待前置任务的结果').waitFor();
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/super/control')),page.getByRole('button',{name:'停止此项'}).click()]);
    const control=requests.find(x=>x.path.endsWith('/super/control'));
    assert.equal(JSON.parse(control.body).task,'one');
    await page.getByRole('button',{name:'子任务用量提醒'}).click();
    await page.getByRole('dialog').locator('input').fill('5000');
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/super/control')),page.getByRole('dialog').locator('.btn-primary').click()]);
    assert.equal(JSON.parse(requests.filter(x=>x.path.endsWith('/super/control')).at(-1).body).ceiling,5000);
    await page.getByText(/其他协作工具/).click();
    await page.getByRole('button',{name:'启用 Codex'}).click();
    await page.getByRole('dialog').getByText(/provider.test/).waitFor();
    assert.equal(requests.filter(x=>x.path.endsWith('/super/control')).length,2);
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/super/control')),page.getByRole('button',{name:'允许本次会话使用'}).click()]);
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/super/control')),page.getByRole('button',{name:'停用 Antigravity'}).click()]);
    const changes = requests.filter(x=>x.path.endsWith('/super/control')).slice(2).map(x=>JSON.parse(x.body));
    assert.deepEqual(changes.map(x=>[x.session,x.action,x.engine,x.revision]),[
      ['mobile-test','enable_engine','codex','v1'],['mobile-test','disable_engine','agy','v2']
    ]);
    await page.getByText(/上次对话有任务待核对/).waitFor();
    await page.getByRole('button',{name:'核对任务',exact:true}).click();
    await page.getByRole('dialog').getByText(/此操作不会停止进程/).waitFor();
    assert.equal(requests.filter(x=>x.path.endsWith('/super/control')).length,4);
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/super/control')),page.getByRole('button',{name:'已停止，解除占用'}).click()]);
    const release = JSON.parse(requests.filter(x=>x.path.endsWith('/super/control')).at(-1).body);
    assert.deepEqual([release.action,release.task,release.confirmed_stopped],['review_previous','old',true]);
    await page.getByRole('button',{name:'关闭详情'}).click();
    if(width<800){
      const bubble=page.locator('.chat-user .chat-bubble').last();
      await bubble.dispatchEvent('touchstart',{touches:[{identifier:0,clientX:30,clientY:70}]});
      await page.getByRole('menuitem',{name:'从这里复制会话'}).click();
    }else{
      await page.locator('.chat-reply-end').last().getByRole('button',{name:'从这里复制会话'}).click();
    }
    await page.getByText('将保留 2 条文字消息').waitFor();
    if (process.env.CHAT_SHOTS) await page.screenshot({path:path.join(shots,'branch-'+width+'.png'),animations:'disabled'});
    await page.getByText(/前文过长/).waitFor();
    const copy = page.getByRole('dialog').getByRole('button',{name:'从这里复制会话',exact:true});
    if (width < 800) {
      await page.evaluate(() => {
        const save = Storage.prototype.setItem;
        Storage.prototype.setItem = function (key, value) {
          if (key === 'looklook.chat-draft.copyabcd') throw new DOMException('Full', 'QuotaExceededError');
          return save.call(this, key, value);
        };
      });
      const attempts = [];
      await page.route('**/x4sytest/chat/branch*', route => {
        const r = route.request();
        if (r.method() === 'GET') return route.fulfill({json:{preview:{version:'range2',first:'刷新后的问题',count:3}}});
        attempts.push(r.postDataJSON());
        if (attempts.length === 1) return route.fulfill({status:409,json:{error:{code:'CHAT_EDIT_STALE'}}});
        if (attempts.length === 2) return route.abort();
        return route.fallback();
      });
      await copy.click();
      await page.getByText('将保留 3 条文字消息').waitFor();
      await page.getByText(/刷新后的问题/).waitFor();
      assert.equal(attempts.length,1);
      await copy.click();
      await page.getByRole('dialog').getByRole('button',{name:'重试'}).click();
      await page.getByText(/草稿仅保存在当前页面/).waitFor();
      assert.equal(attempts.length,3);
      assert.equal(attempts[0].preview,'range1');
      assert.notEqual(attempts[0].operation,attempts[1].operation);
      assert.deepEqual(attempts[1], attempts[2]);
    } else {
      await copy.click();
    }
    await page.waitForURL('**/t/copyabcd');
    if (width < 800) {
      const draft = page.locator(input).last();
      await draft.waitFor();
      assert.equal(await draft.inputValue(),'检查一下移动端输入框，记得测试极端输入情况。');
    }
    await page.locator('.chat-branch-history summary').click({timeout:5000}).catch(async e=>{console.log(width,page.url(),(await page.locator('body').innerText()).slice(0,500),errors);throw e});
    await page.getByText('分支快照',{exact:false}).waitFor();
    const post = requests.filter(x=>x.path.endsWith('/chat/branch'));
    assert.equal(post.length,1);
    assert.equal(JSON.parse(post[0].body).key,width<800?'follow':'answer');
    assert.equal(JSON.parse(post[0].body).preview,width<800?'range2':'range1');
    assert.equal(JSON.parse(post[0].body).edit,width<800);
    assert(!requests.some(x=>x.path.endsWith('/chat/input')));
    assert.deepEqual(errors,[]);
    await page.close();
  }
}

async function checkPlanApproval(browser) {
  for (const width of [390, 1280]) {
    const {page, errors} = await session(browser, {width, agent:'claude', phase:'idle'});
    await page.waitForFunction(()=>window.refreshChat);
    const pending = {kind:'plan', id:4503599627370497, input:{plan:'Only this plan'}};
    await page.evaluate(pending=>window.refreshChat({phase:'approval',pending}),pending);
    const request = page.waitForRequest(r=>r.url().endsWith('/chat/plan'));
    await page.getByRole('button',{name:/批准，使用自动模式/}).click();
    assert.deepEqual((await request).postDataJSON(),{choice:1,pending_id:pending.id});
    assert.deepEqual(errors,[]);
    await page.close();
    console.log('PASS plan identity',width);
  }
}

async function checkRouting(browser) {
  for (const [agent,width] of [['claude',375],['codex',1280]]) {
    const {page,requests,errors} = await session(browser,{width,agent,routing:true});
    const button = page.locator('.chat-input-box .chat-limit-switch');
    const nextRequest = () => page.waitForResponse(r => r.url().endsWith('/chat/switch-profile'));
    await button.filter({hasText:'Alpha'}).click();
    await page.locator('.menu-pop-label').filter({hasText:'Beta'}).first().click();
    await page.getByRole('dialog').getByText(/beta\.test/).waitFor();
    await Promise.all([nextRequest(),page.locator('[role=dialog] .btn-primary').last().click()]);
    await page.evaluate(()=>window.refreshChat({next_profile:'b'}));
    await button.filter({hasText:'Beta'}).click();
    await Promise.all([nextRequest(),page.getByText('撤销下轮切换到 Beta').first().click()]);
    assert.deepEqual(requests.filter(x=>x.path.endsWith('/chat/switch-profile')).map(x=>JSON.parse(x.body)),[
      {profile:'b',continue:false,after_turn:true,route_revision:'beta-v1'},
      {profile:'b',cancel:true},
    ]);
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    assert.deepEqual(errors,[]);
    console.log('PASS',agent,width,'select next provider and cancel without sending');
    await page.close();
  }
}

function usageFixture() {
  const total={requests:20,priced_requests:20,input:300,output:200,cache_read:0,cache_write:0,cost:2,tokens:500};
  const configs=[
    {name:'Alpha',output_tps:5,model_tps:20,model_turns:2,timed_turns:4},
    {name:'Beta',output_tps:10,timed_turns:4},
  ];
  return {
    ready:true,total,days:[],hours:[],session_count:1,projects:[{dir:'/work',...total}],
    models:[{agent:'codex',model:'test',configs,...total}],
    change:{unit:'completed_hours',previous_from:0,previous_until:3600,from:3600,until:7200,hours:1,paired_hours:1,
      tokens:{status:'ready',previous:100,current:150},cost:{status:'partial_pricing'}},
  };
}

async function checkUsage(browser) {
  const {page,errors}=await session(browser,{width:1280,settings:'usage'});
  try {
    const metrics=page.locator('.ux-seg-metric button');
    await metrics.first().waitFor();
    const badge=page.locator('.ux-delta');
    assert.equal(await badge.count(),0);
    await metrics.nth(1).click();
    assert.match(await badge.innerText({timeout:3000}),/↑ 50%/);
    await metrics.last().click();
    assert.equal(await badge.count(),0);
    assert.match(await page.locator('.ux-rank-num').first().innerText(),/500 Token/);
    const speeds=await page.locator('.ux-speed-row .ux-tabular').allInnerTexts();
    assert.deepEqual(speeds.map(parseFloat),[5,10]);
    assert.match(await page.locator('.ux-speed-row').first().innerText(),/20.0.*2\/4/);
    assert.deepEqual(errors,[]);
    console.log('PASS usage comparison, request rows and speed basis');
  } finally { await page.close(); }
}

async function checkBridge(browser) {
  for (const [agent,settings,width] of [['claude','claude-accounts',390],['codex','codex-profiles',1280]]) {
    const {page,errors} = await session(browser,{width,agent,settings});
    let release;
    const pending = new Promise(resolve => { release = resolve; });
    const issued = [];
    try {
      await page.route('**/api/bridge/keys',async route=>{
        issued.push(route.request().postDataJSON().agent);
        await pending;
        await route.fulfill({json:{config:{shell:'demo-'+agent},token:'fixture'}});
      });
      await page.getByRole('button',{name:'新建连接'}).click();
      const submit = page.locator('.bridge-modal-form button[type=submit]');
      await submit.waitFor({timeout:3000});
      const request = page.waitForRequest(r=>r.url().endsWith('/api/bridge/keys'));
      await submit.click();
      await request;
      await page.keyboard.press('Escape');
      assert(await submit.isVisible() && await submit.isDisabled());
      release();
      await page.locator('.bridge-cmd').filter({hasText:'demo-'+agent}).waitFor();
      assert.deepEqual(issued,[agent]);
      const refreshed = page.waitForResponse(r=>r.url().endsWith('/api/bridge/meta'));
      await page.locator('.bridge-issued-modal').getByRole('button',{name:'完成'}).click();
      await refreshed;
      assert.deepEqual(errors,[]);
      console.log('PASS bridge issue, pending Escape and refresh',agent);
    } finally { release(); await page.close(); }
  }
}

async function checkTurnNav(browser) {
  const {page,errors} = await session(browser,{width:1440,height:800,route:'s',phase:'idle'});
  try {
    await page.emulateMedia({reducedMotion:'reduce'});
    const segments = page.locator('.chat-spine-seg');
    await page.evaluate(()=>{
      const items=[
        {k:'user',key:'first-q',text:'第一问'},
        {k:'user',key:'photo',text:'',images:1},
        {k:'user',key:'third-q',text:'第三问'},
        {k:'user',key:'event',text:'<looklook-event type="turn_end">报告完成</looklook-event>'},
        {k:'user',key:'last-q',text:'最后一问'},
      ];
      window.refreshChat({},{items,total:items.length});
    });
    await page.locator('.chat-user[data-key=last-q]').waitFor();
    await settle(page);
    assert.equal(await segments.count(),4);
    assert.match(await segments.nth(2).getAttribute('aria-label'),/第三问/);
    assert.match(await segments.last().getAttribute('aria-label'),/最后一问/);
    await segments.nth(1).click();
    await page.locator('.chat-user[data-key=photo][data-flash]').waitFor();
    await page.evaluate(()=>{
      const items=Array.from({length:42},(_,n)=>({k:'user',key:'q'+n,text:'问题'+n}));
      window.refreshChat({},{items,total:items.length});
    });
    await segments.nth(41).waitFor({state:'attached'});
    await settle(page);
    assert(await segments.evaluateAll(nodes=>nodes.every(node=>{
      const r=node.getBoundingClientRect();
      return node.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
    })), 'all 42 turns must be clickable at 1440x800');
    assert.deepEqual(errors,[]);
    console.log('PASS turn navigation for images, notifications and long sessions');
  } finally { await page.close(); }
}

async function checkContextMenu(browser) {
  const opts = {width:1280,height:380,route:'s',sidebar:true};
  for (const desktopApp of [false, true]) {
    const {page,errors} = await session(browser,{...opts,desktopApp});
    try {
      await page.locator('.slist-hist-sep').click();
      if (!desktopApp) {
        const native = (el, pointerType) => el.dispatchEvent(new PointerEvent('contextmenu', {pointerType,bubbles:true,cancelable:true}));
        assert(await page.locator(input).evaluate(native,'mouse'));
        for (const selector of ['.srow.current','.srow-conv','.prow','.chat-bubble','.stab[data-id] .stab-main']) {
          assert(await page.locator(selector).first().evaluate(native,'touch'),selector);
        }
        assert.equal(await page.locator('.context-menu,.session-tab-menu').count(),0);
        await page.locator('.stabs-more').click();
        await page.locator('.stabs-row [aria-haspopup=menu]').first().click();
        await page.locator('.session-tab-menu').waitFor();
        await page.keyboard.press('Escape');
        await page.keyboard.press('Escape');
      }
      const menu = page.locator('.context-menu');
      const row = page.locator('.srow.current .srow-main').first();
      // 混合设备的旧式 contextmenu 不带 pointerType，按下事件仍能区分鼠标和触摸。
      if (!desktopApp) {
        const legacy = (el,pointerType) => {
          el.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,pointerType,button:2}));
          return el.dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,cancelable:true,button:2}));
        };
        assert(await row.evaluate(legacy,'touch'));
        assert.equal(await menu.count(),0);
        assert.equal(await row.evaluate(legacy,'mouse'),false);
        await menu.waitFor();
        await page.keyboard.press('Escape');
      }
      for (const key of ['Shift+F10', 'ContextMenu']) {
        await row.press(key);
        await menu.locator('button:focus').waitFor();
        await page.keyboard.press('Escape');
        await menu.waitFor({state:'hidden'});
        assert(await row.evaluate(el => el === document.activeElement));
      }
      for (const [selector,label] of [['.srow.current','改名'],['.srow-conv','隐藏'],['.prow','打开项目页'],['.chat-bubble','复制全文']]) {
        await page.locator(selector).first().click({button:'right'});
        await menu.getByText(label,{exact:true}).waitFor();
        const box = await menu.boundingBox();
        assert(box.y >= 0 && box.y + box.height <= 380);
        await menu.evaluate(el => {
          el.scrollTop = el.scrollHeight;
          document.querySelector('.chat-list').dispatchEvent(new Event('scroll'));
        });
        await settle(page);
        assert(await menu.isVisible());
        await page.keyboard.press('Escape');
        await menu.waitFor({state:'hidden'});
      }
      await page.locator('.stab[data-id] .stab-main').first().click({button:'right'});
      await page.locator('.session-tab-menu').waitFor();
      assert.equal(await menu.count(),0);
      await page.keyboard.press('Escape');
      await page.locator('.session-tab-menu').waitFor({state:'hidden'});
      await page.locator('.stab[data-id] .stab-main').first().press('Shift+F10');
      await page.locator('.session-tab-menu').waitFor();
      assert.deepEqual(errors,[]);
      console.log('PASS session and chat context menus',desktopApp ? 'desktop' : 'web');
    } finally { await page.close(); }
  }
  const {page,errors,requests} = await session(browser,{...opts,height:850,menuFiles:true});
  try {
    await page.locator('.term-tab:visible,.term-tabbar [role=tab]:visible').filter({hasText:'文件'}).first().click();
    const checked = page.locator('.fb-row[data-name="A.md"] input');
    const target = page.locator('.fb-row[data-name="B.md"] .fb-name');
    const menu = page.locator('.context-menu');
    const dialog = page.locator('dialog[open],[role=dialog]:visible');
    await checked.check();
    for (const key of ['Delete','F2','Control+x','Meta+Backspace','Space']) {
      await target.focus();
      await target.click({button:'right'});
      await menu.waitFor();
      await page.keyboard.press(key);
      await settle(page);
      assert.equal(await dialog.count(),0,key);
      assert(await checked.isChecked(),key);
      assert.equal(await page.locator('.fb-row.picked').count(),1,key);
      if (await menu.isVisible()) await page.keyboard.press('Escape');
    }
    await target.press('Shift+F10');
    await menu.getByText('删除',{exact:true}).click();
    await dialog.getByText(/删除.*B\.md/).first().waitFor();
    assert.doesNotMatch(await dialog.first().innerText(),/A\.md/);
    await dialog.getByText('取消',{exact:true}).first().click();
    assert(!requests.some(r=>r.path.includes('/fs/trash')));
    assert.deepEqual(errors,[]);
    console.log('PASS file menu isolates shortcuts and targets B while A is checked');
  } finally { await page.close(); }
}

async function checkCodexEarlyStop(browser) {
  for (const width of [1280, 390]) {
    const {page, requests, errors} = await session(browser, {width, phase:'idle'});
    const text = '核对我发的第一句话';
    await page.evaluate(() => window.refreshChat({}, {items:[], total:0}));
    await page.locator(input).fill(text);
    await page.locator(send).click();
    const previous = page.getByText(text, {exact:true});
    await previous.waitFor();
    await page.evaluate(() => window.refreshChat({phase:'running', stop_turn:'t1'}));
    await page.locator(stop).click();
    await page.waitForFunction(() => document.querySelector('.chat-stop')?.getAttribute('aria-busy') === 'true');
    await page.evaluate(() => window.refreshChat({phase:'idle', stop_turn:null, stopped_turn:'t1', unconfirmed_input:true},
      {items:[{k:'interrupt', key:'end'}], total:1}));
    const sent = page.waitForRequest(r => r.url().endsWith('/chat/input') && r.postDataJSON()?.continue_turn === 't1');
    await page.locator('.chat-continue').click();
    await sent;
    // 消费停止凭证后会先短暂回到 idle，随后才收到 turn/started 和用户消息。
    await page.evaluate(() => window.refreshChat({stopped_turn:null, unconfirmed_input:false}));
    await settle(page);
    assert.equal(await previous.count(), 1);
    assert.equal(await page.getByText('continue', {exact:true}).count(), 0);
    await page.evaluate(text => window.refreshChat({phase:'running', stop_turn:'t2', preview:'正在检查'},
      {items:[...window.chatState.items, {k:'user', key:'next', text}], total:2}), text);
    await page.getByText('正在检查', {exact:true}).waitFor();
    assert.equal(await previous.count(), 1);
    assert.equal(requests.filter(x => x.path.endsWith('/chat/input')).length, 2);
    assert.deepEqual(errors, []);
    await page.close();
  }
  console.log('PASS Codex stop before user message receipt, desktop and mobile');
}

async function checkToolPaths(browser) {
  for (const width of [390,1280]) {
    const {page,errors} = await session(browser,{width,phase:'idle'});
    const selected='/home/alex/.local/share/looklook/tools/node/bin/codex';
    const alternatives=[{path:'/usr/local/bin/codex',version:'0.177.3'},{path:'/opt/node/bin/codex',version:'0.179.0'}];
    await page.route('**/api/*-profiles',r=>r.fulfill({json:{profiles:[]}}));
    await page.route('**/api/agent-updates',r=>r.fulfill({json:{os:'linux',items:[
      {tool:'codex',installed:true,method:'npm',can_update:true,version:'0.180.0',running_versions:['0.179.0'],
        latest:'0.181.0',update:true,path:selected,alternatives,source_id:'abc123'},
      {tool:'claude',installed:true},{tool:'agy',installed:true},
    ]}}));
    await page.goto(new URL('/settings#codex-profiles',page.url()).href);
    const details = page.locator('.tool-paths');
    await details.locator('summary').click();
    assert.deepEqual(await details.locator('code').allTextContents(),[selected,...alternatives.map(x=>x.path+' · '+x.version)]);
    assert.ok(await details.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await page.getByText(/当前仍有 Codex 进程/).waitFor();
    const request = page.waitForRequest(r=>r.url().endsWith('/agent-updates/codex/update?source=abc123') && r.method()==='POST');
    await page.locator('.tool-strip-ctl button').filter({hasText:'0.181.0'}).click();
    await request;
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS selected path, other installations, runtime version and update source');
}

async function checkPredictions(browser) {
  for (const width of [390,1280]) {
    const {page,requests,errors} = await session(browser,{width,phase:'idle'});
    const box = page.locator(input);
    await box.fill('我的草稿');
    await page.evaluate(()=>window.refreshChat({predictions:true,suggestion:'请检查边界条件'}));
    await settle(page);
    assert.equal(await box.inputValue(),'我的草稿');
    assert.equal(await page.locator('.chat-suggest-key,.chat-next-row .chat-next-label').count(),0);
    await box.fill('');
    await page.waitForFunction(sel=>document.querySelector(sel).placeholder==='请检查边界条件',input);
    await box.press(width===390?'Space':'Tab');
    assert.equal(await box.inputValue(),'请检查边界条件');
    await box.press('End');
    await page.keyboard.insertText('。');
    assert.equal(await box.inputValue(),'请检查边界条件。');
    if (width===390) {
      await box.fill('');
      await page.keyboard.insertText(' ');
      assert.equal(await box.inputValue(),'请检查边界条件');
      await box.fill('');
      await page.locator('.chat-next-row .chat-next-label').click();
      assert.equal(await box.inputValue(),'请检查边界条件');
    }
    await page.locator('.chat-model-btn').click();
    await page.getByText('关闭对话预测',{exact:true}).click();
    await settle(page);
    assert.deepEqual(JSON.parse(requests.find(r=>r.path.endsWith('/chat/setting')).body),{kind:'predictions',value:'off'});
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS Codex predictions, draft protection and explicit acceptance');
}

async function checkAgentFlow(browser) {
  for (const [agent,width] of [['codex',1280],['agy',320]]) {
    const {page,requests,errors,shot}=await session(browser,{width,agent,route:'s',count:0});
    const detail=page.locator('.chat-side-detail');
    const reads=[];
    let fail=true, late=false;
    await page.route('**/chat/agent?*',route=>{
      const q=new URL(route.request().url()).searchParams;
      if (q.has('diagnostics')) return route.fulfill({json:{limit:6,key:'max_threads',threads:{open:5,running:4,approval:1,input:0},dispatch:{limit:2,queued:1}}});
      reads.push(q.get('agent'));
      if (fail) return route.fulfill({status:503,json:{message:'offline'}});
      if (agent === 'agy' && !late) {
        late=true;
        return route.fulfill({json:{detail:'missing',done:true,items:[]}});
      }
      return route.fulfill({json:{done:true,items:[{k:'assistant',key:'reply',blocks:[{t:'text',text:'检查完成'}]}]}});
    });
    await page.locator(input).fill('保留这段草稿');
    await page.evaluate(()=>{
      const items=[{k:'user',key:'ask',text:'检查登录'}];
      for (const n of [0,1,2,3,4,5,2]) {
        const id='call'+items.length;
        const description=n===5?'检查 5 登录令牌在慢速环境下的过期边界':'检查 '+n;
        items.push({k:'assistant',key:id,blocks:[{t:'tool_use',name:'Agent',id,input:{description,agent_thread_id:'worker'+n}}]});
        if (n<2) items.push({k:'tool_result',key:'r'+n,tool_use_id:id,is_error:n===1,content:'回执 '+n});
      }
      window.refreshChat({},{items,total:items.length});
    });
    const more=page.locator('.chat-agent-strip[data-flow] .chat-agent-more');
    await more.filter({hasText:agent==='codex'?'查看全部 6 个':'运行 4 个'}).waitFor();
    assert.equal(await page.locator('.chat-agent-chip:not(.chat-agent-more)').count(),3);
    await more.focus();
    for (let i=0;i<3;i++) {
      await page.keyboard.press('Tab');
      await settle(page);
      const visible=await more.evaluate(el=>{
        const chip=document.activeElement;
        const r=chip.getBoundingClientRect();
        const strip=el.parentElement.getBoundingClientRect();
        return chip.matches('.chat-agent-chip') && r.left>=el.getBoundingClientRect().right && r.right<=strip.right+1;
      });
      assert.ok(visible,'focused subagent must not be covered by Show all or clipped by the viewport');
    }
    await more.click();
    const map=page.locator('.agent-map[data-rail]');
    await map.waitFor();
    assert.equal(await map.locator('.chat-task').count(),6);
    assert.equal(await map.locator('.chat-task[data-state=running]').count(),4);
    assert.equal(await map.locator('.chat-task[data-state=failed]').count(),1);
    assert.equal(await map.locator(agent==='agy'?'.chat-task[data-state=launched]':'.chat-task[data-state=done]').count(),1);
    assert.ok(await map.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    if (agent==='codex') {
      await page.getByText(/子线程并发上限 6/).waitFor();
      const counts = await page.locator('.chat-agent-metrics dd').allTextContents();
      assert.deepEqual(counts.slice(0,3), ['2','5','4']);
    }
    const stream=map.locator('.chat-task[data-state=running] .agent-thread-light').first();
    await page.evaluate(()=>window.disconnectChat());
    await page.locator('.chat-view[data-agent-flow=paused]').waitFor();
    assert.equal(await stream.evaluate(el=>getComputedStyle(el).animationPlayState),'paused');
    await page.evaluate(()=>window.refreshChat());
    await page.locator('.chat-view[data-agent-flow=live]').waitFor();
    assert.equal(await stream.evaluate(el=>getComputedStyle(el).animationPlayState),'running');
    await page.emulateMedia({reducedMotion:'reduce'});
    assert.equal(await stream.evaluate(el=>getComputedStyle(el).animationName),'none');
    await shot('agents-'+agent);
    assert.deepEqual(reads,[],'opening the map must not read each transcript');
    await map.getByRole('button',{name:/检查 2/}).click();
    const retry=detail.getByRole('button',{name:'重新读取'});
    await retry.waitFor();
    assert.ok(await detail.locator('.chat-side-head button').first().evaluate(el=>el===document.activeElement));
    fail=false;
    await retry.click();
    if (agent === 'agy') {
      await page.evaluate(()=>window.refreshChat({phase:'idle'}));
    }
    await detail.getByText('检查完成').waitFor();
    assert.ok(reads.length >= (agent==='agy'?3:2) && reads.every(id=>id==='worker2'));
    if (agent === 'agy') await page.evaluate(()=>window.refreshChat({phase:'running'}));
    assert.equal(await detail.getByRole('button',{name:'从这里复制会话'}).count(),0);
    if (agent === 'agy') await detail.locator('.chat-task-state[data-state="ended"]').waitFor();
    await shot('detail-'+agent);
    await page.locator('.chat-orbit-acts').getByRole('button',{name:'放大面板'}).click();
    await page.locator('.chat-side[data-wide]').waitFor();
    await detail.locator('.chat-side-head button').first().click();
    assert.ok(await map.getByRole('button',{name:/检查 2/}).evaluate(el=>el===document.activeElement));
    await page.getByRole('button',{name:'显示子代理列表'}).click();
    assert.equal(await page.locator('.agent-map').count(),0);
    assert.equal(await page.locator('.chat-tasks .chat-task').count(),6);
    await page.getByRole('button',{name:'显示子代理协作图'}).click();
    await page.evaluate(()=>window.refreshChat({phase:'idle'}));
    await more.waitFor({state:'detached'});
    assert.equal(await map.locator('[data-live]').count(),0);
    await page.locator('.chat-side-close').click();
    assert.equal(await page.locator(input).inputValue(),'保留这段草稿');
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    assert.deepEqual(errors,[]);
    await page.close();
  }
  const {page,errors}=await session(browser,{width:390,route:'s',agent:'claude'});
  await page.route('**/chat/tasks',route=>route.fulfill({json:{
    agents:[{id:'child',state:'running',description:'核对结果',last_tool:{name:'Read',input:{file_path:'log.md'}}}],
    shells:[{tool_use_id:'server',state:'running',command:'npm run dev'}],
  }}));
  await page.evaluate(()=>window.refreshChat({background:[{kind:'subagent',n:1},{kind:'shell',n:1}]}));
  await page.locator('.chat-agent-more').tap();
  await page.locator('.agent-map').getByText(/log.md/).waitFor();
  await page.locator('.chat-task-stop').waitFor();
  assert.equal(await page.locator('.agent-map .chat-task-stop').count(),0);
  assert.deepEqual(errors,[]);
  await page.close();
  console.log('PASS ordinary chat subagents, retry, list, draft and background command');
}

async function checkCodexAutomation(browser) {
  const id = 'Automation_0123456789abcdef0123456789abcdef';
  const ref = '\uE200genui\uE202' + JSON.stringify({display_automation:{id}}) + '\uE201';
  const task = {id, title:'飞书群 Bug 自动巡检', url:'https://chatgpt.com/c/example'};
  for (const width of [320, 1200]) {
    const {page, errors, shot} = await session(browser,{width, count:0});
    const card = page.locator('.chat-automation');
    const link = card.getByRole('link');
    await page.evaluate(ref => window.refreshChat({preview_md:true,preview:ref}), ref);
    await link.waitFor();
    assert.equal(await link.getAttribute('href'), 'https://chatgpt.com/schedules');
    await page.evaluate(({ref, task}) => {
      const items = [...window.chatState.items,
        {k:'assistant',key:'create',blocks:[{t:'tool_use',id:'new',name:'mcp__codex_apps__automations_create',input:{}}]},
        {k:'tool_result',key:'created',tool_use_id:'new',content:'ok',extra:{automation:task}},
        {k:'assistant',key:'reply',blocks:[{t:'text',text:'Done.\n\n'+ref}]}];
      window.refreshChat({phase:'idle',preview:''},{items,total:items.length});
    }, {ref,task});
    await link.getByText(task.title).waitFor();
    assert.equal(await link.getAttribute('href'),task.url);
    assert.ok(await card.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await shot('codex-automation-'+width);
    await link.click();
    await page.locator('.link-pop').waitFor();
    assert.equal(await page.locator('.link-pop a[role=menuitem]').getAttribute('href'),task.url);
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS Codex automation list and task links');
}

async function checkModelChoices(browser) {
  const options = [
    {value:'gemini-4-neon', label:'Gemini Neon', efforts:['low','high','xhigh'], default:true},
    {value:'gemini-4-carbon', label:'Gemini Carbon', efforts:['low','medium']},
    {value:'gemini-pro-orchestrator-neon', label:'Orchestrator (Neon)'},
    {value:'gemini-pro-orchestrator', label:'Orchestrator (Carbon)'},
  ].map(o => ({ section:'main', ...o }));
  for (const width of [360,1200]) for (const draft of [false,true]) {
    const {page, requests, errors} = await session(browser, {width, draft, agent:'agy', phase:'idle', modelOptions:options});
    try {
      const trigger = page.locator(draft ? '.draft-model' : '.chat-model-btn');
      const menu = page.locator(draft ? '.menu-pop-list' : '.chat-pop-model');
      const open = async () => { if (width < 800) await trigger.tap(); else await trigger.click(); };
      await open();
      await menu.getByText('Gemini Carbon',{exact:true}).click();
      await settle(page);
      assert(await menu.isVisible(), 'choose effort without reopening the model picker');
      assert.equal(await menu.getByRole('radio',{name:'很高'}).count(),0);
      if (!draft && width === 1200) {
        await page.route('**/chat/setting', r=>r.fulfill({status:400,json:{error:'test failure'}}), {times:1});
        await menu.getByRole('radio',{name:'中',exact:true}).click();
        await menu.getByRole('radio',{name:'中',exact:true,disabled:false}).waitFor();
        assert.equal(await menu.getByRole('menuitemradio',{name:'Gemini Carbon'}).getAttribute('aria-checked'),'true');
      }
      await menu.getByRole('radio',{name:'中',exact:true}).click();
      await menu.waitFor({state:'hidden'});
      await open();
      assert(await menu.evaluate(el=>el.scrollWidth<=el.clientWidth));
      await menu.getByRole('menuitemradio',{name:/Orchestrator.*Neon/}).click();
      await menu.waitFor({state:'hidden'});
      if (draft) {
        assert.match(await trigger.innerText(), /Orchestrator.*Neon/);
        assert.doesNotMatch(await trigger.innerText(), /中/);
      } else {
        assert.deepEqual(requests.filter(r=>r.path.endsWith('/chat/setting')).map(r=>JSON.parse(r.body)),[
          {kind:'model', value:'gemini-4-carbon'}, {kind:'effort',value:'medium'}, {kind:'model',value:'gemini-pro-orchestrator-neon'},
        ]);
        await page.locator(input).fill('/swarm board');
        await page.locator(send).click();
        await page.getByText('Board ready').waitFor();
        await page.keyboard.press('Escape');
        await page.getByText('Board ready').waitFor({state:'hidden'});
        const channel = page.waitForRequest(r=>r.url().endsWith('/chat/swarm-board?channel=ui'));
        await page.locator(input).fill('/swarm board --channel ui');
        await page.locator(send).click();
        await channel;
        assert(!requests.some(r=>r.path.endsWith('/chat/input')));
      }
      assert.deepEqual(errors,[]);
    } finally { await page.close(); }
  }
  console.log('PASS model choices');
}

async function checkChatGallery(browser) {
  for (const width of [1280, 390]) {
    const { page, errors } = await session(browser, { width });
    const reply = 'http://127.0.0.1/reply.png';
    await page.route(/\/chat\/(image|file)\?|\/reply\.png/, route => route.fulfill({
      contentType: 'image/svg+xml',
      body: '<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="900"><rect width="100%" height="100%" fill="blue"/></svg>',
    }));
    await page.evaluate(reply => {
      const items = [
        { k:'user', key:'pair', text:'Pair', images:2 },
        { k:'assistant', key:'reply', blocks:[{ t:'text', text:'![reply](' + reply + ')' }] },
        { k:'user', key:'last', text:'Last', images:1 },
      ];
      window.refreshChat({ caps:{ sdk:true, user_images:true } }, { items, total:items.length });
    }, reply);
    const position = async n => {
      await page.locator('.yarl__counter').filter({hasText:n + ' / 4'}).waitFor();
      await page.waitForFunction(() => document.querySelector('.yarl__slide_current img')?.naturalWidth);
      await page.evaluate(() => Promise.all(document.querySelector('.yarl__root').getAnimations({subtree:true}).map(a => a.finished)));
    };
    await page.locator('.chat-items .md img').click();
    await position(3);
    if (width > 800) {
      for (const [key, n] of [['ArrowUp',2], ['ArrowLeft',1], ['ArrowRight',2], ['ArrowDown',3], ['ArrowRight',4]]) {
        await page.keyboard.press(key);
        await position(n);
      }
      await page.getByRole('button', {name:'Zoom in'}).click();
      await page.keyboard.press('ArrowUp');
      await position(4);
    } else {
      const cdp = await page.context().newCDPSession(page);
      for (const [start, step, n] of [[330,-36,4], [42,36,3]]) {
        for (let i = 0; i <= 9; i++) {
          await cdp.send('Input.dispatchTouchEvent', {
            type: !i ? 'touchStart' : i === 9 ? 'touchEnd' : 'touchMove',
            touchPoints: i === 9 ? [] : [{ x:start + step*i, y:400 }],
          });
        }
        await position(n);
      }
    }
    await page.keyboard.press('Escape');
    await page.locator('.yarl__root').waitFor({state:'detached'});
    await page.locator('.chat-user-img').nth(1).click();
    await position(2);
    await page.evaluate(() => {
      const items = [...window.chatState.items, {
        k:'assistant', key:'generated',
        blocks:[{t:'tool_use', id:'image', name:'ImageGen', input:{file:'generated.png'}}],
      }];
      window.refreshChat({}, { items, total:items.length });
    });
    await page.locator('.chat-gen-zoom').waitFor({state:'attached'});
    await position(2);
    await page.keyboard.press('Escape');
    await page.locator('.yarl__root').waitFor({state:'detached'});
    await page.locator('.chat-gen-acts button').click();
    await page.locator('.yarl__counter').filter({hasText:'5 / 5'}).waitFor();
    await page.locator('.yarl__slide_current img[alt="generated.png"]').waitFor();
    assert.deepEqual(errors, []);
    await page.close();
  }
  console.log('PASS conversation image gallery');
}

async function run(browser) {
  if (process.env.CHAT_GALLERY_ONLY) return checkChatGallery(browser);
  if (process.env.CHAT_PLAN_ONLY) return checkPlanApproval(browser);
  if (process.env.CHAT_AUTOMATION_ONLY) return checkCodexAutomation(browser);
  if (process.env.CHAT_CONFLICT_ONLY) return checkChatDraftConflict(browser);
  if (process.env.CHAT_BRANCH_ONLY) return checkSessionBranches(browser);
  if (process.env.CHAT_ROUTING_ONLY) return checkRouting(browser);
  if (process.env.CHAT_ORBIT_ONLY) return checkOrbitDock(browser);
  if (process.env.CHAT_MODELS_ONLY) return checkModelChoices(browser);
  if (process.env.USAGE_ONLY) return checkUsage(browser);
  if (process.env.BRIDGE_ONLY) return checkBridge(browser);
  if (process.env.TURN_NAV_ONLY) return checkTurnNav(browser);
  if (process.env.CONTEXT_MENU_ONLY) return checkContextMenu(browser);
  if (process.env.CHAT_FOCUS_ONLY) return checkSessionFocus(browser);
  if (process.env.CHAT_AGENTS_ONLY) return checkAgentFlow(browser);
  if (process.env.CHAT_PATHS_ONLY) return checkToolPaths(browser);
  if (process.env.CHAT_PREDICTIONS_ONLY) return checkPredictions(browser);
  if (process.env.CHAT_SKILLS_ONLY) return checkSkillRefs(browser);
  if (process.env.CHAT_DRAFT_ONLY) { await checkDraftTab(browser); return checkNewSessionDraft(browser); }
  await checkChatGallery(browser);
  await checkModelChoices(browser);
  await checkCodexAutomation(browser);
  await checkPredictions(browser);
  await checkCodexEarlyStop(browser);
  if (process.env.CHAT_STOP_ONLY) return;
  await checkPlanApproval(browser);
  await checkChatDraftConflict(browser);
  await checkSessionBranches(browser);
  await checkAgentFlow(browser);
  for (const agent of ['agy', 'codex']) {
    const { page, errors } = await session(browser,{width:411, height:866, route:'s', agent});
    assert.equal(await page.locator('.mtabs').isVisible(), false);
    await page.locator(input).fill('继续');
    await page.evaluate(()=>window.refreshChat({actual_model:'Gemini Neon', effort:'medium'}));
    for (const height of [null, 520, null]) {
      await viewport(page,height);
      await checkFit(page,{typing:true});
    }
    assert.equal(await page.locator(input).inputValue(),'继续');
    assert.deepEqual(errors,[]);
    await page.close();
  }
  console.log('PASS mobile session links and send position across keyboard changes');
  await checkOrbitDock(browser);
  await checkMobileBack(browser);
  if (process.env.BACK_ONLY) return;
  await checkUsage(browser);
  await checkBridge(browser);
  await checkTurnNav(browser);
  await checkContextMenu(browser);
  await checkTranslatedCode(browser);
  await checkTranslatedQuotes(browser);
  if (process.env.QUOTES_ONLY) return;
  await checkDraftTab(browser);
  await checkNewSessionDraft(browser);
  await checkSessionFocus(browser);
  await checkTools(browser);
  if (process.env.TOOLS_ONLY) return;
  await checkAccountMismatch(browser);
  await checkSkillRefs(browser);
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
  for (const [name,expected] of [['引用文件','@'],['技能',null],['命令','/'],['以前说过的话',null]]) {
    await page.locator('.chat-add-btn').tap();
    await page.locator('.chat-add-menu').getByRole('menuitem',{name,exact:true}).tap();
    if (expected) {
      assert.equal(await area.inputValue(),expected);
      await area.fill('');
    } else {
      const panel=page.locator(name==='技能'?'.skill-picker input':'.chat-inputs');
      await panel.waitFor();
      assert.equal(await area.inputValue(),'');
      await page.keyboard.press('Escape');
      await panel.waitFor({state:'hidden'});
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
  await page.waitForFunction(()=>document.querySelectorAll('.attachment-card[data-state="done"]').length===10);
  await page.evaluate(()=>{
    for(let i=0;i<5;i++)dispatchEvent(new CustomEvent('ll-chat-quote:x4sytest',{detail:{quote:'引文'.repeat(100)+i,note:'注意这里',focus:false}}));
  });
  await checkFit(page,{typing:true,workspace:true});
  await shot('stress-320');
  assert.ok(await page.locator('.attachment-summary').evaluate(el=>el.scrollWidth<=el.clientWidth && el.clientHeight<72));
  await page.locator('.attachment-toggle').tap();
  await page.locator('.attachment-card button').last().tap();
  assert.equal(await page.locator('.attachment-card').count(),9);
  await page.locator('.attachment-toggle').tap();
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
  await page.waitForFunction(()=>!document.querySelector('.attachment-card'));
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
  await desktop.page.waitForFunction(()=>document.querySelectorAll('.attachment-card[data-state="done"]').length===8);
  await desktop.page.locator('.attachment-toggle').click();
  assert.ok(await desktop.page.locator('.chat-uploads').evaluate(el=>el.clientHeight > 80 && el.scrollWidth===el.clientWidth),'expanded attachment list should fit the column');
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
