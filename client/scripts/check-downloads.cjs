// Run with Vite, Playwright and a local browser. Only loopback test responses are used.
const assert = require('node:assert/strict');
const { chromium, webkit } = require('playwright-core');
const origin = process.env.UI_ORIGIN || 'http://localhost:5187';

async function check(engine, mode) {
  const desktop = mode === 'desktop';
  const browser = await engine.launch({ executablePath: engine === chromium ? process.env.CHROME : process.env.WEBKIT });
  try {
    const page = await browser.newPage({ locale: 'zh-CN', viewport: { width: desktop ? 1180 : 320, height: 680 }, hasTouch: !desktop, isMobile: !desktop });
    page.setDefaultTimeout(30000);
    let managerModule;
    page.on('request', req => {
      if (new URL(req.url()).pathname === '/src-ui/shared/DownloadManager.jsx') managerModule = req.url();
    });
    const errors = [], calls = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.addInitScript(mode => {
      window.__LOOKLOOK_DESKTOP__ = mode === 'desktop';
      window.WebSocket = undefined;
      window.EventSource = class extends EventTarget { close() {} };
      window.saved = '';
      if (mode === 'android') {
        window.LookLookSave = { postMessage() { this.onmessage({ data: window.cancelSave ? 'cancel' : 'test' }); } };
        window.LookLookNative = { writeDownload(token, b64) { window.saved += atob(b64); return token === 'test'; } };
      } else {
        Object.defineProperties(navigator, {
          canShare: { value: () => true },
          share: { value: async data => { window.saved = await data.files[0].text(); } },
        });
      }
    }, mode);
    let items = [];
    await page.route('**/*', route => {
      const r = route.request(), u = new URL(r.url()), path = u.pathname;
      if (u.origin !== origin) return route.abort();
      if (!path.startsWith('/api/')) return route.continue();
      if (path === '/api/desktop/downloads') {
        if (r.method() === 'POST') {
          calls.push(r.postDataJSON());
          items = [{ id: 'a', state: 'done', filename: calls.at(-1).filename, received: 4, started_at: Date.now() }];
        }
        return route.fulfill({ json: { items } });
      }
      if (path === '/api/desktop/downloads/a' && r.method() === 'DELETE') {
        items = [];
        return route.fulfill({ status: 204 });
      }
      if (path.endsWith('/chat/artifact')) {
        calls.push(r.headers()['x-ll-device']);
        return route.fulfill({ body: 'test', contentType: 'application/octet-stream' });
      }
      const json = path === '/api/status' ? { access: 'local', account: { allowed: true, logged_in: false }, capabilities: { os: 'linux' }, settings: { theme: 'light' }, instances: [], plugins: [] } : { items: [], devices: [] };
      return route.fulfill({ json });
    });
    await page.goto(origin + '/scripts/controls.html');
    await page.getByText('弹窗内选择').click();
    await page.locator('.modal').waitFor();
    await page.keyboard.press('Escape');
    await page.goto(origin + '/new');
    await page.locator('.dl-trigger:visible, .rail-btn[aria-label="下载管理"]:visible').first().waitFor();
    await page.evaluate(() => {
      const link = Object.assign(document.createElement('a'), { href: '/api/instances/demo/chat/artifact?path=demo.txt&download=1&__lldev=pc1', download: 'demo.txt' });
      document.body.append(link);
      link.click();
    });
    await page.locator(desktop ? '.dl-done' : '.dl-ready').waitFor();
    assert.equal(calls.length, 1);
    assert.equal(desktop ? calls[0].device : calls[0], 'pc1');
    assert(await page.locator('.dl-manager').evaluate(el => el.scrollWidth <= el.clientWidth));
    await page.locator('.dl-search input').fill('nope');
    await page.locator('.dl-empty').waitFor();
    await page.locator('.dl-search input').fill('demo');
    if (!desktop) {
      if (mode === 'android') {
        await page.evaluate(() => { window.cancelSave = true; });
        await page.locator('.dl-actions button').first().click();
        await page.locator('.dl-ready').waitFor();
        assert.equal(await page.evaluate(() => window.saved), '');
        await page.evaluate(() => { window.cancelSave = false; });
      }
      await page.locator('.dl-actions button').first().click();
      await page.waitForFunction(() => window.saved === 'test');
      await page.locator(mode === 'android' ? '.dl-done' : '.dl-shared').waitFor();
    }
    await page.locator('.dl-actions button').last().click();
    await page.locator('.dl-empty').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('.dl-manager').waitFor({ state: 'hidden' });
    if (!desktop) {
      await page.evaluate(async url => {
        const { saveExport } = await import(url);
        saveExport(new Blob(['export']), 'history.csv');
      }, managerModule);
      await page.locator('.dl-ready').waitFor();
      assert.match(await page.locator('.dl-ready').innerText(), /history.csv/);
    }
    assert.deepEqual(errors, []);
    console.log(mode, 'ok');
  } finally { await browser.close(); }
}
(async () => {
  await check(chromium, 'android');
  await check(chromium, 'desktop');
  await check(webkit, 'ios');
})().catch(e => { console.error(e); process.exitCode = 1; });
