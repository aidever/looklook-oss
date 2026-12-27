// Compare the same isolated service, account and existing conversation.
// No routing mocks here: page.route would turn off the HTTP cache.
const assert=require('node:assert/strict');
const {performance}=require('node:perf_hooks');

module.exports=async function compareOpen({browser,urls,id,answer,width,repeats}) {
  assert.equal(browser.browserType().name(),'chromium');
  assert.ok(Number.isSafeInteger(repeats) && repeats>0);
  const touch=width<720;
  for(const url of Object.values(urls)) {
    const u=new URL(url);
    assert.equal(u.hostname,'127.0.0.1');
    assert.ok(decodeURIComponent(u.href).includes('/'+id));
  }
  const pair=async(name,trial,slow)=>{
    const c=await browser.newContext({locale:'zh-CN',viewport:{width,height:870},isMobile:touch,hasTouch:touch});
    try{
      const page=await c.newPage();
      page.setDefaultTimeout(90000);
      const errors=[];
      page.on('pageerror',e=>errors.push(e.message));
      const cdp=await c.newCDPSession(page);
      await cdp.send('Network.enable');
      if(slow)await cdp.send('Network.emulateNetworkConditions',{
        offline:false,latency:120,downloadThroughput:1250000,uploadThroughput:375000,
      });
      const files=new Map();
      cdp.on('Network.responseReceived',({response,requestId})=>{
        const url=new URL(response.url);
        if(url.hostname==='127.0.0.1' && !url.pathname.startsWith('/api/'))files.set(requestId,0);
      });
      cdp.on('Network.loadingFinished',({requestId,encodedDataLength})=>{
        if(files.has(requestId))files.set(requestId,encodedDataLength);
      });
      for(const mode of slow?['slow']:['cold','warm']) {
        const draft='暂存这一句 '+mode;
        files.clear();
        const start=performance.now();
        await page.goto(urls[name],{waitUntil:'commit'});
        const view=name==='Classic'?page:page.frameLocator('iframe[title*="工作区"]');
        await view.getByText(answer,{exact:true}).first().waitFor();
        const visible=Math.round(performance.now()-start);
        const field=view.locator('.chat-input-box > textarea:visible:enabled').first();
        if(touch)await field.tap();
        else await field.click();
        assert.deepEqual(await field.evaluate(el=>[el===document.activeElement,el.value]),
          [true,mode==='warm'?'暂存这一句 cold':''],name+' actual focus and retained draft on '+mode);
        await field.fill(draft);
        assert.equal(await field.inputValue(),draft);
        const input=Math.round(performance.now()-start);
        await page.waitForTimeout(1200);
        assert.equal(await field.inputValue(),draft);
        assert.deepEqual(errors,[]);
        const bytes=[...files.values()].reduce((sum,x)=>sum+x,0);
        console.log('OPEN '+JSON.stringify({name,width,trial,mode,visible,input,bytes}));
        await page.goto('about:blank');
      }
    }finally{await c.close()}
  };
  // Counterbalance both the first interface and the network order.
  for(let trial=1;trial<=repeats;trial++){
    for(const slow of trial%2?[false,true]:[true,false]){
      const order=(trial%2===1)!==slow?['Classic','Next']:['Next','Classic'];
      for(const name of order)await pair(name,trial,slow);
    }
  }
  console.log('✓ '+width+' both clients opened the same conversation and retained each test draft');
};
