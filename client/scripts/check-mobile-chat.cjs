// Run after npm run build, with Playwright available. No login or live API calls.
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require('playwright');
const root = path.resolve(__dirname, '..',process.env.CHAT_BUILD || 'static');
const server = require('node:http').createServer((req,res)=>{
  const p = new URL(req.url,'http://127.0.0.1').pathname;
  if (/^\/assets\/[\w.-]+$/.test(p) || (p.startsWith('/t/') || p === '/new')) {
    res.setHeader('Content-Type',p.endsWith('.css')?'text/css':p.endsWith('.js')?'text/javascript':'text/html');
    require('node:fs').createReadStream(path.join(root,(p.startsWith('/t/') || p === '/new')?'index.html':p)).pipe(res);
  } else res.writeHead(204).end();
});
const shots = process.env.CHAT_SHOTS;
const log = (...args) => { if (process.env.DEBUG_CHAT) console.log(...args) };
const input = '.chat-input-box > textarea';
const send = '.chat-send:not(.chat-stop)';
const stop = '.chat-stop';
const settle = page => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));

async function session(browser, { translation, width, height = 800, agent = 'codex', locale = 'zh-CN', phase = 'running', draft = false, count = 51, touch = width < 800 }) {
  const page = await browser.newPage({ viewport: { width, height }, isMobile: touch, hasTouch: touch, locale, deviceScaleFactor: touch ? 2 : 1 });
  page.setDefaultTimeout(15000);
  const errors = [], requests = [];
  page.on('pageerror', e => {errors.push(e.message); log(e.stack)});
  page.on('console', e => {if (e.type() === 'error') log(e.text().slice(0,400))});
  const id = 'x4sytest';
  const workdir = '/workspace/demo-project';
  const inst = { id, launch:agent, running:true, chat_ui:true, name:'添加开发机资源监控', title:'添加开发机资源监控', workdir };
  const instances = draft ? [inst, {...inst,id:'other',workdir:'/workspace/other-project'}] : [inst];
  const status = { agent, phase, session_id:'mobile-test', cwd:workdir, model:'gpt-6.3-astra', actual_model:'gpt-6.3-astra', effort:'xhigh', mode:agent==='codex'?'workspaceWrite':'default', caps:{sdk:true}, context:46000 };
  const items = [
    { k:'user', key:'first', text:'检查移动会话页面，以及已有功能的显示。' },
    { k:'assistant', key:'work', blocks:[
      {t:'tool_use', id:'a',name:'Bash',input:{command:'pwd; ls -la /tmp/watch/monitoring/page'}},
      {t:'tool_use', id:'b',name:'Agent',input:{description:'mobile_review'}},
    ]},
    { k:'user',key:'follow',text:'检查一下移动端输入框，记得测试极端输入情况。' },
  ];
  if (translation) items.push({k:'assistant',key:'answer',blocks:[{t:'text',text:'Start. Retry three times.'}]});
  const snapshot = { status, items, start:0, total:items.length };
  await page.addInitScript(({snapshot,inst,draft,instances}) => {
    if (draft) localStorage.setItem('looklook.last-launch',JSON.stringify({launch:inst.launch,term:false}));
    window.WebSocket = undefined;
    window.EventSource = class extends EventTarget {
      constructor(url) {
        super();
        this.readyState=1;
        if (url.includes('/instances/events')) {
          queueMicrotask(() => this.dispatchEvent(new MessageEvent('snapshot',{data:JSON.stringify({data:{items:instances}})})));
        }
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
  }, {snapshot,inst,draft,instances});
  await page.route('**/*', route => {
    const r = route.request(), url = new URL(r.url()), p = url.pathname;
    if (url.hostname !== '127.0.0.1') return route.abort();
    if (!p.startsWith('/api/')) return route.continue();
    if (process.env.DEBUG_API) log(r.method(),p);
    if (r.method() === 'POST') requests.push({ path:p, body:r.postData() });
    if (p.includes('/assistant/of/')) return route.fulfill({status:204});
    const json =
      translation && p.endsWith('/translator/session/'+id) ? {enabled:true,user_lang:'zh-CN',pinned_lang:'en',display_mode:translation} :
      translation && p.endsWith('/translator/blocks') ? {results:r.postDataJSON().items.map(item=>({...item,text:'开始。重试三次。'}))} :
      p.endsWith('/chat/commands') || p.endsWith('/draft/commands') ? {
        items:[{name:agent==='codex'?'$pdf':'/pdf',source:agent==='codex'?'codex_user':'user_skill',description:'Read documents'}]
      } :
      p === '/api/draft/models' ? {options:[{value:'alt',label:'Alternate model'}]} :
      p === '/api/draft/launch' ? {last:{launch:agent,term:false}} :
      p === '/api/skills' ? {items:[{name:'pdf',source:'user',tools:[agent]}]} :
      p === '/api/tips' ? {seen:['sess.chat_term2']} :
      p.endsWith('/uploads') ? {id:'up'+requests.length,path:'/tmp/file-'+requests.length+'.txt'} :
      p.startsWith('/api/uploads/') ? {received:3} :
      p === '/api/status' ? { access:'local', account:{allowed:true,logged_in:false}, capabilities:{os:'linux',persistent:draft}, settings:{theme:'light'}, plugins:[], instances:[inst] } :
      p === '/api/pets/version' ? { version:'1' } :
      p === '/api/me' ? {solo:true} :
      p === '/api/instances' ? instances :
      p === '/api/tools' ? {tools:{codex:true,claude:true}} :
      p === '/api/instances/'+id ? inst :
      p.endsWith('/chat') ? snapshot :
      p.endsWith('/chat/artifacts') ? {items:Array.from({length:count},(_,n)=>({path:'demo-'+n+'.png'}))} :
      p.endsWith('/chat/models') ? {options:[{value:status.model,label:'GPT-6.3-Astra',default_effort:'xhigh'}]} :
      p.endsWith('/chat/usage') ? {context:46000,window:100000} :
      {items:[]};
    return route.fulfill({ json });
  });
  try {
    await page.goto('http://127.0.0.1:'+server.address().port+(draft?'/new':'/t/'+id), {waitUntil:'domcontentloaded',timeout:45000});
    await page.waitForSelector(draft ? '.draft-input' : input+':enabled');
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
    await page.evaluate(at=>window.refreshChat({phase:'idle',limit:{resume_at:at,guess:true,operation:'test-operation',authorized:true}}),at);
    const banner=page.locator('.chat-limit-dock').last();
    await banner.waitFor({state:'visible'});
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/resume-once')||r.path.endsWith('/chat/usage')).length,0);
    assert.equal(await banner.locator('.chat-limit-cancel').count(),1);
    await page.evaluate(at=>window.refreshChat({phase:'idle',limit:{resume_at:at,guess:true,operation:'test-operation',authorized:false}}),at);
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

async function checkSkillRefs(browser) {
  for (const draft of [false,true]) for (const width of [390,1280]) {
    const agent = width === 390 ? 'claude' : 'codex';
    const {page,requests,errors} = await session(browser,{agent,width,draft,phase:'idle'});
    const field = page.locator(draft ? '.draft-input' : input);
    const token = agent === 'codex' ? '$pdf' : '/pdf';
    await field.fill('请用$pd');
    const option = page.locator('.chat-slash button').filter({hasText:token}).first();
    await option.waitFor({state:'visible'});
    if (width === 390) await option.tap();
    else await field.press('Tab');
    const chip = page.locator('.skill-refs .skill-ref');
    await chip.waitFor();
    assert.equal(await chip.innerText(),token);
    assert.equal(await field.inputValue(),agent==='codex'?'请用 $pdf ':'/pdf 请用');
    assert.equal(requests.filter(r=>r.path.endsWith('/chat/input')).length,0);
    await chip.locator('button').click();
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

async function checkNewSessionDraft(browser) {
  for (const width of [390,1280]) {
    const {page,errors} = await session(browser,{width,draft:true});
    const field = page.locator('.draft-input');
    const tool = label => page.locator('.draft-seg-tools button').filter({hasText:label}).click();
    const name = page.locator('.start-advanced input[maxlength="40"]');
    await field.fill('Codex draft');
    await page.waitForFunction(() => localStorage.getItem('looklook.draft-models')?.includes('Alternate model'));
    await page.locator('.draft-model').click();
    await page.locator('.menu-pop-list').getByText('Alternate model',{exact:true}).click();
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
    assert.equal(await field.inputValue(),'');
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

async function run(browser) {
  await checkTranslatedQuotes(browser);
  if (process.env.QUOTES_ONLY) return;
  await checkNewSessionDraft(browser);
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
