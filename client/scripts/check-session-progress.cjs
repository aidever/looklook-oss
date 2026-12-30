// Run against a built client. Every request stays inside the fixture.
const assert = require('node:assert/strict');
const path = require('node:path');
const pw = require('playwright-core');
const engine = process.env.PROGRESS_ENGINE || 'chromium';
const base = 'http://127.0.0.1:19741';
const root = path.resolve(__dirname, '..', process.env.CHAT_BUILD || 'static');
const shots = process.env.CHAT_SHOTS;
const before = process.env.PROGRESS_BEFORE === '1';

// Run the actual client in its same-origin remote viewer. Drive the same
// per-device snapshots and reconnect notifications that the viewer supplies.
function remoteViewer() {
  if (window !== top) return;
  const listeners = new Set();
  const links = { 'desk-a': {phase:'online'}, 'desk-b': {phase:'online'} };
  const snapshot = () => ({
    ...links['desk-a'], device:{id:'desk-a',name:'开发电脑'}, def:'desk-a',
    links:structuredClone(links),
  });
  window.retryLog = [];
  window.signal = ([id,phase,reason,dropped=0]) => {
    links[id] = {phase,reason,dropped,since:Date.now()-25000};
    for (const cb of listeners) cb(snapshot());
  };
  window.__llrtc = {
    claim() {},
    subscribe(cb) { listeners.add(cb); cb(snapshot()); return () => listeners.delete(cb); },
    links: () => Object.fromEntries(Object.entries(links).map(([id,x]) => [id,{s:x.phase,reason:x.reason}])),
    paths: () => ({'desk-a':{kind:'relay',rtt_ms:35,loss:0}}),
    retry: id => window.retryLog.push(id),
  };
}

async function checkLinks({ page, app, list, scope, click, shot, touch, machines, writes }) {
  const top = async () => list.locator('.srow-main:visible').filter({hasText:'当前任务'}).first()
    .evaluate(node => Math.round(node.getBoundingClientRect().top));
  const signal = async (...args) => {
    await page.evaluate(args => window.signal(args),args);
    await app.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  };
  const monitor = () => app.evaluate(() => {
    const sel = '.notice-conn, .slist-warn-list, .conn-pill:not(.warn), .toasts .toast';
    window.popups = [];
    const observer = new MutationObserver(changes => {
      for (const change of changes) for (const node of change.addedNodes) {
        if (node.nodeType === 1 && (node.matches(sel) || node.querySelector(sel))) {
          window.popups.push(node.className);
        }
      }
    });
    observer.observe(document.body,{childList:true,subtree:true});
  });
  await monitor();
  const beforeY = await top();
  const read = app.locator('.sdisc-result');
  const baseline = await app.evaluate(() => window.subscriptions['desk-a']);
  assert.ok(baseline > 0);
  if (!before) {
    await click(list.locator('.srow-main').filter({hasText:'周报汇总'}).first());
    await read.waitFor();
    await signal('desk-a','checking');
    assert.ok(await read.isVisible(),'a routine foreground check interrupted reading');
    assert.ok(await read.getByText('启动并打开',{exact:true}).isDisabled());
    await signal('desk-a','online');
    assert.ok(await read.getByText('启动并打开',{exact:true}).isEnabled());
    assert.equal(await app.evaluate(() => window.subscriptions['desk-a']),baseline);
  }
  for (let i=0;i<3;i++) {
    await signal('desk-b','failed','RTC_FAILED');
    if (before && !i) {
      await app.locator('.notice-conn').first().waitFor();
      await shot('popup');
    }
    await signal('desk-b','failed','HTTPS_TIMEOUT');
    await signal('desk-b','reconnecting');
    await signal('desk-b','online');
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/_ll/devices')),app.evaluate(() => {
      window.dispatchEvent(new Event('focus'));
      document.dispatchEvent(new Event('visibilitychange'));
    })]);
    if (!before) {
      assert.equal(await top(),beforeY);
      const subscriptions = await app.evaluate(() => window.subscriptions['desk-a']);
      assert.deepEqual({reading:await read.isVisible(), subscriptions}, {reading:true, subscriptions:baseline});
    }
  }
  if (before) {
    const added = await app.evaluate(() => window.popups.length);
    assert.ok(added >= 3);
    console.log('control, connection notifications reappeared',added);
    return;
  }
  assert.deepEqual(await app.evaluate(() => window.popups),[]);
  for (const online of [false,true]) {
    machines[1].online = online;
    await Promise.all([page.waitForResponse(r=>r.url().endsWith('/_ll/devices')),
      app.evaluate(() => window.dispatchEvent(new Event('focus')))]);
    await app.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    assert.equal(await app.evaluate(() => window.subscriptions['desk-a']),baseline);
    assert.ok(await read.isVisible());
  }
  await signal('desk-a','failed','HTTPS_TIMEOUT');
  await read.waitFor({state:'detached'});
  await scope.getByText('连不上',{exact:true}).waitFor();
  assert.equal(await scope.locator('.dev-avatar-dot').count(),0);
  await shot('offline');
  assert.equal(await top(),beforeY);
  await click(scope);
  assert.deepEqual(await page.evaluate(()=>window.retryLog),[]);
  await click(list.locator('.sscope-pop .slist-warn button'));
  assert.deepEqual(await page.evaluate(()=>window.retryLog),['desk-a']);
  await click(scope);
  await signal('desk-a','reconnecting');
  await signal('desk-a','online');
  await scope.getByText('在线',{exact:true}).waitFor();
  await scope.locator('.dev-avatar-dot').waitFor();
  await signal('desk-a','offline');
  await signal('desk-a','online');
  assert.deepEqual(await app.evaluate(() => window.popups),[]);
  await shot('restored');
  if (touch) {
    await app.evaluate(() => window.addQuestion());
    const number = list.locator('.sstatus-count');
    await number.waitFor();
    await click(list.getByRole('button',{name:'显示方式'}));
    await click(app.getByText('会话进展',{exact:true}));
    const progress = app.locator('.sdisc-focus');
    await click(progress.getByText('回答',{exact:true}));
    const input = progress.locator('.bd-other input');
    await input.fill('我想补充一个条件');
    await signal('desk-a','checking');
    assert.equal(await number.innerText(),'1');
    assert.equal(await input.inputValue(),'我想补充一个条件');
    assert.ok(await progress.locator('.bd-option').first().isDisabled());
    await signal('desk-a','online');
    assert.equal(await input.inputValue(),'我想补充一个条件');
    assert.ok(await progress.locator('.bd-option').first().isEnabled());
    await click(app.locator('.modal:has(.sdisc-focus) .modal-head button'));
    await progress.waitFor({state:'detached'});
  }
  await signal('desk-a','online','',2);
  const warning = app.locator('.conn-pill.warn');
  await warning.getByText(/2 个按键没有发出/).waitFor();
  await click(warning.locator('button'));
  await warning.waitFor({state:'detached'});
  assert.deepEqual(await app.evaluate(() => window.popups),[]);
  if (touch) {
    await app.goto(base+'/t/runningx');
    const chip = app.locator('.term-bar .link-badge:visible').first();
    await chip.waitFor();
    const draft = app.locator('.chat-input-box > textarea');
    await app.getByText('报告已保存在当前工作区。',{exact:true}).first().waitFor();
    await draft.fill('恢复连接后继续检查');
    await monitor();
    await signal('desk-b','failed','RTC_FAILED');
    assert.doesNotMatch(await chip.innerText(),/连不上/);
    await signal('desk-a','failed','HTTPS_TIMEOUT',2);
    await chip.filter({hasText:'连不上'}).waitFor();
    await shot('terminal');
    await click(chip);
    await click(app.locator('.link-badge-pop button'));
    assert.deepEqual(await page.evaluate(()=>window.retryLog),['desk-a','desk-a']);
    await signal('desk-a','reconnecting','',2);
    await signal('desk-a','online','',2);
    assert.equal(await draft.inputValue(),'恢复连接后继续检查');
    assert.deepEqual(await app.evaluate(() => window.popups),[]);
  }
  assert.deepEqual(writes.filter(r=>/\/(start|stop|focus|permission|input)$/.test(r.path)),[]);
}

async function check(browser, width, {remote = false, cached = false} = {}) {
  const touch = width < 700;
  const page = await browser.newPage({
    viewport: { width, height: 840 }, isMobile: touch, hasTouch: touch, locale: 'zh-CN',
    colorScheme: width === 320 ? 'dark' : 'light',
  });
  page.setDefaultTimeout(12000);
  const problems = [], writes = [];
  page.on('pageerror', error => problems.push(error.message));
  const old = Date.now() - 7 * 86400000;
  const result = (id, title, failed = false) => ({
    id, name: title, title, created_at: new Date(old).toISOString(), workdir: '/workspace/工作区',
    running: false, task_alive: false, chat_ui: true, launch: 'codex', last_input_at: old,
    chat: { board: 'ended', phase: 'detached', turn: { outcome: failed ? 'failed' : 'done', ended_at: old,
      summary: '已生成本地报告', error: failed ? '编译未通过' : undefined } },
    focus: { id: 'v-' + id, seen: false },
  });
  const machines = [
    { id: 'desk-a', name: '开发电脑', online: true, os: 'linux' },
    { id: 'desk-b', name: '笔记本', online: true, os: 'macos' },
    { id: 'desk-c', name: '离线电脑', online: false, os: 'windows' },
  ];
  const rows = {
    'desk-a': [result('failedab', '构建检查', true),
      ...Array.from({length:32},(_,i)=>result('doneaa'+String.fromCharCode(97+Math.floor(i/20),97+i%20), i ? '会话记录 '+i : '周报汇总')),
      { ...result('runningx','当前任务'),running:true,chat:{board:'working',phase:'running'},focus:undefined }],
    'desk-b': [result('otherabc', '其他电脑结果')], 'desk-c': [],
  };
  // The captured checkout no longer exists. Its session must still appear
  // under the registered project. A loose session only appears in search/recents.
  rows['desk-a'][1].workdir = '/tmp/released';
  rows['desk-a'][1].workspace_id = 2;
  rows['desk-a'][3].workdir = '/tmp/unlisted';
  const catalog = {items:[
    {id:'primary',workdir:'/workspace/工作区',workspaces:[
      {id:1,workdir:'/workspace/工作区',status:'ready'},
      {id:2,workdir:'/tmp/released',status:'missing'},
    ]},
    {id:'stale',workdir:'/missing/old',legacy:true,workspaces:[{id:3,workdir:'/missing/old',status:'missing'}]},
  ]};
  const catalogs = new Map(machines.map(d => [d.id, structuredClone(catalog)]));
  const verified = new Set();
  if (cached) for (const suffix of ['d','e','f','g']) {
    const id = 'desk-'+suffix;
    machines.push({id,name:'电脑 '+suffix,online:true,os:'linux'});
    rows[id] = [result('cachedx'+suffix,'上次的结果 '+suffix)];
  }
  const item = rows['desk-a'][2];
  const recorded = {agent:item.launch,id:'saved',instance_id:item.id,title:'保存的历史会话',
    updated_at:new Date().toISOString(), workdir:item.workdir};
  const folders = {persistent:true,items:[{workdir:item.workdir,items:[recorded],total:1}]};
  if (remote) await page.addInitScript(remoteViewer);
  await page.addInitScript(({rows,folders,cached}) => {
    window.WebSocket = undefined;
    window.subscriptions = {};
    if (cached) for (const [dev,data] of Object.entries(rows)) {
      localStorage.setItem('ll.state.v1:instances:'+dev,JSON.stringify({at:Date.now(),ver:'same',data}));
    }
    const active = new Set();
    window.syncInstances = (id, items) => {
      rows[id] = items;
      for (const stream of active) if (stream.dev === id) stream.refresh();
    };
    window.addQuestion = () => window.syncInstances('desk-a',[...rows['desk-a'],{
      ...rows['desk-a'].at(-1), id:'nextques',name:'文件位置',title:'文件位置',focus:{id:'question'},
      chat:{board:'attn',pending:'question',attn:{kind:'question',pending_id:'q',detail:'保存在哪里？',options:['本地','云端']}},
    }]);
    window.EventSource = class extends EventTarget {
      constructor(url) {
        super();
        this.readyState = 1;
        const u = new URL(url, location.href);
        this.dev = u.searchParams.get('__lldev') || 'desk-a';
        if (u.pathname.endsWith('/history/folders/events') && this.dev === 'desk-a') {
          const data = JSON.stringify({data:folders});
          queueMicrotask(() => this.dispatchEvent(new MessageEvent('snapshot',{data})));
        }
        if (u.pathname.endsWith('/chat/events')) {
          const data = JSON.stringify({
            status: {agent:'codex',phase:'idle',session_id:'demo',cwd:'/workspace/工作区'},
            items: [{k:'user',key:'one',text:'帮我整理一份周报。'},
              {k:'assistant',key:'two',blocks:[{t:'text',text:'报告已保存在当前工作区。'}]}],
            total:2, start:0,
          });
          queueMicrotask(() => this.dispatchEvent(new MessageEvent('snapshot',{data})));
        }
        if (!u.pathname.endsWith('/instances/events')) return;
        window.subscriptions[this.dev] = (window.subscriptions[this.dev] || 0) + 1;
        active.add(this);
        queueMicrotask(() => {
          this.onopen?.();
          if (!cached || u.searchParams.get('since') !== 'same') this.refresh();
        });
      }
      refresh() {
        if (this.readyState !== 1) return;
        const data = JSON.stringify({ data: { items: rows[this.dev] || [] } });
        this.dispatchEvent(new MessageEvent('snapshot', { data }));
      }
      close() { this.readyState = 2; active.delete(this); }
    };
  }, {rows,folders,cached});
  await page.route('**/*', route => {
    const r = route.request(), url = new URL(r.url()), p = url.pathname;
    if (url.origin !== base) return route.abort();
    if (p === '/viewer') return route.fulfill({contentType:'text/html',body:
      '<meta name="viewport" content="width=device-width,initial-scale=1"><style>*{margin:0;border:0}iframe{width:100%;height:100%}</style><iframe name="app" src="/"></iframe>'});
    if (p === '/' || p === '/new' || p === '/t/runningx') return route.fulfill({path:path.join(root,'index.html')});
    if (/^\/assets\/[\w.-]+$/.test(p)) return route.fulfill({path:path.join(root,p)});
    const dev = r.headers()['x-ll-device'] || url.searchParams.get('__lldev') || 'desk-a';
    if (p === '/api/projects' && r.method() === 'PUT') {
      const change = r.postDataJSON();
      assert.deepEqual(change.if_items, catalogs.get(dev).items);
      catalogs.set(dev, {items:change.items});
    }
    if (p === '/api/instances') verified.add(dev);
    if (r.method() === 'POST') writes.push({dev,path:p,body:r.postData()});
    if (p.endsWith('/focus')) {
      const item = rows[dev].find(i=>p==='/api/instances/'+i.id+'/focus');
      const action = r.postDataJSON();
      assert.ok(item && item.focus?.id === action.id);
      item.focus.seen = action.action === 'seen';
      return route.fulfill({json:{}});
    }
    if (p.includes('/assistant/of/')) return route.fulfill({status:204});
    const json = p==='/api/rtc/devices' || p==='/_ll/devices' ? {default:'desk-a',items:machines} :
      p==='/api/status' ? {access:remote?'remote':'local',hostname:dev,shared_pcs:true,quick_workdir:'/quick',
        account:{allowed:true,logged_in:true,server:'https://example.test'},capabilities:{os:'linux',persistent:true,ttyd:true},settings:{},plugins:[],instances:rows[dev]} :
      p==='/api/projects' ? catalogs.get(dev) ?? catalog :
      p==='/api/instances' ? {items:rows[dev]} :
      p==='/api/history/folders' && dev==='desk-a' ? folders :
      p==='/api/instances/runningx' ? rows['desk-a'].at(-1) :
      p.endsWith('/chat') ? {status:{agent:'codex',phase:'idle'},items:[],total:0} :
      p==='/api/me' ? {solo:true} :
      p==='/api/tips' ? {seen:['sess.chat_term2','sess.background','sess.concepts','sess.attn','onboard.hide','mobile.homescreen']} :
      p==='/api/tools' ? {tools:{codex:true}} : {items:[]};
    return route.fulfill({json});
  });
  async function update(dev, items) {
    rows[dev] = items;
    await page.evaluate(([id,items]) => window.syncInstances(id,items), [dev,items]);
  }
  const click = el => touch ? el.tap() : el.click();
  const shot = async name => {
    if(shots) await page.screenshot({path:path.join(shots,name+'-'+width+'.png'),animations:'disabled'});
  };
  try {
    await page.goto(base+(remote?'/viewer':'/'),{waitUntil:'load'});
    const app = remote ? page.frame({name:'app'}) : page;
    const list = app.locator('.slist:visible').first();
    const scope = list.locator('.sscope-btn');
    const attention = list.locator('.slist-status button').filter({hasText:'关注'});
    const group = list.locator('.sdisc-groups');
    const badge = page.locator('.mtab[href="/"] .rail-count');
    const count = attention.locator('.sstatus-count');
    const number = n => n ? count.filter({hasText:new RegExp('^'+n+'$')}).waitFor()
      : count.waitFor({state:'detached'});
    const first = list.locator('.srow-main').filter({hasText:'周报汇总'}).first();
    const failed = list.locator('.srow-main').filter({hasText:'构建检查'}).first();
    await first.waitFor();
    if (!before && !remote && !cached) {
      const group = list.locator('.sproject').filter({hasText:'周报汇总'}).first();
      assert.equal(await group.getAttribute('aria-label'),'工作区');
      assert.equal(await list.locator('.prow-main').filter({hasText:/released|unlisted|old/}).count(),0);
      const search = list.getByPlaceholder('搜索会话、项目');
      await search.fill('会话记录 2');
      await list.getByText('会话记录 2',{exact:true}).first().waitFor();
      await search.fill('');
      await first.waitFor();
      console.log('PASS',width,'released checkout grouped, stale project hidden, unlisted session searchable');
    }
    if (!remote && !touch && process.env.PROJECT_REMOVAL) {
      await list.locator('.sproject').filter({hasText:'周报汇总'}).locator('.prow-main').first().click({button:'right'});
      await page.getByText('从列表移除',{exact:true}).first().click();
      await first.waitFor({state:'detached'});
      assert.deepEqual(catalogs.get('desk-a').items.map(p=>p.id),['stale']);
      await page.reload();
      const search = list.getByPlaceholder('搜索会话、项目');
      await search.waitFor();
      assert.equal(await first.count(),0);
      await search.fill('周报汇总');
      await list.getByText('周报汇总',{exact:true}).first().waitFor();
      await search.fill('');
      await click(list.getByText('最近',{exact:true}).first());
      await first.waitFor();
      assert.deepEqual(problems,[]);
      console.log('PASS remove, reload, search and recent without recreating a project');
      return;
    }
    if (cached) {
      await click(scope);
      await click(list.locator('.sscope-pop button').filter({hasText:'电脑 g'}));
      const preview = list.locator('.srow-main').filter({hasText:'上次的结果 g'});
      await click(preview);
      await app.locator('.sdisc-result').waitFor();
      assert.ok(verified.has('desk-g'));
      assert.equal(await count.count(),0);
      assert.deepEqual(writes.filter(r=>/\/(start|focus)$/.test(r.path)),[]);
      assert.deepEqual(problems,[]);
      console.log('PASS unchanged cached stream on computer six, direct verification before opening');
      return;
    }
    await number(before ? 34 : 0);
    await click(scope);
    await click(list.locator('.sscope-pop button').filter({hasText:'开发电脑'}).first());
    await scope.getByText('开发电脑',{exact:true}).waitFor();
    await number(before ? 33 : 0);
    if (remote) {
      await checkLinks({page,app,list,scope,click,shot,touch,machines,writes});
      assert.deepEqual(problems,[]);
      console.log('PASS',width,'remote links, retry and foreground');
      return;
    }
    await click(attention);
    if (before) {
      await first.waitFor();
      await group.waitFor();
      await shot('focus');
      console.log('control', width, 'attention',await count.innerText(), 'summary',await group.innerText(),
        'tab', await badge.innerText());
      await click(first);
      await page.waitForTimeout(250);
      console.log('requests to start stopped result',writes.filter(r=>r.path.endsWith('/start')).length);
      return;
    }
    const empty = list.getByText('当前范围内没有需要关注的会话',{exact:true});
    await empty.waitFor();
    await shot('focus');
    assert.equal(await group.count(),0);
    assert.equal(await list.locator('.srow-main').count(),0);
    assert.equal(await badge.count(),0);
    assert.equal(await list.getByText(/台电脑离线|全部电脑|其他电脑结果|未读结果|新结果/).count(),0);
    await click(list.locator('.slist-status button').filter({hasText:'全部'}));
    await first.waitFor();
    await shot('all');
    const dialog = page.locator('.sdisc-result[role=dialog]');
    await click(first);
    await dialog.getByText('已生成本地报告',{exact:true}).waitFor();
    await shot('read');
    await page.keyboard.press('Escape');
    await dialog.waitFor({state:'detached'});
    await click(list.locator('.srow-conv .srow-main').filter({hasText:'保存的历史会话'}).first());
    await dialog.getByText('已生成本地报告',{exact:true}).waitFor();
    await click(dialog.getByText('关闭',{exact:true}));
    await dialog.waitFor({state:'detached'});
    await click(failed);
    await dialog.getByText('编译未通过',{exact:true}).waitFor();
    const effect = /\/(start|focus|seen|opened)$/;
    assert.deepEqual(writes.filter(r=>effect.test(r.path)),[]);
    await Promise.all([page.waitForResponse(r=>r.url().includes('/failedab/focus')), click(dialog.getByText('已看',{exact:true}))]);
    await dialog.waitFor({state:'detached'});
    await number(0);
    assert.equal(writes.filter(r=>r.path.endsWith('/focus')).length,1);
    assert.equal(writes.filter(r=>r.path.endsWith('/start')).length,0);
    await Promise.all([page.waitForResponse(r=>r.url().includes('/failedab/focus')),
      click(page.locator('.toasts .toast-action').filter({hasText:'撤销'}))]);
    assert.deepEqual(writes.filter(r=>r.path.endsWith('/focus')).map(r=>JSON.parse(r.body).action),['seen','restore']);
    await number(0);
    const waiting = (id,title) => ({ ...result(id,title),running:true,chat:{board:'attn',pending:'question'},focus:{id:'q-'+id} });
    await update('desk-b',[waiting('pendingb','笔记本的问题')]);
    await click(scope);
    const other = list.locator('.sfilter-row').filter({hasText:'笔记本'});
    await other.locator('.sscope-attn').getByText('1').waitFor();
    await number(0);
    await click(scope);
    await click(attention);
    await empty.waitFor();
    await update('desk-a',[...rows['desk-a'],waiting('pendinga','开发电脑的问题')]);
    await number(1);
    await list.getByText('开发电脑的问题',{exact:true}).waitFor();
    assert.equal(await list.locator('.srow-main').count(),1);
    assert.equal(await badge.count(),0);
    assert.equal(await group.count(),0);
    await shot('pending');
    await click(list.locator('.sscope-reset'));
    await number(2);
    await list.getByText('笔记本的问题',{exact:true}).waitFor();
    await update('desk-a',rows['desk-a'].slice(0,-1));
    await update('desk-b',[]);
    await number(0);
    await empty.waitFor();
    assert.deepEqual(problems,[]);
    console.log('PASS',width,'33 stopped, 0 alerts, preview without restart, manual read, 0/1/2/0 pending');
  } catch (error) {
    console.log('UI', (await (page.frame({name:'app'})||page).locator('body').innerText()).slice(0,490),problems);
    await shot('failure');
    throw error;
  } finally {await page.close()}
}

(async()=>{
  const browser=await pw[engine].launch({executablePath:process.env['PLAYWRIGHT_'+engine.toUpperCase()+'_EXECUTABLE_PATH']});
  try {
    if (process.env.PROJECT_REMOVAL) return await check(browser,1360);
    for (const width of (before ? [390] : [390,320,1360])) {
      if (!process.env.LINKS_ONLY) await check(browser,width);
      await check(browser,width,{remote:true});
    }
    if (!before && !process.env.LINKS_ONLY) await check(browser,390,{cached:true});
  }
  finally {await browser.close()}
})().catch(e=>{console.error(e);process.exitCode=1});
