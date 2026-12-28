// Real local processes, a private HOME and a disposable workspace. This runner
// deliberately cannot take a server URL and never attaches to a running account.
const { execFileSync, spawn } = require('node:child_process');
const { once } = require('node:events');
const { setTimeout: delay } = require('node:timers/promises');
const { createConnection, createServer } = require('node:net');
const fs = require('node:fs');
const path = require('node:path');
const { tmpdir } = require('node:os');
const assert = require('node:assert/strict');
let pw;
try {pw=require('playwright-core')} catch {pw=require('playwright')}
const engineName=process.env.NEXT_ENGINE||'chromium';
assert.ok(['chromium','webkit','firefox'].includes(engineName),'Unsupported NEXT_ENGINE');
const firefox=engineName==='firefox';
const embedded=process.env.NEXT_EMBEDDED==='1';
const shots=process.env.NEXT_SHOTS;
const fixtures=process.env.NEXT_OFFICE_FIXTURES;
const ip='127.0.0.1';
const getFile=name=>fs.realpathSync(process.env[name]||path.join(process.env.CARGO_TARGET_DIR||'target','debug',name==='NEXT_TERMD_BIN'?'looklook-termd':'looklook'));
const btn=(f,name)=>f.getByRole('button',{name,exact:true}).first();
async function freePort(){
  const temp=createServer();
  temp.listen(0,ip);
  await once(temp,'listening');
  const {port}=temp.address();
  temp.close();
  await once(temp,'close');
  return port;
}
async function waitFor(fn,description,ms=12000) {
  const start=Date.now();
  do{
    const value=await fn();
    if(value)return value;
    await delay(100);
  }while(Date.now()-start<ms);
  throw Error('Timeout: '+description);
}
const shot=async(p,name)=>{
  if(shots)await p.screenshot({path:path.join(shots,'live-'+name+'.png'),animations:'disabled'});
};
function localRepository(dir,env) {
  // A repository with no remote and no inherited hooks or user identity.
  const git=(...args)=>execFileSync('git',['-c','core.hooksPath=/dev/null',...args],{
    cwd:dir,env:{...env,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:'/dev/null'},
  });
  git('init','--quiet','--initial-branch=trial');
  const file=path.join(dir,'message.js');
  fs.writeFileSync(file,"export const message = 'Before 817';\n");
  git('add','--','message.js');
  git('-c','user.name=Next Fixture','-c','user.email=next@example.invalid','commit','--quiet','-m','Local snapshot 817');
  fs.writeFileSync(file,"export const message = 'After 817';\n");
}
// Run NEXT_LIVE_CASES=git,desktop NEXT_LIVE_WARNING=1 alongside the normal
// mux run to reproduce a warning regardless of the test machine's load.
const loadWarning=process.env.NEXT_LIVE_WARNING==='1'?'整机负载过高，外部进程持续占用资源':null;
async function sessionFiles({p,dir,width}) {
  const f=p.frames().find(frame=>frame.url().includes('/static/next/w/'));
  const tab=name=>f.getByRole('tab',{name,exact:true}).first();
  const touch=width<720;
  await tab('Git').click();
  await f.locator('.git-file-main[title="message.js"]').click();
  await f.locator('.gl-add .gl-text').filter({hasText:'After 817'}).waitFor();
  await f.locator('.gl-del .gl-text').filter({hasText:'Before 817'}).waitFor();
  await shot(p,'git-'+width);
  if(await f.locator('.git-diff-head button').first().isVisible() && touch)
    await f.locator('.git-diff-head button').first().click();
  await f.locator('.git-modes').getByRole('tab',{name:'历史'}).click();
  await f.locator('.git-commit-item').filter({hasText:'Local snapshot 817'}).click();
  await f.locator('.gl-add .gl-text').filter({hasText:'Before 817'}).waitFor();
  await tab('文件').click();
  const name='回传 '+width+'.txt';
  const data=Buffer.from('Looklook '+width+'\n上传与下载 ✓\r\n');
  const target=path.join(dir,name);
  const upload=f.locator('.term-files-tab:not([hidden]) .fb-tools').getByRole('button',{name:'上传文件',exact:true});
  const [choose]=await Promise.all([p.waitForEvent('filechooser'),upload.click()]);
  await choose.setFiles({name,mimeType:'text/plain',buffer:data});
  await waitFor(()=>fs.existsSync(target)&&data.equals(fs.readFileSync(target)),'user upload');
  const download=btn(f,'下载 '+name);
  await download.waitFor();
  if(loadWarning)await f.locator('.toasts > .toast').first().waitFor();
  const clear=await f.evaluate(()=>{
    const toast=document.querySelector('.toasts > .toast');
    const tools=document.querySelector('.term-files-tab:not([hidden]) .fb-tools');
    return !toast||toast.getBoundingClientRect().top>=tools.getBoundingClientRect().bottom;
  });
  assert.ok(clear,'upload feedback must leave the toolbar accessible');
  await shot(p,'upload-'+width);
  if(touch){
    await download.click();
    await btn(f,'保存或分享').waitFor();
    await shot(p,'mobile-queue-'+width);
  }
  const trigger=touch?btn(f,'保存或分享'):download;
  const [saved]=await Promise.all([p.waitForEvent('download'),trigger.click()]);
  assert.equal(saved.suggestedFilename(),name);
  assert.deepEqual(fs.readFileSync(await saved.path()),data);
  if(touch)await btn(f.locator('.dl-manager'),'关闭').click();
  await f.locator('.term-files-tab:not([hidden]) .fb-name-main').filter({hasText:'message.js'}).first().click();
  const code=f.locator('.cm-content[aria-label="message.js"]');
  await code.locator('.cm-line span').filter({hasText:'export'}).first().waitFor();
  if(!touch) {
    await code.click();
    await p.keyboard.press('Control+f');
    const field=f.locator('.cm-search input[name=search]');
    await field.pressSequentially('After 817',{delay:25});
    await code.locator('.cm-searchMatch').first().waitFor();
    await p.keyboard.press('Escape');
    await field.waitFor({state:'detached'});
  }
  const compare=f.locator('button[aria-label="对比"][aria-pressed]').first();
  if(loadWarning&&!touch)await f.getByText(loadWarning,{exact:true}).waitFor();
  await compare.click();
  await f.waitForFunction(()=>document.querySelector('.cm-merge-b')?.textContent.includes('Before 817'));
  if(loadWarning&&!touch)assert.ok(await f.getByText(loadWarning,{exact:true}).isVisible());
  await shot(p,'cm-merge-'+width);
  await compare.click();
  await f.locator('.cm-merge-b').waitFor({state:'detached'});
  assert.ok((await code.innerText()).includes('After 817'));
  await btn(f,'关闭预览').click();
  await tab('终端').click();
  assert.equal(fs.readFileSync(path.join(dir,'message.js'),'utf8'),"export const message = 'After 817';\n");
  console.log('✓ '+width+' real Git diff and history, code highlighting and merge, upload and byte-identical download');
}
async function openProjectDraft({p,root,dir,touch}) {
  await p.goto(root+'/static/next/');
  await p.waitForSelector('html.next-ready',{state:'attached'});
  if(touch)await btn(p,'打开导航').tap();
  await btn(p,'项目').click();
  const row=btn(p,path.basename(dir)).locator('..');
  await btn(row,'在此新建会话').click();
  const f=await waitFor(()=>p.frames().find(frame=>frame.url().includes('/static/next/w/')),'draft frame');
  await f.locator('.draft-input').first().waitFor();
  return f;
}

// Include upgraded sockets, which http.Server.closeAllConnections() skips.
// This listener belongs to the disposable Next trial only. Leave the real
// service and the model loopback up throughout the simulated outage.
function trialOutage(server) {
  const sockets=new Set();
  server.on('connection',socket=>{
    sockets.add(socket);
    socket.once('close',()=>sockets.delete(socket));
  });
  return async()=>{
    const {port}=server.address();
    const stopped=once(server,'close');
    for(const socket of sockets)socket.destroy();
    server.close();
    await stopped;
    // A pooled fetch can hit an old, just-closed socket (UND_ERR_SOCKET).
    // Require the OS to refuse a new connection to this exact listener.
    const probe=createConnection({host:ip,port,signal:AbortSignal.timeout(2000)});
    try {
      await assert.rejects(once(probe,'connect'),{code:'ECONNREFUSED'});
    } finally {
      probe.destroy();
    }
    return async()=>{
      server.listen(port,ip);
      await once(server,'listening');
    };
  };
}

// The selected cutoff is the very first question. A later exchange and the
// private draft must both be absent from the copy, with no new model request.
async function verifyCopy({p,f,root,id,width,unsent,prompt,input}) {
  const endpoint=target=>root+'/api/instances/'+target+'/chat/branch';
  const initial=await fetch(endpoint(id));
  const before=new Set((await instanceList(root)).map(item=>item.id));
  const source=f.locator('.chat-user:visible').filter({hasText:prompt}).first();
  await source.hover();
  const name='从这里复制会话';
  const action=btn(source,name);
  const missing=initial.status===404;
  if (!missing || await action.count()) {
    await action.click();
    const dialog=f.getByRole('dialog').filter({hasText:name});
    if(missing) {
      await dialog.getByText(/当前电脑或账号/).waitFor();
      assert.equal(await btn(dialog,name).count(),0);
      await p.keyboard.press('Escape');
      await dialog.waitFor({state:'hidden'});
    } else {
      assert.equal(initial.status,200);
      assert.equal(await initial.json(),null);
      await btn(dialog,name).click();
      const copy=await waitFor(async()=>(await instanceList(root)).find(x=>!before.has(x.id)),'one private copy',30000);
      assert.ok(copy.branch);
      assert.equal(copy.launch,'codex');
      assert.notEqual(copy.id,id);
      await p.waitForURL(new RegExp(copy.id));
      const read=await fetch(endpoint(copy.id));
      assert.ok(read.ok);
      const data=await read.json();
      assert.equal(data.from,id);
      assert.deepEqual(data.messages,[{role:'user',text:prompt}]);
      const history=f.locator('.chat-branch-history:visible').first();
      await history.locator('summary').click();
      await history.getByText(prompt,{exact:false}).first().waitFor();
      await shot(p,'branch-copy-'+width);
      await btn(history,'回到原会话').click();
      await p.waitForURL(new RegExp(id));
    }
  }
  await waitFor(async()=>await f.locator(input).first().inputValue()===unsent,'retained draft after branch check');
  const extras=(await instanceList(root)).filter(x=>!before.has(x.id));
  assert.equal(extras.length,missing?0:1);
  console.log('✓ '+width+(missing?' missing branch API keeps original session and draft':' copied exactly one question without later history or the draft, returned to original input'));
}

async function chatRoundTrip({browser,root,classic,dir,post,provider,width,outage,quick}) {
  const touch=width<720;
  const p=await browser.newPage({viewport:{width,height:870},hasTouch:touch,isMobile:touch,locale:'zh-CN'});
  const {prompts,answers,turns}=provider;
  const start=turns.length;
  const before=new Set((await instanceList(root)).map(item=>item.id));
  const errors=[];
  p.context().on('page',page=>page.on('pageerror',e=>errors.push(e.message)));
  p.on('pageerror',e=>errors.push(e.message));
  p.setDefaultTimeout(45000);
  let id,old;
  try {
    let f;
    if (quick) {
      f=await openProjectDraft({p,root,dir,touch});
    } else {
      await p.goto(root+'/static/next/');
      await p.waitForSelector('html.next-ready',{state:'attached'});
      await btn(p,'新会话').click();
      f=await waitFor(()=>p.frames().find(frame=>frame.url().includes('/static/next/w/')),'draft frame');
      const picker=f.locator('.draft-ppick');
      await picker.waitFor();
      const folder=picker.locator('[role=option]').filter({has: f.locator('.ppick-name',{hasText:path.basename(dir)})}).first();
      await folder.waitFor();
      assert.equal(await folder.getAttribute('title'),dir);
      assert.equal(await picker.getByText('随手聊',{exact:true}).count(),0);
      await shot(p,'legacy-folder-'+width);
      await folder.click();
    }
    await f.locator('.draft-seg-tools').getByText('Codex',{exact:true}).click();
    const full=f.locator('.draft-full[aria-pressed=true]');
    if(await full.isVisible())await full.click();
    await f.locator('.draft-input').fill(prompts[0]);
    const go=f.locator('.draft-go:enabled');
    await go.waitFor();
    assert.ok(!/安装|install/i.test(await go.getAttribute('aria-label')),'requires an installed Codex CLI');
    await go.click();
    const created=await waitFor(async()=>(await instanceList(root)).find(i=>!before.has(i.id)),'new chat on gateway');
    assert.equal(created.launch,'codex');
    assert.match(created.id,/^[a-z2-7]{8}$/);
    id=created.id;
    assert.equal(created.workdir,dir);
    assert.equal((await instanceList(root)).filter(i=>!before.has(i.id)).length,1);
    await p.waitForURL(new RegExp(id));
    await f.getByText(answers[0],{exact:true}).first().waitFor();
    assert.deepEqual(turns.slice(start),[0]);
    await shot(p,'codex-next-'+width);
    const tabTip=f.locator(':is(.term-tabs,.term-tabbar) > .tip-pop:visible').first();
    const hadTip=await tabTip.isVisible();
    const activate=target=>touch?target.tap():target.click();
    const input='.chat-input-box > textarea:visible';
    const unsent='这句先不发，留在 Next。';
    await activate(btn(p,'专注阅读'));
    await p.getByText(answers[0],{exact:true}).first().waitFor();
    await f.getByText(answers[0],{exact:true}).first().waitFor({state:'hidden'});
    await tabTip.waitFor({state:'hidden'});
    await activate(f.locator(input).first());
    await f.locator(input).first().fill(unsent);
    await shot(p,'codex-focus-'+width);
    await activate(btn(p,'完整对话'));
    await f.getByText(answers[0],{exact:true}).first().waitFor();
    if(hadTip){
      await tabTip.waitFor();
      await btn(tabTip,'知道了').click();
    }
    assert.equal(await f.locator(input).first().inputValue(),unsent);
    const recover=await outage?.();
    [old]=await Promise.all([p.context().waitForEvent('page'),btn(p,'经典版').click()]);
    old.setDefaultTimeout(40000);
    await old.waitForURL(classic+'/*/'+id+'*');
    await old.getByText(answers[0],{exact:true}).first().waitFor();
    assert.equal(await old.locator(input).first().inputValue(),'');
    await old.locator(input).first().fill(prompts[1]);
    await old.locator('.chat-send:not(.chat-stop):visible').first().click();
    await old.getByText(answers[1],{exact:true}).first().waitFor();
    await shot(old,'codex-classic-'+width);
    const canonicalClassic=old.url();
    await recover?.();
    await old.close();
    await p.bringToFront();
    await f.getByText(answers[1],{exact:true}).first().waitFor();
    await p.reload();
    await p.waitForSelector('html.next-ready',{state:'attached'});
    f=p.frames().find(frame=>frame.url().includes('/static/next/w/'));
    for(const text of answers)await f.getByText(text,{exact:true}).first().waitFor();
    await waitFor(async()=>await f.locator(input).first().inputValue()===unsent,'retained unsent Next draft');
    assert.deepEqual(turns.slice(start),[0,1]);
    assert.deepEqual(errors,[]);
    const hint=f.getByRole('button',{name:'知道了',exact:true}).first();
    if(await hint.isVisible())await hint.click();
    await shot(p,'codex-return-'+width);
    if(process.env.NEXT_OPEN_COMPARE) {
      await require('./open-conversation.cjs')({
        browser,urls:{Classic:canonicalClassic,Next:p.url()},id,width,answer:answers[1],
        repeats:Number(process.env.NEXT_OPEN_COMPARE),
      });
      assert.deepEqual(turns.slice(start),[0,1]);
      assert.equal(await f.locator(input).first().inputValue(),unsent);
    }
    if(process.env.NEXT_LIVE_BRANCH==='1' && !touch) {
      await verifyCopy({p,f,root,id,width,unsent,prompt:prompts[0],input});
      assert.deepEqual(turns.slice(start),[0,1]);
      assert.deepEqual(errors,[]);
    }
    console.log('✓ '+width+' real Codex CLI, offline model, Next → reader → '+(recover?'Next listener stopped → ':'')+
      'Classic follow-up → Next reload, two turns exactly once, private draft restored');
  }catch(e){
    console.error('Offline turns',turns.slice(start),errors);
    await shot(old&&!old.isClosed()?old:p,'codex-error-'+width);
    throw e;
  }finally{
    if(old&&!old.isClosed())await old.close();
    await p.close();
    if(id)await post('instances/'+id+'/stop',{});
  }
}

async function instanceList(root) {
  const res=await fetch(root+'/api/instances',{signal:AbortSignal.timeout(8000)});
  assert.ok(res.ok,'Cannot inspect the isolated gateway');
  return (await res.json()).items;
}

async function createInProject({browser,root,dir,width,post}) {
  const touch=width<720;
  const p=await browser.newPage({viewport:{width,height:870},hasTouch:touch,isMobile:touch,locale:'zh-CN'});
  p.setDefaultTimeout(24000);
  let id;
  const before=new Set((await instanceList(root)).map(item=>item.id));
  const created=async()=> (await instanceList(root)).filter(item=>!before.has(item.id));
  const errors=[];
  p.on('pageerror',e=>errors.push(e.message));
  try{
    const f=await openProjectDraft({p,root,dir,touch});
    const draft='这个草稿只属于当前项目 '+width;
    await f.locator('.draft-input').fill(draft);
    await shot(p,'project-draft-'+width);
    // Production can multiplex all mutations over one WebSocket. Verify the
    // resulting session on the gateway regardless of the transport used.
    await f.locator('.draft-seg-shell').click();
    const result=await waitFor(async()=>(await created())[0],'new session on gateway');
    assert.match(result.id,/^[a-z2-7]{8}$/);
    id=result.id;
    assert.equal(result.workdir,dir);
    await p.waitForURL(new RegExp(id));
    const term=await waitFor(()=>p.frames().find(fr=>fr.url().includes('/i/'+id+'/')),'created terminal');
    await term.waitForFunction(()=>!!window.term);
    const tip=f.locator('.files-tip-actions button').first();
    if(await tip.isVisible())await tip.click();
    await delay(600);
    if(touch) {
      const keyboard=btn(f,'弹出键盘');
      if(await keyboard.isVisible())await keyboard.tap();
    }else await term.locator('body').click({position:{x:70,y:160}});
    const name='project-'+id;
    await p.keyboard.type('pwd > '+name,{delay:21});
    await p.keyboard.press('Enter');
    const file=path.join(dir,name);
    await waitFor(()=>fs.existsSync(file)&&fs.readFileSync(file,'utf8').trim()===dir,'correct project directory');
    await shot(p,'project-session-'+width);
    const creates=await created();
    assert.equal(creates.length,1);
    assert.equal(creates[0].launch,'shell');
    assert.equal(creates[0].workdir,dir);
    assert.ok(!JSON.stringify(creates).includes(draft));
    const restored=await openProjectDraft({p,root,dir,touch});
    assert.equal(await restored.locator('.draft-input').first().inputValue(),draft);
    assert.deepEqual(errors,[]);
    console.log('✓ '+width+' new Shell in selected project, single creation, correct cwd, unsent draft restored');
  }catch(e){await shot(p,'project-failure-'+width);throw e}
  finally{
    await p.close();
    if(id)await post('instances/'+id+'/stop',{});
  }
}

async function session({browser,root,classic,id,dir,width,files=false}) {
  const touch=width<720;
  const cycles=Number(process.env.NEXT_SWITCH_CYCLES||1);
  assert.ok(Number.isSafeInteger(cycles)&&cycles>0);
  const context=await browser.newContext({viewport:{width,height:870},hasTouch:touch,isMobile:touch,locale:'zh-CN'});
  // Exercise the browser download fallback without ever opening a system share target.
  if(files&&touch)await context.addInitScript(()=>Object.defineProperty(navigator,'share',{value:undefined}));
  context.setDefaultTimeout(24000);
  const errors=[];
  context.on('page',p=>p.on('pageerror',e=>errors.push(e.message)));
  const p=await context.newPage();
  if(loadWarning&&files&&!touch) {
    // Only the workspace needs HTTP fallback to intercept the resource poll.
    // The terminal iframe still talks to the actual shell over WebSocket.
    await p.addInitScript(()=>{
      if(location.pathname.startsWith('/static/next/w/'))window.WebSocket=undefined;
    });
    await p.route('**/api/resource/status*',r=>r.fulfill({
      json:{alerts:[{title:loadWarning,severity:'critical'}]},
    }));
  }
  const marker=Date.now().toString();
  let shell;
  const input=async(page,step)=>{
    const child=await waitFor(()=>page.frames().find(f=>f.url().includes('/i/'+id+'/')),'terminal frame');
    await child.waitForFunction(()=>!!window.term);
    await delay(750);
    const name='verify-'+step+'-'+marker;
    for(const f of page.frames()) {
      const tip=f.locator('.files-tip-actions button').first();
      if(await tip.isVisible())await tip.click();
    }
    if(touch) {
      const keyboard=btn(child.parentFrame(),'弹出键盘');
      if (await keyboard.isVisible())await keyboard.tap();
      await delay(250);
    }else{
      await child.locator('body').click({position:{x:70,y:160}});
      // A delayed fallback link must not take focus after returning to Next.
      // Check the very first click without a second attempt or a forced focus.
      if(step>1&&page===p)assert.equal(await child.evaluate(
        ()=>document.hasFocus() && document.activeElement===window.term.textarea
      ),true,'terminal focused on first click after returning');
    }
    await page.keyboard.type((step===1?'trial='+marker+'; ':'')+'echo "$trial $$" >> '+name,{delay:21});
    await page.keyboard.press('Enter');
    const result=path.join(dir,name);
    await waitFor(()=>fs.existsSync(result)&&fs.readFileSync(result,'utf8').endsWith('\n'),'shell output in '+name);
    const value=fs.readFileSync(result,'utf8');
    if(step===1){
      assert.match(value,new RegExp('^'+marker+' [0-9]+\\n$'));
      shell=value;
    }
    assert.equal(value,shell,'same variable and PID after step '+step);
  };
  try{
    await p.goto(root+'/static/next/');
    if(touch)await btn(p,'打开导航').tap();
    await btn(p,'终端接力验证').click();
    await p.waitForURL(new RegExp(id));
    await input(p,1);
    await shot(p,'session-'+width);
    if(files)await sessionFiles({p,dir,width});
    let old;
    for(let round=1;round<=cycles;round++){
      if(!old || old.isClosed()){
        [old]=await Promise.all([context.waitForEvent('page'),btn(p,'经典版').click()]);
      }else await old.bringToFront();
      await old.waitForURL(classic+'/*/'+id+'*');
      await input(old,round*2);
      if(round===1)await shot(old,'classic-'+width);
      if(process.env.NEXT_CLOSE_CLASSIC==='1'||round%2===0)await old.close();
      await p.bringToFront();
      await input(p,round*2+1);
    }
    for(let step=1;step<=cycles*2+1;step++){
      assert.equal(fs.readFileSync(path.join(dir,'verify-'+step+'-'+marker),'utf8'),shell);
    }
    assert.deepEqual(errors,[]);
    console.log('✓ '+width+' Next → Classic → Next, same PID and shell variable across '+cycles+' round trips');
  }catch(e){
    await shot(p,'session-failure');
    console.error(p.frames().map(f=>f.url().split('?')[0]),errors);
    throw e;
  }finally{await context.close()}
}

// Exercise the real router and lazy-loaded tools. This only reads our
// disposable local service. No remote provider or login is contacted.
async function tools({browser,root,classic,width,dir}) {
  const touch=width<720;
  const p=await browser.newPage({viewport:{width,height:860},hasTouch:touch,isMobile:touch,locale:'zh-CN'});
  const errors=[];
  p.setDefaultTimeout(22000);
  p.on('pageerror',e=>errors.push(e.message));
  await p.route('**/*',r=>{
    const u=new URL(r.request().url());
    if(![root,classic].includes(u.origin))return r.abort();
    return r.continue();
  });
  const go=async(name,route,section='tools')=>{
    if(touch)await btn(p,'打开导航').click();
    if(section==='tools' && !await btn(p,'返回会话').isVisible())await btn(p,'工具').click();
    if(section==='project'){
      if(await btn(p,'返回会话').isVisible())await btn(p,'返回会话').click();
      await btn(p,'项目').click();
    }
    await btn(p,name).click();
    await p.waitForFunction(target=>{
      const loc=new URL(location.href).searchParams.get('at');
      return loc===target || loc?.startsWith(target+'?');
    },route);
    const f=p.frames().find(frame=>frame.url().includes('/static/next/w/'));
    assert.ok(f,route);
    await f.waitForFunction(target=>location.pathname.slice('/static/next/w'.length)===target.split('#')[0] &&
      !!document.getElementById('root')?.innerText?.trim(),route);
    await p.waitForTimeout(300);
    assert.deepEqual(errors,[],name);
    if(process.env.NEXT_DEBUG)console.log(name,route);
    return f;
  };
  try {
    await p.goto(root+'/static/next/');
    await p.waitForSelector('html.next-ready',{state:'attached'});
    await go('任务','/tasks','main');
    await go('助理','/assistant','main');
    const workbenches=await go('工作台','/workbenches');
    const wb=workbenches.locator('.wb-page');
    const missingWorkbench=(await fetch(classic+'/api/workbenches')).status===404;
    if(missingWorkbench) {
      await wb.getByText(/暂不支持工作台/).waitFor();
      assert.doesNotMatch(await wb.innerText(),/HTTP 404|暂无运行记录|立即发起/);
    } else {
      await wb.locator('.wb-run-list').waitFor();
    }
    await shot(p,'workbench-'+width);
    await go('浏览器','/browser');
    await go('历史','/history');
    const project=await go(path.basename(dir),'/project','project');
    assert.equal(new URL(project.url()).searchParams.get('w'),dir);
    const docs=await go('文档','/docs');
    assert.equal(new URL(docs.url()).searchParams.get('w'),dir);
    await go('SSH 主机','/ssh');
    await go('系统','/system');
    await go('文件','/files');
    await go('设置','/settings');
    await go('电脑','/devices');
    await go('账号','/account');
    await go('会员','/membership');
    await go('成员','/members');
    const ai=await go('AI 工具','/ai');
    const translator=ai.locator('#translator');
    const missingTranslator=(await fetch(classic+'/api/translator/config')).status===404;
    if(missingTranslator)await translator.getByText(/暂不支持翻译官/).waitFor();
    else await translator.locator('.tr-current').waitFor();
    assert.doesNotMatch(await translator.innerText(),/正在加载翻译官配置|内容不存在/);
    await translator.evaluate(card=>card.scrollIntoView({block:'start',behavior:'instant'}));
    await shot(p,'translator-'+width);
    console.log('✓ '+width+' Workbenches and Translator match the gateway ('+
      [missingWorkbench,missingTranslator].map(x=>x?'unavailable':'supported').join(', ')+')');
    const about=await go('帮助与反馈','/settings#about');
    const version=require('../shell/nsh.json').version;
    await about.getByText('Looklook Next '+version,{exact:true}).waitFor();
    if(version==='1.0.10')await about.getByText('工作区 1.0.10-r1',{exact:true}).waitFor();
    await shot(p,'about-'+width);
    assert.deepEqual(errors,[]);
    console.log('✓ '+width+' tools, project and docs, settings, account and version handoff');
  }catch(e) {
    await shot(p,'tools-failure');
    console.error('Tool navigation:',p.url(),errors,p.frames().map(f=>f.url().split('?')[0]));
    throw e;
  }finally{await p.close()}
}

// This isolated, signed-out service has no other computers. A pending
// remote request must fail even if there is a real file here at that path.
async function removedDevice({root,home}){
  const file=path.join(home,'device-scope.txt');
  const text='only on this computer';
  fs.writeFileSync(file,text);
  const url=root+'/api/fs/download?path='+encodeURIComponent(file);
  const get=async (href,headers={})=>fetch(href,{headers,signal:AbortSignal.timeout(6000)});
  const local=await get(url);
  assert.equal(local.status,200);
  assert.equal(await local.text(),text);
  for(const [href,headers] of [[url,{'X-LL-Device':'old-peer'}],[url+'&__lldev=old-peer',{}]]){
    const reply=await get(href,headers);
    assert.equal(reply.status,409,'removed computer must not fall back to a local download');
    assert.equal((await reply.json()).error.code,'DEVICE_OFFLINE');
  }
  const write=await fetch(root+'/api/fs/write',{method:'POST',
    headers:{'X-LL-Device':'old-peer','X-Looklook-Client':'1','Content-Type':'application/json'},
    body:JSON.stringify({path:file,content:'remote content'}),signal:AbortSignal.timeout(6000)});
  assert.equal(write.status,409);
  assert.equal(fs.readFileSync(file,'utf8'),text);
  console.log('✓ removed computer refuses remote reads and writes, same-name local file unchanged');
}

// Browser sharing normally opens a system picker. Record only the synthetic
// test file at that boundary. Never send anything outside the test page.
async function shareRevision({browser,root,home}) {
  const name='share-revision.txt';
  const file=path.join(home,name);
  const first='before edit',same='new content',next='after edit from Classic';
  fs.writeFileSync(file,first);
  const p=await browser.newPage({locale:'zh-CN',viewport:{width:390,height:840},isMobile:true,hasTouch:true});
  p.setDefaultTimeout(22000);
  const errors=[];
  p.on('pageerror',e=>errors.push(e.message));
  await p.addInitScript(()=>{
    window.WebSocket=undefined;
    window.samples=[];
    window.refusals=[];
    Object.defineProperty(navigator,'canShare',{value:data=>data.files.length===1});
    Object.defineProperty(navigator,'share',{value:async data=>{
      const [file]=data.files;
      window.samples.push([file.name,await file.text()]);
      const reason=window.refusals.shift();
      if(reason)throw new DOMException('Share sheet test',reason);
    }});
  });
  let transfers=0;
  let resume;
  const gate=new Promise(resolve=>{resume=resolve});
  let slow=false;
  await p.route('**/api/fs/download?**',async r=>{
    if(new URL(r.request().url()).searchParams.get('path')!==file)return r.continue();
    transfers++;
    if(slow)await gate;
    await r.continue().catch(()=>{});
  });
  try{
    await p.goto(root+'/static/next/?at=%2Ffiles');
    await p.waitForSelector('html.next-ready',{state:'attached'});
    const f=p.frames().find(f=>f.url().includes('/static/next/w/'));
    await f.getByText(name,{exact:true}).first().click();
    await f.locator('.cm-content').first().waitFor();
    const share=btn(f.locator('.fb-preview-wrap'),'分享');
    await share.click();
    await f.waitForFunction(()=>window.samples.length===1);
    assert.deepEqual(await f.evaluate(()=>window.samples),[[name,first]]);
    fs.writeFileSync(file,same);
    await share.click();
    await f.waitForFunction(()=>window.samples.length===2);
    assert.deepEqual(await f.evaluate(()=>window.samples),[[name,first],[name,same]]);
    fs.writeFileSync(file,next);
    await f.waitForFunction(s=>document.querySelector('.cm-content')?.innerText.includes(s),next);
    await share.click();
    await f.waitForFunction(()=>window.samples.length===3);
    assert.deepEqual(await f.evaluate(()=>window.samples.at(-1)),[name,next]);
    assert.equal(transfers,3);
    await f.evaluate(()=>{window.refusals=['NotAllowedError','NotAllowedError','AbortError']});
    await share.click();
    await btn(f,'分享这份副本').waitFor();
    await shot(p,'share-retry');
    await btn(f,'分享这份副本').click();
    await f.waitForFunction(()=>window.samples.length===5);
    assert.equal(transfers,4);
    await share.click();
    await f.waitForFunction(()=>window.samples.length===6);
    assert.equal(transfers,5);
    slow=true;
    await share.click();
    await waitFor(()=>transfers===6,'manual share download');
    assert.equal(await share.isDisabled(),true);
    await f.evaluate(()=>{
      Object.defineProperty(document,'hidden',{value:true,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    });
    resume();
    await f.evaluate(()=>{
      Object.defineProperty(document,'hidden',{value:false,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await f.waitForFunction(()=>!document.getElementById('root').inert);
    await p.waitForTimeout(300);
    assert.equal(await f.evaluate(()=>window.samples.length),6);
    assert.deepEqual(errors,[]);
    console.log('✓ phone share uses fresh disk bytes, explicit snapshot retry once and no sharing after leaving');
  }finally{resume();await p.close()}
}

async function editorSafety({browser,root,home}) {
  const target=path.join(home,'two-tabs.txt');
  fs.writeFileSync(target,'original');
  // The first write is 15 B. Only the second (21 B) moves past this row.
  fs.writeFileSync(path.join(home,'sort-neighbor.txt'),'123456789012345678');
  const context=await browser.newContext({locale:'zh-CN',viewport:{width:1340,height:840}});
  // Both windows share the same HTTP/1.1 connection pool when WebSocket is unavailable.
  await context.addInitScript(()=>{window.WebSocket=undefined});
  context.setDefaultTimeout(24000);
  const a=await context.newPage(),b=await context.newPage();
  const errors=[];
  let release;
  const gate=new Promise(resolve=>{release=resolve});
  let releaseListing;
  const delayedListing=new Promise(resolve=>{releaseListing=resolve});
  const both=[a,b];
  both.forEach(p=>p.on('pageerror',e=>errors.push(e.message)));
  const frame=p=>p.frames().find(f=>f.url().includes('/static/next/w/'));
  const open=async p=>{
    await p.bringToFront();
    await p.goto(root+'/static/next/?at=%2Ffiles');
    await p.waitForSelector('html.next-ready',{state:'attached'});
    const f=frame(p);
    // A narrow list moves the size under the name once the preview opens.
    // Sort before opening, as a user would, and check the persisted order.
    const size=f.locator('.fb-head .fb-c-size');
    await size.waitFor();
    if(await size.getAttribute('aria-sort')!=='descending')await size.click();
    await f.getByText('two-tabs.txt',{exact:true}).first().click();
    await btn(f,'编辑').waitFor();
    return f;
  };
  const cm=f=>f.locator('.cm-content[contenteditable=true]').first();
  const add=async(f,text)=>{
    await f.page().bringToFront();
    await cm(f).click();
    await f.page().keyboard.press('Control+End');
    await f.page().keyboard.type(text,{delay:30});
    await f.waitForFunction(s=>document.querySelector('.cm-content')?.innerText.includes(s),text);
  };
  const backups=async f=>f.evaluate(()=>new Promise((resolve,reject)=>{
    const r=indexedDB.open('looklook.next.ll-drafts');
    r.onsuccess=()=>{
      const read=r.result.transaction('drafts').objectStore('drafts').getAll();
      read.onsuccess=()=>{r.result.close();resolve(read.result.map(row=>row.text))};
      read.onerror=()=>reject(read.error);
    };
    r.onerror=()=>reject(r.error);
  }));
  try {
    let fa=await open(a);
    const fb=await open(b);
    await a.bringToFront();
    await btn(fa,'编辑').click();
    await add(fa,'-from-A');
    await waitFor(async()=> (await backups(fa)).includes('original-from-A'),'tab A backup');
    await b.bringToFront();
    await btn(fb,'编辑').click();
    await btn(fb,'取消').click();
    await btn(fb,'编辑').waitFor();
    assert.ok((await backups(fb)).includes('original-from-A'));
    await btn(fb,'编辑').click();
    await add(fb,'-from-B');
    await waitFor(async()=> (await backups(fb)).includes('original-from-B'),'tab B backup');
    fa=await open(a);
    await fa.locator('.fv-drafts .fv-bar').nth(1).waitFor();
    await shot(a,'parallel-files');
    await fa.locator('.fv-bar').filter({hasText:'original-from-A'}).getByText('恢复',{exact:true}).click();
    assert.equal(await cm(fa).innerText(),'original-from-A');
    const row=fa.locator('.fb-row[data-name="two-tabs.txt"]');
    const listedSize=async()=> (await row.locator('.fb-c-size:visible, .fb-sub:visible').innerText()).split(' · ').at(-1);
    const relativeOrder=async()=>row.evaluate(el=>{
      const neighbor=el.closest('.fb-list').querySelector('.fb-row[data-name="sort-neighbor.txt"]');
      return Math.sign(Number(el.dataset.idx)-Number(neighbor.dataset.idx));
    });
    assert.equal(await fa.locator('.fb-head .fb-c-size').getAttribute('aria-sort'),'descending');
    const previousIndex=await row.getAttribute('data-idx');
    assert.notEqual(previousIndex,null);
    assert.equal(await relativeOrder(),1);
    assert.ok(await row.evaluate(el=>el.classList.contains('cursor')));
    let writes=0;
    await a.route('**/api/fs/write*',async r=>{
      const sent=r.request().postDataJSON();
      assert.equal(sent.path,target);
      const n=++writes;
      const response=await r.fetch();
      if(n===1)await gate;
      await r.fulfill({response});
    });
    await btn(fa,'保存').click();
    const normalize=btn(fa,'统一成 LF');
    await waitFor(async()=>writes>0||await normalize.isVisible(),'line endings or first request');
    if(await normalize.isVisible())await normalize.click();
    await waitFor(()=>fs.readFileSync(target,'utf8')==='original-from-A','first write');
    assert.equal(writes,1);
    await add(fa,'-later');
    release();
    await btn(fa,'保存').waitFor();
    await fa.locator('.fv-unsaved').waitFor();
    assert.equal(await cm(fa).innerText(),'original-from-A-later');
    assert.equal(fs.readFileSync(target,'utf8'),'original-from-A');
    await waitFor(async()=> (await backups(fa)).includes('original-from-A-later'),'post-save backup');
    await waitFor(async()=>await listedSize()==='15 B','first confirmed file size');
    assert.equal(await relativeOrder(),1,'15 B still follows the 18 B file');
    // Let a directory refresh see the first saved file but hold the
    // response until the second write has been confirmed and rendered.
    let captured;
    await a.route('**/api/fs/list?**',async r=>{
      const response=await r.fetch();
      const reply=await response.json();
      captured=reply.entries.find(x=>x.name==='two-tabs.txt')?.size;
      await delayedListing;
      await r.fulfill({response}).catch(()=>{});
    },{times:1});
    await btn(fa.locator('.fb-tools'),'刷新').click();
    await waitFor(()=>captured!==undefined,'earlier directory response');
    assert.equal(captured,15);
    const loading=fa.locator('.fb-list[aria-busy=true]');
    await loading.waitFor();
    await btn(fa,'保存').click();
    await btn(fa,'编辑').waitFor();
    assert.equal(writes,2);
    assert.equal(fs.readFileSync(target,'utf8'),'original-from-A-later');
    assert.equal(await row.getAttribute('aria-selected'),'true');
    const diskSize=fs.statSync(target).size+' B';
    assert.equal(diskSize,'21 B');
    await waitFor(async()=>await listedSize()===diskSize,'second confirmed file size');
    releaseListing();
    await loading.waitFor({state:'hidden'});
    assert.equal(await listedSize(),diskSize,'an earlier directory response replaced newer confirmed metadata');
    assert.equal(await relativeOrder(),-1,'21 B precedes the 18 B file');
    assert.notEqual(await row.getAttribute('data-idx'),previousIndex);
    assert.ok(await row.evaluate(el=>el.classList.contains('cursor')));
    assert.equal(await row.getAttribute('aria-selected'),'true');
    await shot(a,'after-refresh');
    await waitFor(async()=>JSON.stringify(await backups(fa))===JSON.stringify(['original-from-B']),'only tab B remains');
    console.log('✓ independent file drafts in two tabs, discard, recovery and editing while a save is in flight');

    await btn(fa,'编辑').click();
    const editorPart=/\/nsh-editor\.[a-f0-9]+\.wasm$/;
    let loads=0;
    await a.route(editorPart,r=>++loads===1?r.fulfill({status:503,body:'offline'}):r.continue());
    await Promise.all([a.waitForRequest(editorPart),btn(a,'代码').click()]);
    await a.getByText('代码编辑器加载失败',{exact:true}).waitFor();
    assert.equal(await cm(fa).innerText(),'original-from-A-later');
    assert.equal(await a.locator('iframe[title*="工作区"]').evaluate(el=>el.inert),false);
    assert.equal(writes,2);
    await shot(a,'editor-part-retry');
    await btn(a,'重试').click();
    await btn(a,'应用到草稿').waitFor();
    assert.ok(loads>=2);
    await btn(a,'返回文件').click();
    await btn(a,'应用到草稿').waitFor({state:'hidden'});
    assert.equal(writes,2);
    console.log('✓ failed on-demand editor load leaves CodeMirror usable, retry reopens without writing');
    await btn(a,'代码').click();
    await btn(a,'应用到草稿').waitFor();
    await a.mouse.click(128,66);
    await a.keyboard.press('Control+End');
    await a.keyboard.type('-guarded',{delay:30});
    await a.waitForTimeout(300);
    let offline=true;
    await a.route('**/api/status*',r=>offline?r.fulfill({status:502,json:{error:{code:'NETWORK'}}}):r.continue());
    const hidden=hide=>fa.evaluate(hide=>{
      Object.defineProperty(document,'hidden',{value:hide,configurable:true});
      document.dispatchEvent(new Event('visibilitychange'));
    },hide);
    await hidden(true);
    await hidden(false);
    const retry=fa.locator('dialog.next-reconnect button');
    await retry.waitFor();
    await a.waitForFunction(()=>!document.querySelector('iframe[title*="工作区"]').inert);
    await shot(a,'editor-reconnect');
    offline=false;
    await retry.click();
    await btn(a,'应用到草稿').click();
    await fa.waitForFunction(()=>document.querySelector('.cm-content')?.innerText.includes('-guarded'));
    assert.equal(writes,2);
    assert.equal(fs.readFileSync(target,'utf8'),'original-from-A-later');
    assert.deepEqual(errors,[]);
    console.log('✓ editor interrupted by an offline identity check, reconnect is clickable and unsaved edits survive');
    await waitFor(async()=> (await backups(fa)).some(text=>text.endsWith('-guarded')),'offline edit backup');
    await b.close();
    fa=await open(a);
    const older=fa.locator('.fv-bar').filter({hasText:'original-from-B'});
    await older.getByText('恢复',{exact:true}).click();
    await btn(fa,'用我的覆盖').waitFor();
    assert.equal(await cm(fa).innerText(),'original-from-B');
    assert.equal(await btn(fa,'保存').isDisabled(),true);
    await add(fa,'-revised');
    await cm(fa).press('Control+s');
    await fa.waitForTimeout(300);
    assert.equal(writes,2);
    await btn(fa,'对比磁盘上的').click();
    await btn(fa,'看自己的修改').waitFor();
    await btn(fa,'看自己的修改').click();
    assert.equal(await cm(fa).innerText(),'original-from-B-revised');
    await cm(fa).press('Control+z');
    await fa.waitForFunction(()=>!document.querySelector('.cm-content')?.innerText.includes('-revised'));
    await cm(fa).press('Control+Shift+z');
    assert.equal(await cm(fa).innerText(),'original-from-B-revised');
    await btn(fa,'对比磁盘上的').click();
    await btn(fa,'看自己的修改').waitFor();
    fs.writeFileSync(target,'a third edit on disk');
    await btn(fa,'用我的覆盖').click();
    const eol=btn(fa,'统一成 LF');
    await waitFor(async()=>writes>2 || await eol.isVisible(),'new conflict or line ending confirmation');
    if(await eol.isVisible())await eol.click();
    await fa.locator('.fv-bar-warn').filter({hasText:'在你编辑的时候被别处改了，没有保存'}).waitFor();
    await shot(a,'disk-recheck');
    assert.equal(writes,3);
    assert.equal(fs.readFileSync(target,'utf8'),'a third edit on disk');
    const reads='**/api/fs/read?**';
    await a.route(reads,r=>r.fulfill({status:503,json:{error:{code:'NETWORK'}}}),{times:1});
    await btn(fa,'用磁盘上的').click();
    await fa.getByText(/读取磁盘版本失败，本地修改已保留/).first().waitFor();
    assert.equal(await cm(fa).innerText(),'original-from-B-revised');
    await waitFor(async()=> (await backups(fa)).includes('original-from-B-revised'),'failed disk read keeps the draft');
    await shot(a,'disk-read-failed');
    let diskRead,finish;
    const waiting=new Promise(resolve=>{finish=resolve});
    await a.route(reads,async r=>{
      diskRead=await r.fetch();
      await waiting;
      await r.fulfill({response:diskRead});
    },{times:1});
    try{
      await btn(fa,'用磁盘上的').click();
      await waitFor(()=>!!diskRead,'pending read before restoring disk version');
      await add(fa,'-late');
    }finally{finish()}
    await fa.getByText(/读取期间你又修改了内容/).first().waitFor();
    assert.equal(await cm(fa).innerText(),'original-from-B-revised-late');
    assert.equal(writes,3);
    await cm(fa).press('Control+z');
    await fa.waitForFunction(()=>document.querySelector('.cm-content')?.innerText==='original-from-B-revised');
    console.log('✓ size reorders only the selected file, disk read failure and delayed replacement preserve edits');
    await btn(fa,'对比磁盘上的').click();
    await btn(fa,'看自己的修改').waitFor();
    await btn(fa,'用我的覆盖').click();
    await btn(fa,'编辑').waitFor();
    assert.equal(writes,4);
    assert.equal(fs.readFileSync(target,'utf8'),'original-from-B-revised');
    await waitFor(async()=> (await backups(fa)).some(text=>text.endsWith('-guarded')),'independent backup after explicit replacement');
    assert.deepEqual(errors,[]);
    console.log('✓ restoring an older draft requires review. Another change after comparison requires a fresh decision');
  }catch(e) {
    await shot(a,'editor-safety-failure');
    console.error('Editor state:',(await frame(a)?.locator('body').innerText())?.slice(-315),errors);
    throw e;
  }finally{releaseListing();release();await context.close()}
}

async function files({browser,root,home}) {
  const file=path.join(home,'sample.js');
  const original="const stage = 'test';\n";
  fs.writeFileSync(file,original);
  fs.writeFileSync(path.join(home,'alternate.js'),'// unchanged\n');
  fs.writeFileSync(path.join(home,'diagram.md'),'# Diagram\n\n'+String.fromCharCode(96).repeat(3)+'mermaid\ngraph LR; A[BEGIN817] --> B[END817];\n'+String.fromCharCode(96).repeat(3)+'\n');
  const media=fixtures && fs.existsSync(path.join(fixtures,'file.webm'));
  fs.writeFileSync(path.join(home,'trial.css'),'body{background-color:rgb(213, 246, 228);font:22px system-ui;padding:22px}');
  fs.writeFileSync(path.join(home,'preview.html'),`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="trial.css"><body>
    <h1>HTML-817</h1><p id="result">Checking…</p>
    <script>
      let blocked=false;
      try { parent.document.getElementById("root"); } catch { blocked=true; }
      document.querySelector('#result').textContent=blocked?'Sandbox isolated':'Unexpected access';
    </script></body>`);
  if(fixtures)for(const ext of ['docx','xlsx','pptx','pdf',...(media?['webm']:[])])fs.copyFileSync(path.join(fixtures,'file.'+ext),path.join(home,'file.'+ext));
  const p=await browser.newPage({viewport:{width:1440,height:900},locale:'zh-CN'});
  if (process.env.NEXT_NO_PDF_VIEWER)await p.addInitScript(()=>Object.defineProperty(navigator,'pdfViewerEnabled',{value:false}));
  p.setDefaultTimeout(30000);
  const errors=[];
  let saves=0;
  p.on('pageerror',e=>errors.push(e.message));
  // Count both transports without logging or retaining any file content.
  const {decodeCarrier,parseFrame,OP_MSG,FRAME_CTL}=await import('../../src-ui/shared/llmux.js');
  const record=(method,url)=>{if(method==='POST' && /\/fs\/write(?:\?|$)/.test(url))saves++};
  p.on('request',r=>record(r.method(),r.url()));
  p.on('websocket',ws=>{
    if(new URL(ws.url()).pathname!=='/api/mux')return;
    ws.on('framesent',({payload})=>{
      const packet=decodeCarrier(payload);
      if(packet?.op!==OP_MSG || packet.payload[0]!==FRAME_CTL)return;
      const request=parseFrame(packet.payload)?.data;
      if(request?.t==='req')record(request.m,request.p);
    });
  });
  const open=async()=>{
    await p.goto(root+'/static/next/?at=%2Ffiles');
    await p.waitForSelector('html.next-ready',{state:'attached'});
    const f=p.frames().find(f=>f.url().includes('/static/next/w/'));
    await f.getByText('sample.js',{exact:true}).first().click();
    await btn(f,'编辑').click();
    await btn(p,'代码').click();
    await btn(p,'应用到草稿').waitFor();
    return f;
  };
  let f;
  try {
    f=await open();
    await p.mouse.click(130,64);
    await p.keyboard.press('Control+End');
    await p.keyboard.type('console.log(stage);',{delay:32});
    await btn(p,'对比').click();
    await btn(p,'还原').waitFor();
    await shot(p,'native-diff');
    await btn(p,'返回文件').click();
    await btn(p,'继续编辑').click();
    assert.equal(fs.readFileSync(file,'utf8'),original);
    assert.equal(saves,0);
    await delay(380);
    f=await open();
    await p.getByText('已恢复本窗口上次未应用的修改').waitFor();
    await btn(p,'应用到草稿').click();
    await f.waitForFunction(()=>document.querySelector('.cm-content')?.innerText.includes('console.log(stage);'));
    assert.equal(fs.readFileSync(file,'utf8'),original);
    await btn(f,'保存').click();
    await waitFor(()=>fs.readFileSync(file,'utf8').includes('console.log(stage);'),'modified file');
    await btn(f,'编辑').click();
    await f.locator('.cm-content[contenteditable=true]').first().waitFor();
    await btn(p,'代码').click();
    await btn(p,'应用到草稿').waitFor();
    await p.mouse.click(120,66);
    await p.keyboard.press('Control+End');
    await p.keyboard.type(' // local edit',{delay:31});
    await btn(p,'应用到草稿').click();
    await f.waitForFunction(()=>document.querySelector('.cm-content')?.innerText.includes('local edit'));
    assert.equal(saves,1);
    fs.writeFileSync(file,'// external edit\n');
    // The periodic file check can disable Save before a click reaches it.
    // Exercise that path explicitly. editorSafety separately changes the
    // file between comparison and the conditional write.
    await f.getByText('用我的覆盖',{exact:true}).waitFor();
    assert.equal(await btn(f,'保存').isDisabled(),true);
    await f.locator('.cm-content[contenteditable=true]').first().press('Control+s');
    await f.getByText(/在你编辑的时候被别处改了，没有保存/).first().waitFor();
    assert.equal(saves,1);
    assert.equal(fs.readFileSync(file,'utf8'),'// external edit\n');
    assert.match(await f.locator('.cm-content').first().innerText(),/local edit/);
    await shot(p,'file-conflict');
    await btn(f,'用磁盘上的').click();
    await delay(380);
    assert.equal(fs.readFileSync(path.join(home,'alternate.js'),'utf8'),'// unchanged\n');
    console.log('✓ real file, native edit and diff, reload, staged write and external change conflict');
    for(const ext of fixtures?['docx','xlsx','pptx','pdf','md']:['md']) {
      const name=ext==='md'?'diagram.md':'file.'+ext;
      await f.getByText(name,{exact:true}).first().click();
      if(ext==='pdf'){
        await f.locator('iframe.fb-pdf, .pdf-page canvas').first().waitFor();
        if(await f.locator('.pdf-page canvas').count()) {
          await f.waitForFunction(()=>{
            const c=document.querySelector('.pdf-page canvas');
            const pixels=c.getContext('2d').getImageData(0,0,c.width,c.height).data;
            return pixels.some((x,i)=>i%4===0 && x<120 && pixels[i+3]===255);
          });
        } else await delay(1800);
      }else if (ext==='md') {
        await f.locator('.md-mermaid svg').first().waitFor();
        assert.ok((await f.locator('.md-mermaid svg').first().textContent()).includes('END817'));
      }else{
        const token=(ext==='md'?'BEGIN':ext.toUpperCase()+'-')+'817';
        await f.waitForFunction(t=>document.body.textContent.includes(t),token);
      }
      await delay(300);
      await shot(p,ext);
      console.log('✓ '+(ext==='pdf'?(await f.locator('.pdf-page canvas').count()?'PDF.js page has rendered ink':'PDF viewer mounted'):name+' rendered sentinel'));
    }
    await f.getByText('preview.html',{exact:true}).first().click();
    const iframe=f.locator('.fb-html iframe');
    await iframe.waitFor();
    assert.doesNotMatch(await iframe.getAttribute('sandbox'),/allow-same-origin/);
    const sandbox=await (await iframe.elementHandle()).contentFrame();
    await sandbox.getByText('Sandbox isolated',{exact:true}).waitFor();
    await sandbox.waitForFunction(()=>getComputedStyle(document.body).backgroundColor==='rgb(213, 246, 228)');
    await shot(p,'sandbox');
    console.log('✓ HTML runs inside an opaque sandbox, loads its own CSS and cannot inspect the console');
    if(media){
      await f.getByText('file.webm',{exact:true}).first().click();
      const video=f.locator('video').first();
      // Vidstack can still be setting up its source when the video appears.
      // Use the visible player control after metadata, as a user would.
      await f.waitForFunction(()=>{
        const v=document.querySelector('.fb-player video');
        return v?.readyState>=1 && v.paused && v.videoWidth===480 && v.videoHeight===270;
      });
      await f.locator('.fb-player .vds-play-button:visible').first().click();
      await f.waitForFunction(()=>{
        const v=document.querySelector('.fb-player video');
        return v.videoWidth===480 && v.currentTime>0.2 && v.played.length>0;
      });
      await shot(p,'video');
      await video.evaluate(v=>v.pause());
      console.log('✓ Vidstack decodes a local 480×270 WebM and advances playback');
    }
    assert.deepEqual(errors,[]);
  }catch(e){
    await shot(p,'file-failure');
    console.error((await p.locator('body').innerText()).slice(-300),f&&(await f.locator('body').innerText()).slice(-365),errors);
    throw e;
  }finally{await p.close()}
}

async function paired({browser,port}) {
  const {localServer}=await import('../scripts/serve.mjs');
  const {pairing}=await import('../scripts/pairing.mjs');
  const pair=pairing();
  const gate=localServer({upstream:port,pair});
  gate.listen(0,ip);
  await once(gate,'listening');
  const root='http://'+ip+':'+gate.address().port;
  const context=await browser.newContext({viewport:{width:390,height:844},hasTouch:true,isMobile:true,locale:'zh-CN'});
  try{
    const page=await context.newPage();
    page.setDefaultTimeout(35000);
    const res=await page.goto(root+'/static/next/w/');
    assert.equal(new URL(res.url()).pathname,'/_next/pair');
    assert.equal((await fetch(root+'/api/status')).status,401);
    await page.locator('input[name=code]').fill(pair.code);
    await Promise.all([page.waitForURL(root+'/static/next/w/'),page.locator('button[type=submit]').click()]);
    const state=await page.evaluate(async()=>{
      const reply=await fetch('/api/status');
      const {access}=await reply.json();
      return {access,leaked:document.cookie.includes('ll_next_usb')};
    });
    assert.deepEqual(state,{access:'local',leaked:false});
    assert.equal((await fetch(root+'/api/status')).status,401);
    await page.goto(root+'/static/next/w/files');
    await page.getByText('shell',{exact:true}).first().waitFor();
    await shot(page,'paired');
    const old=await context.newPage();
    await old.goto(root+'/files');
    await old.getByText('shell',{exact:true}).first().waitFor();
    assert.ok(!old.url().includes('/static/next'));
    console.log('✓ USB test listener: one-time form, protected API, shared session in original and Next, no token in URLs');
  } finally {
    await context.close();
    gate.close();
  }
}
// Chromium's link emulation is a functional check. Timing here includes the
// host's current load. Report encoded bytes separately from elapsed time.
async function startup({browser,root,classic,slow,quick,dir}) {
  const context=await browser.newContext({locale:'zh-CN',viewport:{width:390,height:844},hasTouch:true,isMobile:true});
  const p=await context.newPage();
  p.setDefaultTimeout(70000);
  const cdp=await context.newCDPSession(p);
  const errors=[];
  p.on('pageerror',e=>errors.push(e.message));
  const assets=new Map();
  cdp.on('Network.responseReceived',({response:r,requestId})=>{
    if(r.url.startsWith(root+'/static/next/'))assets.set(requestId,{
      url:r.url,bytes:0,encoding:r.headers['content-encoding']||r.headers['Content-Encoding']||'identity',
    });
  });
  cdp.on('Network.loadingFinished',({requestId,encodedDataLength})=>{
    const row=assets.get(requestId);
    if(row)row.bytes=encodedDataLength;
  });
  async function measure(warm) {
    assets.clear();
    const start=Date.now();
    await p.goto(root+'/static/next/',{waitUntil:'commit'});
    const link=p.locator('#classic-link');
    await link.waitFor({state:slow?'visible':'attached'});
    assert.equal(await link.evaluate(a=>a.href),classic+'/');
    const rescue=Date.now()-start;
    if(slow)assert.ok(!await p.evaluate(()=>document.documentElement.classList.contains('next-ready')));
    await p.waitForSelector('html.next-ready',{state:'attached'});
    const f=p.frames().find(frame=>frame.url().includes('/static/next/w/'));
    await btn(p,'新会话').tap();
    // Include a real folder selection on computers without Quick Chat.
    // Filling a textarea behind the open picker isn't a usable first input.
    if(!quick) {
      await f.locator('.draft-ppick .ppick-other').tap();
      const modal=f.locator('.picker');
      await modal.locator('.picker-list button').filter({hasText:path.basename(dir)}).first().tap();
      await modal.locator('.picker-selected').filter({hasText:dir}).waitFor();
      await modal.locator('.modal-actions .btn-primary').tap();
      await f.locator('.draft-ppick').waitFor({state:'detached'});
      assert.equal(await f.locator('.draft-proj').getAttribute('title'),dir);
    }
    const field=f.locator('.draft-input').first();
    await field.tap();
    if(warm)await waitFor(async()=>await field.inputValue()==='试用时保存这一句','restored draft');
    const text=slow?'慢网草稿':warm?'原草稿可以接着写':'试用时保存这一句';
    await field.fill(text);
    const firstInput=Date.now()-start;
    await p.waitForTimeout(1250);
    assert.equal(await field.inputValue(),text);
    assert.deepEqual(errors,[]);
    const files=[...assets.values()].filter(row=>row.bytes>0);
    const bytes=files.reduce((sum,row)=>sum+row.bytes,0);
    const wasm=files.find(r=>/\/nsh\.[a-f\d]+\.wasm$/.test(r.url));
    if(!warm)assert.ok(wasm && ['gzip','br'].includes(wasm.encoding),'Missing compressed NSH runtime');
    const chunks=files.filter(r=>r.url.includes('/static/next/chunks/'));
    assert.equal(new Set(chunks.map(r=>r.url)).size,chunks.length,'startup chunk fetched twice');
    assert.ok(!chunks.some(r=>/\/(?:pdf|xlsx|docx|mermaid|aiden0z-pptx)/i.test(new URL(r.url).pathname)));
    const span=await f.evaluate(()=>{
      const entries=performance.getEntriesByType('resource').filter(e=>e.name.includes('/static/next/chunks/'));
      return Math.round(Math.max(...entries.map(e=>e.responseEnd))-Math.min(...entries.map(e=>e.startTime)));
    });
    assert.ok(Number.isFinite(span) && (span>0 || warm && span===0));
    const mode=slow?'cold 10 Mbps / 120 ms':warm?'warm loopback':'cold loopback';
    console.log('✓ '+mode+', Classic link at '+rescue+' ms, typed at '+firstInput+
      ' ms, Next assets '+bytes+' bytes, WASM '+(wasm?.encoding||'cached')+', workspace resources '+span+' ms');
    if(slow)await shot(p,'slow-draft');
    return bytes;
  }
  try {
    await cdp.send('Network.enable');
    if(slow)await cdp.send('Network.emulateNetworkConditions',{offline:false,latency:120,downloadThroughput:1250000,uploadThroughput:375000});
    const cold=await measure(false);
    if(!slow){
      await p.goto('about:blank');
      assert.ok(await measure(true)<cold,'Reopening should transfer fewer bytes');
    }
  }catch(e){await shot(p,'startup-failure');throw e}finally{await context.close()}
}

// Opening the tool/model picker can start a persistent CLI even when no
// message was sent. Only stop our own Linux fixture, after checking the
// live process against both its working directory and private token path.
async function closeFixtureCli(data) {
  if(process.platform!=='linux')return;
  const run=path.join(data,'run');
  const state=path.join(run,'codex-app.json');
  if(!fs.existsSync(state))return;
  const {pid}=JSON.parse(fs.readFileSync(state,'utf8'));
  if(!Number.isSafeInteger(pid) || pid<=1)return;
  const ours=()=>{
    try{
      const proc='/proc/'+pid;
      const args=fs.readFileSync(proc+'/cmdline','utf8').split('\0');
      return fs.readlinkSync(proc+'/cwd')===run && args.includes('app-server') &&
        args.includes(path.join(run,'codex-app.token'));
    }catch{return false}
  };
  if(!ours())return;
  try{process.kill(pid,'SIGTERM')}catch(e){if(e.code!=='ESRCH')throw e}
  await waitFor(()=>!ours(),'isolated CLI shutdown',10000);
}

async function main(){
  // Firefox in Playwright has no mobile emulation. Cover its real desktop
  // behavior without silently running desktop tests for a mobile request.
  const defaultCases=firefox?'device,files,editor,desktop,tools,git,create':'device,files,editor,share,desktop,touch,paired,tools,mobile-tools,git,create';
  const selected=(process.env.NEXT_LIVE_CASES||(embedded?'entry,'+defaultCases:defaultCases)).split(',');
  if (selected.includes('entry')) assert.ok(embedded,'entry requires NEXT_EMBEDDED=1');
  const facet=selected.includes('facet') || selected.includes('facet-touch');
  if(facet)assert.equal(selected.length,1,'Run the isolated viewer in its own profile');
  if(firefox)assert.ok(!selected.some(mode=>['touch','paired','mobile-tools','share','facet-touch'].includes(mode)),
    'Use Chromium or WebKit for mobile emulation');
  if(engineName!=='chromium')assert.ok(!selected.some(mode=>['network','cache'].includes(mode)),
    'Use Chromium for network and cache measurement');
  const bin=getFile('NEXT_LOOKLOOK_BIN');
  const termd=getFile('NEXT_TERMD_BIN');
  const dir=fs.mkdtempSync(path.join(tmpdir(),'ll-next-'));
  const home=path.join(dir,'home'),data=path.join(dir,'data'),cwd=path.join(home,'shell');
  for(const sub of [home,data,cwd,path.join(data,'run')])fs.mkdirSync(sub);
  const port=await freePort();
  const bind=ip+':'+port;
  const classic='http://'+bind;
  const logs=fs.openSync(path.join(dir,'test.log'),'a');
  const options={
    cwd:home,stdio:['ignore',logs,logs],
    env:{HOME:home,LOOKLOOK_HOME:data,LOOKLOOK_TERMD_BIN:termd,LOOKLOOK_LISTEN:bind,TMPDIR:dir,
      PATH:'/usr/local/bin:/usr/bin:/bin',SHELL:'/bin/sh',LANG:'C.UTF-8',
      HTTPS_PROXY:'http://127.0.0.1:9',HTTP_PROXY:'http://127.0.0.1:9',NO_PROXY:'127.0.0.1,localhost'},
  };
  let worker,browser,server,instance,provider,outage;
  const post=async(p,body)=>{
    const response=await fetch(classic+'/api/'+p,{method:'POST',headers:{'Content-Type':'application/json','X-Looklook-Client':'1'},body:JSON.stringify(body),signal:AbortSignal.timeout(12000)});
    assert.ok(response.ok,'HTTP '+response.status+' at '+p);
    return response;
  };
  try {
    if(facet)require('./facet.cjs').configure(options.env,dir);
    if(selected.includes('chat'))provider=await require('./local-provider.cjs').localProvider(home,options.env);
    worker=spawn(bin,['run','--no-browser','--server','http://127.0.0.1:9'],options);
    worker.once('exit',(code,signal)=>{
      if(!worker.killed)console.error('Isolated gateway unexpectedly exited',code,signal);
    });
    const endpoint=path.join(data,'run','endpoint');
    const status=await waitFor(async()=>{
      if (worker.exitCode!==null)throw Error('Gateway exited '+worker.exitCode);
      if(!fs.existsSync(endpoint) || fs.readFileSync(endpoint,'utf8').trim()!==bind)return;
      return fetch(classic+'/api/status',{signal:AbortSignal.timeout(1800)}).then(r=>r.ok&&r.json()).catch(()=>null);
    },'isolated gateway',300000);
    assert.equal(status.access,'local');
    console.log('Isolated gateway',status.version);
    let root=classic;
    if(!embedded) {
      const {localServer}=await import('../scripts/serve.mjs');
      server=localServer({upstream:port});
      if(provider)outage=trialOutage(server);
      server.listen(0,ip);await once(server,'listening');
      root='http://'+ip+':'+server.address().port;
    }
    const html=await fetch(root+'/static/next/').then(r=>r.text());
    assert.ok(html.includes('id="classic-link"'),'Missing Next bundle');
    const engine=pw[engineName];
    browser=await engine.launch({executablePath:process.env['PLAYWRIGHT_'+engineName.toUpperCase()+'_EXECUTABLE_PATH'],
      args:engineName==='chromium'?['--enable-unsafe-swiftshader']:[]});
    if(facet)await require('./facet.cjs').verify({
      browser,root,classic,post,options,dir,data,waitFor,freePort,shot,btn,touch:selected.includes('facet-touch'),
    });
    for(const mode of ['network','cache']){
      if(!selected.includes(mode))continue;
      for(let n=0;n<Number(process.env.NEXT_REPEAT||1);n++)await startup({browser,root,classic,slow:mode==='network',quick:status.quick_workdir,dir:cwd});
    }
    if(selected.includes('device'))await removedDevice({root,home});
    if(selected.includes('paired'))await paired({browser,port});
    if(selected.includes('share'))await shareRevision({browser,root,home});
    if(selected.includes('files'))await files({browser,root,home});
    if(selected.includes('editor'))await editorSafety({browser,root,home});
    if(selected.some(test=>['entry','desktop','touch','tools','mobile-tools','git','create','chat'].includes(test))) {
      const withFiles=selected.includes('git');
      if(withFiles)localRepository(cwd,options.env);
      const res=await post('instances',{launch:'shell',name:'终端接力验证',workdir:cwd,start:true});
      const body=await res.json();
      assert.match(body.id,/^[a-z2-7]{8}$/);
      instance=body.id;
      const widths=firefox?[1440]:[1440,390];
      if(selected.includes('entry'))for(const width of widths)
        await require('./embedded.cjs')({browser,classic,shot,width,id:instance});
      if(provider)for(const width of widths)
        await chatRoundTrip({browser,root,classic,dir:cwd,width,post,provider,outage,quick:status.quick_workdir});
      if(selected.includes('create'))for(const width of widths)
        await createInProject({browser,root,dir:cwd,width,post});
      for(const [type,width] of [['tools',1440],['mobile-tools',390]]) {
        if(selected.includes(type))await tools({browser,root,classic,dir:cwd,width});
      }
      for(const [type,width] of [['desktop',1440],['touch',390]]) {
        if(selected.includes(type) || widths.includes(width) && withFiles && !selected.some(t=>['desktop','touch'].includes(t)))
          await session({browser,root,classic,id:instance,dir:cwd,width,files:withFiles});
      }
    }
  }finally{
    await browser?.close();
    server?.close();
    provider?.close();
    if(instance && worker.exitCode===null)await post('instances/'+instance+'/stop',{}).catch(e=>console.error(e.message));
    if(worker && worker.exitCode===null && !worker.signalCode) {
      const done=once(worker,'exit');
      worker.kill('SIGTERM');
      const timer=setTimeout(()=>worker.kill('SIGKILL'),5500);
      await done;
      clearTimeout(timer);
    }
    fs.closeSync(logs);
    await closeFixtureCli(data);
    if(process.env.NEXT_KEEP_FIXTURE)console.log('Fixture',dir);
    else fs.rmSync(dir,{recursive:true,force:true});
  }
}
main().catch(e=>{console.error(e);process.exitCode=1});
