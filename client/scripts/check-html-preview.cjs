// Run with Vite and playwright-core. The real Preview component uses loopback fixtures.
const assert = require('node:assert/strict');
const { chromium } = require('playwright-core');
const origin = process.env.UI_ORIGIN || 'http://localhost:5196';
const mib = 1024 * 1024;
const token = 'a'.repeat(32);
const source = '<!doctype html><body><!--' + 'x'.repeat(5 * mib) + '--><script>document.body.dataset.end = "ok"</script>';

async function check(browser, remote) {
  const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: remote ? 360 : 1200, height: 740 }, hasTouch: remote, isMobile: remote });
  page.setDefaultTimeout(30000);
  const errors = [];
  page.on('pageerror', e => { errors.push(e.message); console.error(e.message); });
  let downloads = 0, sites = 0, size = source.length;
  await page.route('**/api/**', route => {
    const req = route.request(), path = new URL(req.url()).pathname;
    if (path === '/api/fs/read') return route.fulfill({ json: { size, text: source.slice(0, mib), encoding: 'UTF-8', offset: 0, end: mib, mtime_ms: 1, line: 1 } });
    if (path === '/api/fs/tail') return route.fulfill({ json: { size, reset: true, text: '<p>partial tail</p>' } });
    if (path === '/api/fs/stat') return route.fulfill({ json: { size, exists: true, mtime_ms: 1 } });
    if (path === '/api/fs/site') {
      sites++;
      return route.fulfill({ json: { token, name: 'large.html' } });
    }
    if (path === '/api/fs/site/' + token + '/large.html') return route.fulfill({ contentType: 'text/html', body: source + '<script src="relative.js"></script>' });
    if (path === '/api/fs/site/' + token + '/relative.js') return route.fulfill({ contentType: 'application/javascript', body: 'document.body.dataset.relative = "ok"' });
    if (path === '/api/fs/download') {
      assert.equal(req.headers()['x-ll-device'], 'other');
      downloads++;
      return route.fulfill({ body: downloads === 1 ? source.slice(0, mib) : source });
    }
    return route.fulfill({ json: {} });
  });
  await page.addInitScript(() => { window.WebSocket = undefined; });
  await page.goto(origin + '/scripts/controls.html');
  await page.waitForSelector('#controls button');
  await page.evaluate(async remote => {
    const { createElement } = (await import(performance.getEntriesByType('resource').find(r => new URL(r.name).pathname.endsWith('/react.js')).name)).default;
    const { createRoot } = (await import(performance.getEntriesByType('resource').find(r => new URL(r.name).pathname.endsWith('/react-dom_client.js')).name)).default;
    const { Preview } = await import('/src-ui/files/Preview.jsx');
    const { configureDevices } = await import('/src-ui/shared/api.js');
    configureDevices({ multi: remote, selected: 'self', devices: [{id: 'self'}, {id: 'other'}] });
    const root = createRoot(document.body.insertBefore(document.createElement('div'), document.body.firstChild));
    window.preview = name => root.render(createElement(Preview, { key: name, entry: { name, path: '/' + name, mtime_ms: Date.now() }, sep: '/', device: remote ? 'other' : 'self', ep: { download: p => '/fs/download?path=' + p } }));
    window.preview('large.html');
  }, remote);
  if (remote) {
    const retry = page.locator('.fb-preview-body button').first();
    await retry.waitFor();
    assert.equal(await page.locator('.fb-html iframe').count(), 0);
    await retry.click();
  }
  const frame = page.frameLocator('.fb-html iframe');
  await frame.locator(remote ? 'body[data-end=ok]' : 'body[data-end=ok][data-relative=ok]').waitFor({ state: 'attached' });
  assert.equal(await page.locator('.fv-bar').count(), 0);
  assert.equal(sites, remote ? 0 : 1);
  assert.equal(downloads, remote ? 2 : 0);
  if (remote) {
    const opened = page.waitForEvent('popup');
    await page.locator('.fb-preview .lucide-external-link').first().evaluate(el => el.closest('button').click());
    const tab = await opened;
    await tab.frameLocator('iframe').locator('body[data-end=ok]').waitFor({ state: 'attached', timeout: 20000 });
    assert.equal(await tab.evaluate(() => window.opener), null);
    await tab.close();
  }
  // The tail API returns a sliding text window. It must never be used as
  // an entire HTML page, even when the last byte has been received.
  const follow = page.locator('.fb-preview .lucide-scroll-text').first();
  await follow.evaluate(el => el.closest('button').click());
  await page.locator('.fb-preview .cm-content').filter({hasText: 'partial tail'}).waitFor();
  assert.equal(await page.locator('.fb-html iframe').count(), 0);
  await follow.evaluate(el => el.closest('button').click());
  await frame.locator('body[data-end=ok]').waitFor({ state: 'attached' });
  await page.locator('.fv-viewseg button').last().click();
  await page.waitForSelector('.fv-bar');
  size = 50 * mib + 1;
  await page.evaluate(() => window.preview('huge.htm'));
  await page.waitForSelector('.fb-preview-body button');
  assert.equal(await page.locator('.fb-html iframe').count(), 0);
  assert.equal(downloads, remote ? 3 : 0);
  assert.equal(sites, remote ? 0 : 2);
  assert.deepEqual(errors, []);
  await page.close();
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROME || '/usr/bin/chromium' });
  try {
    for (const remote of [false, true]) await check(browser, remote);
  } finally { await browser.close(); }
})().catch(e => { console.error(e); process.exitCode = 1; });
