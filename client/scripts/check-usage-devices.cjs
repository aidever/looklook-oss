// Run with Playwright available. All API traffic stays in the browser fixture.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const { build } = require('esbuild');

async function run() {
  const bundle = await build({
    stdin: { resolveDir: __dirname, loader:'jsx', contents:`
      import {createRoot} from 'react-dom/client';
      import {DevicesProvider} from '../src-ui/shared/devices.jsx';
      import {configureDevices} from '../src-ui/shared/api.js';
      import UsageStats from '../src-ui/pages/UsageStats.jsx';
      import '../src-ui/styles.css';
      import '../src-ui/shared/i18n.js';
      const items=[{id:'a',name:'电脑甲',online:true},{id:'b',name:'电脑乙',online:true},{id:'c',name:'离线电脑',online:false}];
      const opts={multi:true,def:'a',selected:'a',items};
      configureDevices({...opts,devices:items});
      createRoot(document.body).render(<DevicesProvider value={opts}><UsageStats/></DevicesProvider>);
    ` },
    write:false, outfile:'usage-check.js', bundle:true, jsx:'automatic', logLevel:'silent',
    define:{'process.env.NODE_ENV':'"production"'},loader:{'.woff2':'empty','.svg':'empty'},
  });
  const browser = await chromium.launch({headless:true, executablePath:process.env.CHROMIUM_PATH,args:['--no-sandbox','--disable-dev-shm-usage']});
  try {
    for (const width of [390,1280]) {
      const page=await browser.newPage({locale:'zh-CN',viewport:{width,height:830}});
      const errors=[];
      let localReads=0, remoteReads=0;
      page.on('pageerror',e=>errors.push(e.message));
      await page.addInitScript(()=>{window.WebSocket=undefined;});
      page.setDefaultTimeout(12000);
      await page.route('**/*',async route=>{
        const req=route.request(); if(process.env.DEBUG_API)console.log(req.url(),req.headers()['x-ll-device']);
        if (req.isNavigationRequest()) return route.fulfill({contentType:'text/html',body:'<!doctype html><body></body>'});
        if (!req.url().includes('/usage-stats?')) return route.abort();
        if (!req.url().includes('merge=true')) return route.fulfill({json:{ready:false}});
        const remote=req.headers()['x-ll-device']==='b';
        if (remote && ++remoteReads === 1) return route.fulfill({status:403,json:{error:{code:'FORBIDDEN'}}});
        if (!remote) localReads++;
        const date='2026-12-25';
        const row=event=>['source','s',date,0,29900000,'claude','model','a','p',5,4,0,0,1,1,false,4,1000,4,800,200,1,1,1,false,event,false];
        return route.fulfill({json:{ready:true,days:[{date}],hours:[{hour:0}],merge_rows:remote?[row('one'),row('two')]:[row('one')]}});
      });
      await page.goto('http://127.0.0.1/');
      for (const file of bundle.outputFiles) {
        if (file.path.endsWith('.css')) await page.addStyleTag({content:file.text});
        else await page.addScriptTag({content:file.text});
      }
      try {
        await page.getByText('当前设备',{exact:true}).first().click();
        await page.getByRole('option',{name:'全部个人设备'}).click();
        await page.getByText(/已统计 1 \/ 3 台/).waitFor();
        await page.getByRole('button',{name:'重新获取 电脑乙'}).click();
        await page.getByText(/已统计 2 \/ 3 台/).waitFor();
        assert.deepEqual([localReads,remoteReads],[1,2]);
        await page.locator('.usage-tile b').filter({hasText:/^18$/}).first().waitFor();
        await page.getByText(/已合并 1 次/).waitFor();
        await page.getByText(/离线电脑.*未计入/).waitFor();
        await page.getByText('全部个人设备',{exact:true}).first().click();
        await page.getByRole('option',{name:'自选设备'}).click();
        await page.getByLabel('电脑乙').uncheck();
        await page.locator('.usage-tile b').filter({hasText:/^9$/}).first().waitFor();
        assert.deepEqual(errors,[]);
        console.log('PASS usage totals, duplicates, offline and reselection',width);
      } catch(e) {
        console.error(errors,(await page.locator('body').innerText()).slice(0,700)); throw e;
      } finally {await page.close();}
    }
  } finally {await browser.close();}
}
run().catch(e=>{console.error(e);process.exitCode=1;});
