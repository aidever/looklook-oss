// Optional end-to-end test for the actual viewer. This runner creates its
// own local Facet server, profile, website and Looklook service. It accepts
// executable paths only. No existing browser, server URL or link is read.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs');
const { createServer } = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');

const form = '<!doctype html><meta charset="utf-8"><title>Local viewer check</title>' +
  '<style>body{font:24px sans-serif;margin:80px auto;width:80%;max-width:640px}input,button{font:inherit;padding:16px;display:block;margin:20px 0}</style>' +
  '<h1>Test note</h1><form><input id="note" placeholder="Short note" autocomplete="off"><button>Save once</button></form><p>No saved note</p>' +
  '<script>const field=document.querySelector("input"),button=document.querySelector("button");' +
  'function box(e){const r=e.getBoundingClientRect();return [mozInnerScreenX+r.x+r.width/2,mozInnerScreenY+r.y+r.height/2]}' +
  'function record(event){fetch("/record",{method:"POST",body:JSON.stringify({event,text:field.value,width:outerWidth,height:outerHeight,field:box(field),button:box(button)})})}' +
  'addEventListener("resize",()=>record("resize"));field.onfocus=()=>record("focus");field.oninput=()=>record("input");' +
  'document.querySelector("form").onsubmit=e=>{e.preventDefault();document.querySelector("p").textContent="Saved "+field.value;record("save")};record("ready");</script>';

exports.configure = (env, dir) => {
  assert.deepEqual(Object.keys(os.networkInterfaces()), ['lo'], 'Run Facet on isolated Linux loopback');
  for (const key of ['FACET_SERVER','FACET_BROWSER','FACET_CLIENT_BIN','SELKIES_BIN','XVFB_BIN']) {
    assert.ok(process.env[key], 'Set '+key+' to a test executable');
    env[key] = fs.realpathSync(process.env[key]);
    fs.accessSync(env[key], fs.constants.X_OK);
  }
  for (const key of ['XDG_RUNTIME_DIR','FACET_BRIDGE_CACHE_DIR','FACET_BRIDGE_RUNTIME_DIR']) {
    env[key] = path.join(dir,key);
    fs.mkdirSync(env[key],{mode:0o700});
  }
};

exports.verify = async ({browser,root,classic,post,options,dir,data,waitFor,freePort,shot,btn,touch}) => {
  const id = 'notes', endpoint = 'browser/profiles/'+id;
  const stateDir = path.join(dir,'remote-browser');
  const log = path.join(dir,'browser.log');
  const events=[];
  let loads=0,engine,page,started=false;
  const site=createServer(async (req,res)=>{
    if (req.url==='/' && req.method==='GET') {
      loads++;
      res.writeHead(200,{'content-type':'text/html','cache-control':'no-store'}).end(form);
    } else if(req.url==='/record' && req.method==='POST') {
      let raw='';
      for await(const c of req) raw+=c;
      events.push(JSON.parse(raw));
      res.end('ok');
    } else res.writeHead(404).end();
  });
  const state = async () => {
    const response=await fetch(classic+'/api/browser/state',{signal:AbortSignal.timeout(20000)});
    assert.equal(response.status,200);
    return response.json();
  };
  try {
    site.listen(0,'127.0.0.1');
    await once(site,'listening');
    const port=await freePort();
    const logFd=fs.openSync(log,'wx',0o600);
    try {
      engine=spawn(options.env.FACET_SERVER,[
        '--state',stateDir,'--browser',options.env.FACET_BROWSER,
        '--listen','127.0.0.1:'+port,'--public-host','127.0.0.1','--no-audio','about:blank',
      ],{...options,stdio:['ignore',logFd,logFd]});
    } finally { fs.closeSync(logFd); }
    const link=path.join(stateDir,'link.txt');
    await waitFor(()=>fs.existsSync(link)&&fs.readFileSync(log,'utf8').includes('input link up'),'private Facet server',60000);
    const server=await (await post('browser/servers',{name:'QA',link:fs.readFileSync(link,'utf8').trim()})).json();
    assert.ok(server.id);
    const profile={id,server:server.id,name:'Local test',url:'http://127.0.0.1:'+site.address().port+'/'};
    fs.writeFileSync(path.join(data,'facet','profiles',id+'.json'),JSON.stringify(profile),{flag:'wx',mode:0o600});
    const initial=await state();
    assert.ok(initial.capabilities.web_view && initial.servers[0].online);
    const choose=await fetch(classic+'/api/browser/default',{method:'PUT',
      headers:{'Content-Type':'application/json','X-Looklook-Client':'1'},body:JSON.stringify({profile_id:id})});
    assert.ok(choose.ok);
    await choose.arrayBuffer();
    const start=async ()=>(await post(endpoint+'/start',{expected_server:server.id})).json();
    await start();
    started=true;
    if (initial.capabilities.attach_running) await Promise.all([start(),start()]);
    await waitFor(()=>events.some(e=>e.event==='ready'),'remote form',45000);
    const generation=(await state()).profiles[0].generation;
    const width=touch?390:1540;
    page=await browser.newPage({viewport:{width,height:890},locale:'zh-CN',isMobile:touch,hasTouch:touch});
    page.setDefaultTimeout(45000);
    await page.goto(root+'/static/next/?at=%2Fbrowser');
    await page.locator('html.next-ready').waitFor({state:'attached'});
    const workspace=page.frameLocator('iframe[title="Looklook · 工作区"]');
    const frame=workspace.locator('iframe[title="Remote Fingerprint Browser"]');
    async function view(label) {
      await btn(workspace,label).click();
      await frame.waitFor();
      const child=await (await frame.elementHandle()).contentFrame();
      await child.locator('video, canvas').first().waitFor({state:'attached'});
      await waitFor(()=>events.some(e=>e.event==='resize'),'viewer resize',30000);
      await delay(4000);
    }
    async function press(key) {
      // Use only real browser input. The remote page reports its geometry
      // to the fixture because Gecko and the viewer can be letterboxed.
      const child=await (await frame.elementHandle()).contentFrame();
      const outer=await frame.boundingBox();
      const rect=await child.evaluate(()=>{
        const [r]=[...document.querySelectorAll('canvas,video')].map(el=>el.getBoundingClientRect())
          .sort((a,b)=>b.width*b.height-a.width*a.height);
        return {x:r.x,y:r.y,width:r.width,height:r.height};
      });
      const e=events.at(-1);
      const scale=Math.min(rect.width/e.width,rect.height/e.height);
      const x=outer.x+rect.x+(rect.width-e.width*scale)/2+e[key][0]*scale;
      const y=outer.y+rect.y+(rect.height-e.height*scale)/2+e[key][1]*scale;
      if(touch)await page.touchscreen.tap(x,y);
      else await page.mouse.click(x,y,{delay:110});
    }
    const note='next 817';
    await view('网页打开');
    await press('field');
    await waitFor(()=>events.some(e=>e.event==='focus'),'focus from the remote pointer');
    await page.keyboard.type(note,{delay:90});
    await waitFor(()=>events.some(e=>e.event==='input'&&e.text===note),'remote input');
    await shot(page,'facet-'+width);
    const [old]=await Promise.all([page.context().waitForEvent('page'),btn(page,'经典版').click()]);
    await old.waitForURL(classic+'/browser');
    await old.close();
    await page.bringToFront();
    await workspace.locator('#root:not([inert])').waitFor();
    await btn(workspace,'关闭画面').click();
    await frame.waitFor({state:'detached'});
    await view('在网页中打开画面');
    assert.equal(events.filter(e=>e.event==='save').length,0);
    await press('button');
    await waitFor(()=>events.some(e=>e.event==='save'),'save from the remote pointer');
    await delay(600);
    await shot(page,'facet-saved-'+width);
    assert.deepEqual(events.filter(e=>e.event==='save').map(e=>e.text),[note]);
    assert.equal(loads,1);
    assert.equal((await state()).profiles[0].generation,generation);
    assert.equal(fs.readFileSync(log,'utf8').includes('launched again'),false);
    console.log('✓ real remote browser, Classic and reconnect with one page load and one form save',width);
  } finally {
    await page?.close();
    if (started) await post(endpoint+'/stop',{}).catch(()=>{});
    if (engine && engine.exitCode===null && !engine.signalCode) {
      const done=once(engine,'exit');
      engine.kill('SIGTERM');
      const timeout=setTimeout(()=>engine.kill('SIGKILL'),6500);
      await done;
      clearTimeout(timeout);
    }
    site.closeAllConnections();
    site.close();
  }
};
