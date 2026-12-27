// Emulate the dedicated per-window API. A failure here cannot be handled
// by opening the profile's ordinary viewer, which has a different scope.
const assert = require('node:assert/strict');

module.exports = async function workspace(browser, root, {fixture, button, home, shot}, width) {
  const spaces = [
    {ws:'first', epoch:4, origin:'https://one.example', owner:'human'},
    {ws:'second', epoch:7, origin:'https://two.example', owner:'agent', has_agent:true},
  ];
  const profile = {id:'desk', name:'测试浏览器', status:'running', server:'pc'};
  const path = '/api/browser/profiles/desk/workspace';
  const opened = [], closed = [], viewers = [];
  let release;
  const hold = new Promise(resolve => {release = resolve});
  const {page, ready, check, requests} = await fixture(browser,root,{
    width, start:home+'?at='+encodeURIComponent('/browser'),
    response:(p,r) => {
      if(p==='/api/browser/state')return r.fulfill({json:{
        mode:'standalone', servers:[{id:'pc',online:true}], capabilities:{web_view:true,manage_profiles:true},
        profiles:[profile], default_profile_id:profile.id,
      }});
      if(p.endsWith('/web/')) {
        viewers.push(p);
        return r.fulfill({contentType:'text/html',body:'<p>Selected test window</p>'});
      }
      if(p!==path)return;
      const body = r.request().postDataJSON();
      switch(body.op) {
        case 'list': return r.fulfill({json:{spaces}});
        case 'observe': return r.fulfill({json:{title:'Test '+body.ws}});
        case 'view':
          opened.push([body.ws,body.epoch]);
          if(body.ws==='second')return r.fulfill({json:{session_id:'secondLease'}});
          if(opened.length===1)return r.fulfill({status:400,json:{error:{code:'STREAM_UNAVAILABLE'}}});
          return hold.then(()=>r.fulfill({json:{session_id:'firstLease'}}));
        case 'view_close':
          closed.push([body.ws,body.session_id]);
          return r.fulfill({json:{closed:true}});
        default: return r.fulfill({status:400,json:{error:{code:'UNSUPPORTED_ACTION'}}});
      }
    },
  });
  const observed=(op,ws)=>page.waitForRequest(r=>{
    if(new URL(r.url()).pathname!==path || r.method()!=='POST')return false;
    const body=r.postDataJSON();
    return body.op===op && body.ws===ws;
  });
  await check(async()=>{
    const f=await ready();
    const press=el=>width<660 ? el.tap() : el.click();
    const panel=f.locator('.facet-workspace');
    const choose=host=>press(panel.getByRole('button').filter({hasText:host}).first());
    try {
      await press(button(f,'AI 工作空间'));
      await choose('one.example');
      const error=panel.locator('.fw-stage [role=alert]');
      await error.getByText(/浏览器尚未提供工作区实时画面/).waitFor();
      assert.deepEqual(viewers,[]);
      assert.equal(await panel.locator('iframe').count(),0);
      await press(button(panel,'授权 AI'));
      const confirm=f.getByRole('dialog').filter({hasText:'允许 AI 操作此页面'});
      await confirm.getByText(/one\.example/).waitFor();
      await press(button(confirm,'取消'));
      await confirm.waitFor({state:'hidden'});
      await Promise.all([observed('view','first'),press(button(error,'重新连接画面'))]);
      await choose('two.example');
      const viewer=panel.locator('iframe.fw-frame');
      await viewer.contentFrame().getByText('Selected test window').waitFor();
      const stale=observed('view_close','first');
      release();
      await (await stale).response();
      assert.deepEqual(opened,[['first',4],['first',4],['second',7]]);
      assert.deepEqual(closed,[['first','firstLease']]);
      assert.deepEqual(viewers,[path+'-view/secondLease/web/']);
      assert.equal(await viewer.getAttribute('src'),viewers[0]);
      await panel.getByText('AI 控制 · 仅观看',{exact:true}).waitFor();
      await shot(page,'workspace-delay-'+width);
      const [current]=await Promise.all([observed('view_close','second'),press(button(f,'返回浏览器'))]);
      await current.response();
      assert.deepEqual(closed,[['first','firstLease'],['second','secondLease']]);
      const actions=requests.filter(x=>x.path.startsWith('/api/browser/'));
      assert.ok(actions.length>0);
      assert.ok(actions.every(x=>x.path===path && ['list','observe','view','view_close'].includes(JSON.parse(x.body).op)));
      console.log('✓ '+width+' unsupported workspace stream, cancelled grant, late viewer discarded, selected window only');
    } finally {release()}
  });
};
