// After npm run build, run from looklook-client with Playwright Chromium.
// Only built.test is served. Never forward approvals or subscriptions to a real client.
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require(process.env.PLAYWRIGHT || 'playwright');

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN || undefined });
  try {
    const page = await browser.newPage({ viewport: { width: 1340, height: 800 } });
    page.setDefaultTimeout(10000);
    const errors = [], approvals = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.addInitScript(() => {
      window.WebSocket = undefined;
      window.EventSource = class extends EventTarget {
        constructor(url) {
          super();
          if (!url.includes('/chat/events')) {
            setTimeout(() => this.onerror?.({ status: 404 }), 0);
            return;
          }
          const status = { phase: 'idle', agent: 'claude', session_id: 'test', pending: { kind: 'plan', id: 4503599627370497, input: { plan: 'test' } } };
          setTimeout(() => this.dispatchEvent(new MessageEvent('snapshot', {
            data: JSON.stringify({ status, items: [], start: 0, total: 0 }),
          })), 50);
        }
        close() {}
      };
    });
    const fixtures = {
      status: { account: { logged_in: true, allowed: true, server: 'http://example.test' }, capabilities: {}, instances: [], settings: {}, os: 'linux', version: '1.107.0', update: {} },
      me: { role: 'admin', member: { id: 'owner', role: 'admin', name: 'Owner' }, solo: true, members: [] },
      assistant: { solo: false, brain: 'demo', settings: { engine: 'claude', mode: 'ask' }, agreements: [], queue: [], waits: [], dispatches: [], stats: { of: 0, fixed: 0 }, tasks: [], replies: [] },
      instances: { items: [
        { id: 'waiting', name:'Review plan', workdir: '/repo', launch: 'claude', running: true, chat: {board:'attn',pending:'question'} },
        { id: 'stopped', workdir: '/repo', launch: 'claude', running: false },
      ] },
      'assistant/shared/threads': { threads: [{ id: 'one', title: 'Test', brain_session_id: 'team' }] },
      'pets/version': { version: 1 },
    };
    await page.route('**/*', route => {
      const { origin, pathname } = new URL(route.request().url());
      if (origin !== 'http://built.test') return route.abort();
      if (pathname.startsWith('/assets/') || pathname === '/assistant') {
        return route.fulfill({ path: path.join('static', pathname === '/assistant' ? 'index.html' : pathname) });
      }
      if (!pathname.startsWith('/api/') || pathname.endsWith('/events')) return route.fulfill({ status: 404 });
      if (pathname.endsWith('/chat/plan')) approvals.push([pathname, route.request().postDataJSON().pending_id]);
      return route.fulfill({ json: fixtures[pathname.slice(5)] ?? { items: [] } });
    });
    await page.goto('http://built.test/assistant');
    await page.locator('[data-enter-card]').waitFor();
    const focus = page.locator('.slist-status button').nth(1);
    await focus.locator('.sstatus-count').waitFor();
    assert.equal(await focus.locator('.sstatus-count').innerText(), '1');
    await focus.click();
    await page.locator('.srow').filter({hasText:'Review plan'}).waitFor();
    assert.equal(await page.locator('.srow').count(), 1);
    await page.keyboard.press('Control+Shift+a');
    await page.locator('.asst-stage[hidden]').waitFor({ state: 'attached' });
    const enter = async () => {
      await page.evaluate(() => document.activeElement.blur());
      await page.keyboard.press('Enter');
      await page.waitForTimeout(200);
    };
    await enter();
    assert.deepEqual(approvals, []);
    await page.locator('.stab-asst button').click();
    await page.locator('[data-enter-card]').waitFor();
    await enter();
    assert.deepEqual(approvals, [['/api/instances/demo/chat/plan', 4503599627370497]]);
    await page.locator('.ta-switch-btn').nth(1).click();
    await page.locator('.ta-shell [data-enter-card]').waitFor();
    await page.keyboard.press('Control+Shift+a');
    await page.locator('.asst-stage[hidden]').waitFor({ state: 'attached' });
    await enter();
    assert.deepEqual(approvals, [['/api/instances/demo/chat/plan', 4503599627370497]]);
    assert.deepEqual(errors, []);
    console.log('Assistant activation, empty tab strip and attention rows passed');
  } finally {
    await browser.close();
  }
})();
