// Expects the isolated gateway from live.cjs. Exercise the actual Classic
// entrypoint; the test never changes the installed user's settings.
const assert = require('node:assert/strict');

module.exports = async function embeddedEntry({browser,classic,shot,width,id}) {
  const touch=width<720;
  const context=await browser.newContext({locale:'zh-CN',viewport:{width,height:860},hasTouch:touch,isMobile:touch});
  context.setDefaultTimeout(35000);
  const errors=[];
  context.on('page',page=>page.on('pageerror',e=>errors.push(e.message)));
  const page=await context.newPage();
  const nextLink=page.getByRole('link',{name:'打开 Next',exact:true});
  const open=async()=>{
    const [other]=await Promise.all([context.waitForEvent('page'),nextLink.click()]);
    await other.waitForURL(url=>url.origin===classic && url.pathname==='/static/next/');
    assert.equal(await other.evaluate(()=>!!window.opener),false);
    return other;
  };
  const checkWidth=async()=>assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
  try {
    await page.goto(classic+'/');
    await page.locator('#root > *').first().waitFor({state:'attached'});
    assert.equal(await page.locator('#nsh-app').count(),0);
    assert.equal(new URL(page.url()).pathname,'/');
    // The terminal owns keyboard focus. Use the visible settings gear on
    // desktop and the bottom tab on a phone.
    if(!touch) {
      await page.goto(classic+'/s/'+id);
      await page.locator('iframe[src*="/i/'+id+'/"]').first().waitFor({state:'attached'});
      await page.locator('a.spane-gear[href="/settings"]').click();
    } else {
      await page.locator('a.mtab[href="/settings"]').click();
    }
    await page.locator('.sw-item').filter({hasText:'外观'}).first().click();
    await nextLink.waitFor();
    // Host resource warnings must not intercept the launch or retry buttons.
    assert.equal(await page.locator('.notice-resource:visible').count(),0);
    const href=new URL(await nextLink.getAttribute('href'),classic);
    assert.equal(href.origin,classic);
    assert.equal(href.pathname,'/static/next/');
    if(!touch)assert.equal(href.searchParams.get('at')?.split('?')[0],'/s/'+id);
    await checkWidth();
    await shot(page,'classic-entry-'+width);
    const original=page.url();
    const next=await open();
    await next.locator('html.next-ready').waitFor({state:'attached'});
    const frame=next.frames().find(f=>f.url().includes('/static/next/w/'));
    assert.ok(frame);
    if(!touch) {
      assert.equal(new URL(frame.url()).pathname,'/static/next/w/s/'+id);
      await frame.locator('iframe[src*="/i/'+id+'/"]').first().waitFor({state:'attached'});
    } else await frame.locator('.shome').waitFor();
    assert.equal(await frame.locator('#next-opening').isVisible(),false);
    await shot(next,'embedded-next-'+width);
    assert.equal(page.url(),original);
    await next.close();
    await page.bringToFront();
    await nextLink.waitFor();
    // Block the actual runtime entry. Failing a prefetch alone still allows
    // the module script to boot when the network is working.
    let startupBlocked=false;
    await context.route('**/static/next/nsh-start.*.js',r=>{startupBlocked=true;return r.abort()});
    const broken=await open();
    await broken.waitForLoadState('load');
    assert.equal(startupBlocked,true);
    const rescue=broken.locator('#classic-link');
    await rescue.waitFor();
    assert.equal(await broken.locator('html.next-ready').count(),0);
    const [back]=await Promise.all([context.waitForEvent('page'),rescue.click()]);
    await back.waitForURL(url=>url.origin===classic && !url.pathname.startsWith('/static/next/'));
    await back.locator('#root > *').first().waitFor({state:'attached'});
    assert.equal(await back.locator('#nsh-app').count(),0);
    assert.equal(await back.evaluate(()=>!!window.opener),false);
    assert.equal(page.url(),original);
    await back.close();
    await broken.close();
    await page.bringToFront();
    await nextLink.waitFor();
    const reopen=async()=>{
      if(touch)await page.locator('.sw-back').click();
      else await page.locator('.sw-item').filter({hasText:'终端'}).first().click();
      await page.locator('#set-next').waitFor({state:'detached'});
      await page.locator('.sw-item').filter({hasText:'外观'}).first().click();
    };
    // Simulate a network error, retry, and then an old 200 SPA fallback.
    let mode='error';
    await page.route('**/static/next/realm.html?no_patch=1',r=>mode==='error' ?
      r.fulfill({status:503,body:'offline'}):mode==='old' ?
        r.fulfill({contentType:'text/html',body:'<title>Classic</title>'}):r.continue());
    await reopen();
    const retry=page.locator('#set-next').getByRole('button',{name:'重试'});
    await retry.waitFor();
    assert.equal(await nextLink.count(),0);
    mode='ready';
    await retry.click();
    await nextLink.waitFor();
    mode='old';
    await reopen();
    await page.locator('#set-next').getByText(/当前入口没有内置/).waitFor();
    assert.equal(await nextLink.count(),0);
    await page.goto(classic+'/');
    await page.locator('#root > *').first().waitFor({state:'attached'});
    assert.equal(new URL(page.url()).pathname.startsWith('/static/next/'),false);
    assert.equal(await page.locator('#nsh-app').count(),0);
    assert.deepEqual(errors,[]);
    console.log('✓',width,'Classic default, Settings → Next, original window, script failure, retry, old gateway');
  } catch(e) {
    console.error('Classic at', page.url(), (await page.locator('body').innerText()).slice(0,280));
    await shot(page,'entry-error-'+width);
    throw e;
  } finally {await context.close();}
};
