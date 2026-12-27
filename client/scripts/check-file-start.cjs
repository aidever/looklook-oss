// Run against Vite with Playwright and Chromium. All API traffic is mocked.
const assert = require('node:assert/strict');
const { chromium } = require('playwright-core');

async function verify(browser, width) {
  const page = await browser.newPage({
    baseURL: process.argv[2] || 'http://localhost:5173',
    viewport: { width, height: 800 }, locale: 'zh-CN', hasTouch: width < 800, isMobile: width < 800,
  });
  page.setDefaultTimeout(12000);
  page.setDefaultNavigationTimeout(60000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.addInitScript(() => {
    window.WebSocket = undefined;
    window.EventSource = class extends EventTarget { close() {} };
  });
  let gone = false, failPicker = false;
  const home = '/home/alex', project = home + '/项目 A';
  await page.route('**/api/**', route => {
    const url = new URL(route.request().url());
    if (url.pathname === '/api/fs/list') {
      const path = url.searchParams.get('path') || home;
      if (failPicker && !url.searchParams.has('files')) {
        return route.fulfill({ status: 403, json: { code: 'ROLE_FORBIDDEN' } });
      }
      const exists = !(gone && path === project);
      const name = path === home ? '项目 A' : 'docs';
      return route.fulfill({ json: {
        path: exists ? path : home, home, exists, os: 'linux', parent: path.slice(0, path.lastIndexOf('/')),
        entries: [{ name, is_dir: true }],
      } });
    }
    const json = url.pathname === '/api/status'
      ? { access: 'local', account: { allowed: true, logged_in: false }, capabilities: { os: 'linux' }, settings: {}, plugins: [], instances: [] }
      : url.pathname === '/api/workbenches' ? { workbenches: [{ id: 'test', manifest: { name: '测试' } }] }
      : { items: [], runs: [] };
    return route.fulfill({ json });
  });
  const current = name => page.locator('.fb-crumb-btn[aria-current]').filter({ hasText: name }).waitFor();
  const settings = () => page.locator('.files-heading .btn').filter({ hasText: '起始目录' }).click();
  const pickProject = async () => {
    assert.equal(await page.locator('.picker input:not([type=checkbox])').count(), 0);
    await page.locator('.picker-list button').filter({ hasText: '项目 A' }).click();
    await page.locator('.picker-selected').filter({ hasText: project }).waitFor();
    await page.locator('.picker .modal-actions .btn-primary').click();
  };
  try {
    await page.goto('/files');
    await current('alex');
    await settings();
    await page.locator('.files-start-option').last().click();
    await pickProject();
    await current('alex');
    await page.reload();
    await current('项目 A');
    await page.goto('/files?path=' + encodeURIComponent(home));
    await current('alex');
    await page.goto('/files');
    await current('项目 A');
    await settings();
    await page.locator('.files-start-option').nth(1).click();
    await page.locator('.fb-list').getByText('docs', { exact: true }).first().click();
    await current('docs');
    await page.goBack();
    await current('项目 A');
    await page.goForward();
    await current('docs');
    await page.goto('/files');
    await current('docs');
    await page.goto('/files?path=' + encodeURIComponent(project));
    await current('项目 A');
    gone = true;
    await page.goto('/files');
    await current('alex');
    await page.getByText(/无法访问.*项目 A/).waitFor();
    gone = false;
    await page.goto('/workbenches');
    const submit = page.locator('.wb-form button[type=submit]');
    await submit.waitFor();
    assert(await submit.isDisabled());
    failPicker = true;
    await page.locator('.wb-directory').click();
    await page.locator('.picker').getByText('重试', { exact: true }).waitFor();
    assert(await page.locator('.picker .modal-actions .btn-primary').isDisabled());
    failPicker = false;
    await page.locator('.picker').getByText('重试', { exact: true }).click();
    await pickProject();
    assert(await submit.isEnabled());
    const post = page.waitForRequest(r => r.method() === 'POST' && r.url().endsWith('/api/workflows/runs'));
    await submit.click();
    assert.equal((await post).postDataJSON().project_dir, project);
    assert.deepEqual(errors, []);
    console.log('Passed', width);
  } catch (error) {
    console.error(errors, (await page.locator('body').innerText()).slice(-800));
    throw error;
  } finally { await page.close(); }
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  try {
    for (const width of [1280, 360]) await verify(browser, width);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
