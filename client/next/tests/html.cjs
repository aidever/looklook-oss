const assert=require('node:assert/strict');

// Give the two computers different contents at the same absolute path.
// The remote page uses one long line. Its visible end and script must
// never be assembled from line-based source segments.
module.exports=async function htmlPreview(browser,root,{fixture,button,shot,home},native){
  const local='desk-a',remote='desk-b',path='/tmp/report.html';
  const pageText=(label,fill)=>'<!doctype html><meta name="viewport" content="width=device-width">'+
    '<style>body{margin:8%;font:16px/1.65 system-ui;color:#204840}h1{font-size:27px}p{border-top:1px solid #b4c8bf;padding-top:14px}</style>'+
    '<body><!--'+'x'.repeat(fill)+'--><small>交付记录 / '+label+'</small><h1>归档检查</h1>'+
    '<p>源文件、差异对照和交付说明已归档。</p>'+
    '<script>try{void parent.document.body}catch{document.body.dataset.isolated="yes"}</script></body>';
  const files={[local]:Buffer.from(pageText('电脑 A',0)),[remote]:Buffer.from(pageText('电脑 B',5*1024*1024))};
  const downloads=[];
  let sites=0,release;
  const gate=new Promise(r=>{release=r});
  const {page,check,ready}=await fixture(browser,root,{
    width:native?390:1360,native:native?'android':false,start:home+(native?'w/':'')+'?d='+local,
    response:(p,r)=>{
      const target=r.request().headers()['x-ll-device']||local;
      if(p==='/api/rtc/devices')return r.fulfill({json:{default:local,items:[
        {id:local,os:'linux',name:'电脑 A',online:true},{id:remote,os:'linux',name:'电脑 B',online:true},
      ]}});
      if(p==='/api/status')return r.fulfill({json:{access:'local',hostname:target,shared_pcs:true,
        account:{allowed:true,logged_in:false},capabilities:{os:'linux'},settings:{},plugins:[],instances:[]}});
      if(p==='/api/fs/site'){
        sites++;
        return r.fulfill(sites===1?{status:403,json:{error:{code:'FORBIDDEN'}}}:
          {status:404,json:{error:{code:'NOT_FOUND'}}});
      }
      if(!p.startsWith('/api/fs/'))return;
      const file=files[target];
      const size=file.length,mtime_ms=123;
      if(p==='/api/fs/list')return r.fulfill({json:{path:'/tmp',entries:[{name:'report.html',size,mtime_ms}]}});
      if(p==='/api/fs/stat')return r.fulfill({json:{exists:true,size,mtime_ms}});
      if(p==='/api/fs/read'){
        const end=Math.min(2048,size);
        return r.fulfill({json:{offset:0,end,encoding:'UTF-8',size,mtime_ms,text:file.subarray(0,end).toString()}});
      }
      if(p==='/api/fs/download'){
        downloads.push(target);
        const send=()=>r.fulfill({body:downloads.length===1?file.subarray(0,2048):file});
        return downloads.length===3?gate.then(send).catch(()=>{}):send();
      }
    },
  });
  await check(async()=>{
    const f=await ready();
    const open=device=>f.evaluate(({device,path})=>{
      history.replaceState({},'','/static/next/w/view?'+new URLSearchParams({path,device}));
      window.dispatchEvent(new PopStateEvent('popstate'));
    },{device,path});
    const view=f.locator('.view-page');
    const retry=button(view.locator('.fb-preview-body'),'重试');
    const content=view.frameLocator('.fb-html iframe');
    const modal=f.locator('.next-window');
    const expand=async()=>{
      const action=button(view,'放大网页预览');
      if(await action.isVisible())return action.click();
      await button(view,'更多').click();
      await f.getByRole('menuitem',{name:'放大网页预览'}).click();
    };
    try{
      // The native bridge connects before the router subscribes to popstate.
      // A real device cannot select a file before it receives the catalog.
      await page.waitForFunction(()=>window.received.some(([k,v])=>k==='catalog' && !v.loading));
      await open(remote);
      await retry.waitFor();
      assert.deepEqual(downloads,[remote]);
      assert.equal(await view.locator('.fb-html iframe').count(),0);
      await retry.click();
      await content.locator('body[data-isolated=yes]').filter({hasText:'电脑 B'}).waitFor();
      assert.deepEqual(downloads,[remote,remote]);
      assert.equal(sites,0);
      assert.equal(await view.locator('.fv-bar').count(),0);
      await expand();
      await modal.frameLocator('iframe').locator('body[data-isolated=yes]').filter({hasText:'电脑 B'}).waitFor();
      await shot(page,'html-full-'+(native?'mobile':'desktop'));
      await button(modal,'关闭').click();
      await view.locator('.fv-viewseg button').last().click();
      await view.locator('.fv-bar').waitFor();
      await Promise.all([page.waitForRequest('**/api/fs/download?**'),expand()]);
      assert.equal(await view.locator('[aria-label="放大网页预览"][aria-busy=true]').count(),1);
      await open(local);
      await retry.waitFor();
      assert.equal(sites,1);
      assert.equal(await view.locator('.fb-html iframe').count(),0);
      release();
      await retry.click();
      await content.locator('body[data-isolated=yes]').filter({hasText:'电脑 A'}).waitFor();
      assert.equal(sites,2);
      await page.waitForTimeout(350);
      assert.equal(await modal.count(),0);
      assert.deepEqual(downloads,[remote,remote,remote]);
      console.log('✓ complete remote HTML, partial retry, source switch, stale expansion, permission denial and legacy fallback',native?'Android bridge':'Web');
    }finally{release()}
  });
};
