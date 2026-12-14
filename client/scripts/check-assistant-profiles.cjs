// Run from looklook-client after npm run build, with Playwright Chromium installed:
// node scripts/check-assistant-profiles.cjs
// The real /assistant entrypoint and both desktop/touch selectors, with a
// deterministic gateway fixture. No model calls or local profile reads.
const {
  chromium
} = require(process.env.PLAYWRIGHT || 'playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const root = path.resolve(process.env.STATIC || 'static');
(async () => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || undefined
  });
  try {
    for (const mobile of [false, true]) {
      const page = await browser.newPage({
        locale: mobile ? 'zh-CN' : 'en-US',
        viewport: {
          width: mobile ? 376 : 1340,
          height: 800
        },
        hasTouch: mobile,
        isMobile: mobile
      });
      page.setDefaultTimeout(7000);
      const errors = [],
        requests = [],
        read = [];
      const layout = mobile ? 'mobile zh-CN' : 'desktop en-US';
      page.on('pageerror', e => errors.push(e.message));
      let enabled = false,
        failList = false,
        failPut = false,
        mismatch = false,
        blocked = false,
        engine = 'claude',
        ids = {},
        selected = {},
        legacy = false,
        stale = false,
        release = null;
      const data = () => ({
        brain: enabled ? ids[engine] : null,
        solo: true,
        settings: {
          engine,
          mode: 'ask'
        },
        tasks: [],
        dispatches: [],
        agreements: [],
        projects: [],
        stats: {
          fixed: 0,
          of: 0
        },
        tools: [],
        waits: [],
        queue: [],
        engines: ['claude', 'codex', 'agy'].map(id => ({
          id,
          installed: true,
          has_brain: !!ids[id],
          ...(legacy ? {} : {
            brain_profile: {
              selected: selected[id] || null,
              active: selected[id] || 'official',
              name: selected[id] ? id + ' company' : 'Local',
              busy: blocked,
              unavailable: false
            }
          })
        }))
      });
      await page.route('**/*', r => {
        if (!r.request().url().startsWith('http://built.test/')) return r.abort();
        const pathname = new URL(r.request().url()).pathname;
        const f = path.join(root, ['/assistant', '/'].includes(pathname) ? 'index.html' : pathname);
        if (!f.startsWith(root + '/') || !fs.existsSync(f) || !fs.statSync(f).isFile()) return r.fulfill({
          status: 404
        });
        return r.fulfill({
          path: f
        });
      });
      await page.route('**/api/**', async r => {
        const p = new URL(r.request().url()).pathname,
          m = r.request().method();
        read.push(p);
        const fail = code => r.fulfill({
          status: 400,
          json: {
            error: {
              code
            }
          }
        });
        let d = {
          items: []
        };
        if (p === '/api/status') d = {
          account: {
            logged_in: true,
            email: 'fixture@example.test',
            server: 'http://example.test'
          },
          capabilities: {},
          instances: [],
          settings: {},
          os: 'linux',
          version: '1.107.0',
          update: {
            current: '1.107.0'
          }
        };
        if (p === '/api/pets/version') d = {
          version: 1
        };
        if (p === '/api/me') d = {
          role: 'admin',
          member: {
            id: 'owner',
            role: 'admin',
            name: 'Owner'
          },
          solo: true,
          members: []
        };
        if (p === '/api/assistant') d = data();
        if (p === '/api/assistant/enable' || p === '/api/assistant/settings') {
          const body = r.request().postDataJSON();
          requests.push({
            p,
            m,
            body
          });
          if (failPut) {
            failPut = false;
            return fail('ASSISTANT_PROFILE_BUSY');
          }
          if (mismatch) {
            mismatch = false;
            return r.fulfill({
              json: {
                brain: ids[engine],
                settings: {
                  engine
                }
              }
            });
          }
          enabled = true;
          engine = body.engine;
          ids[engine] = 'brain-' + engine;
          selected[engine] = body.brain_profile;
          const state = data();
          d = {
            brain: ids[engine],
            settings: state.settings,
            brain_profile: state.engines.find(e => e.id === engine).brain_profile
          };
        }
        if (/^\/api\/(agy|claude|codex)-profiles$/.test(p)) {
          const agent = p.split('/')[2].split('-')[0];
          if (failList) {
            failList = false;
            return fail('CLIENT_UNREACHABLE');
          }
          if (stale && agent === 'claude') {
            stale = false;
            await new Promise(resolve => release = resolve);
          }
          d = {
            default: 'official',
            profiles: [{
              id: 'official',
              name: 'Local',
              kind: 'official'
            }, {
              id: agent + '-alt',
              name: agent + ' company',
              kind: 'official'
            }, ...(agent === 'agy' ? [] : [{
              id: agent + '-api',
              name: agent + ' relay',
              kind: 'api',
              key_set: true
            }, {
              id: agent + '-broken',
              name: 'NoKey API',
              kind: 'api',
              key_set: false
            }])]
          };
        }
        if (p.match(/\/chat$/)) d = {
          items: [],
          status: {
            phase: 'idle',
            agent: engine,
            caps: {},
            background: [],
            queue: [],
            agents: []
          },
          start: 0,
          total: 0
        };
        if (p.match(/\/instances\/brain-[a-z]+$/)) d = {
          id: ids[engine],
          launch: engine,
          chat_ui: true,
          [engine + '_profile']: selected[engine]
        };
        if (p.endsWith('/events')) return r.fulfill({
          status: 404
        });
        await r.fulfill({
          json: d
        });
      });
      const dialog = page.locator('.asst-profile-dialog');
      const identity = page.locator('.asst-identity');
      const account = page.locator('.asst-profile-field .select');
      const switchButton = dialog.locator('.btn-primary');
      const pick = async label => page.getByRole('option').filter({
        hasText: label
      }).click();
      try {
        await page.goto('http://built.test/assistant', {
          waitUntil: 'domcontentloaded'
        });
        await account.waitFor();
        const reveal = () => account.evaluate(el => {
          el.scrollIntoView({
            block: 'center',
            behavior: 'instant'
          });
          return new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done())));
        });
        await reveal();
        await account.click();
        await pick('claude company');
        await page.locator('.asst-setup [role=radio]').filter({
          hasText: 'Codex'
        }).first().click();
        await reveal();
        await account.click();
        assert(await page.getByRole('option').filter({
          hasText: 'NoKey API'
        }).isDisabled());
        await pick('codex relay');
        assert.equal(requests.length, 0);
        await page.locator('.asst-pad .btn-primary').last().click();
        await identity.waitFor();
        assert.deepEqual(requests[0], {
          p: '/api/assistant/enable',
          m: 'POST',
          body: {
            engine: 'codex',
            mode: 'ask',
            brain_profile: 'codex-api',
            expected_brain: ''
          }
        });
        console.log('PASS', layout, 'create, catalog isolation, disabled missing key');
        await identity.click();
        await account.click();
        await pick('codex company');
        await dialog.locator('.btn-ghost').click();
        assert.equal(requests.length, 1);
        await identity.click();
        await account.click();
        await pick('codex company');
        failPut = true;
        await switchButton.click();
        await dialog.getByText(/pending approval|等待确认/).waitFor();
        await account.waitFor();
        assert((await account.innerText()).includes('codex company'));
        await switchButton.click();
        await dialog.waitFor({
          state: 'hidden'
        });
        assert.deepEqual(requests.at(-1), {
          p: '/api/assistant/settings',
          m: 'PUT',
          body: {
            engine: 'codex',
            brain_profile: 'codex-alt',
            expected_brain: 'brain-codex'
          }
        });
        console.log('PASS', layout, 'cancel leaves unchanged, busy failure retains choice, successful save');
        await identity.click();
        await account.waitFor();
        await account.click();
        await pick(/Follow default|跟随默认/);
        mismatch = true;
        await switchButton.click();
        await dialog.getByText(/Could not confirm|未能确认/).waitFor();
        await switchButton.click();
        await dialog.waitFor({
          state: 'hidden'
        });
        assert.equal(requests.at(-1).body.brain_profile, '');
        console.log('PASS', layout, 'receipt mismatch rejected, follow default');
        failList = true;
        await identity.click();
        await dialog.locator('.btn-sm').filter({
          hasText: /Retry|重新加载/
        }).click();
        await account.waitFor();
        stale = true;
        await dialog.locator(':scope > .select').click();
        await pick('Claude Code');
        await dialog.locator(':scope > .select').click();
        await pick('Antigravity');
        await account.waitFor();
        assert.equal(typeof release, 'function', 'pending stale catalog');
        release();
        await account.click();
        await pick('agy company');
        if (process.env.SCREENSHOTS) await page.screenshot({
          path: path.join(process.env.SCREENSHOTS, 'profile-' + mobile + '.png')
        });
        await switchButton.click();
        await dialog.waitFor({
          state: 'hidden'
        });
        assert.deepEqual(requests.at(-1).body, {
          engine: 'agy',
          brain_profile: 'agy-alt',
          expected_brain: 'brain-codex'
        });
        await page.getByRole('button', {
          name: /Antigravity.*agy company/
        }).waitFor();
        const sizes = await page.locator('.asst-head').evaluate(el => [el.scrollWidth, el.clientWidth]);
        assert(sizes[0] <= sizes[1] + 1, String(sizes));
        if (!mobile) assert(await identity.locator('small').evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'visible account name');
        blocked = true;
        await page.reload();
        await identity.click();
        await account.waitFor();
        await account.click();
        await pick(/^Local/);
        assert(await switchButton.isDisabled(), 'block changes during active work');
        blocked = false;
        console.log('PASS', layout, 'catalog retry and stale-list race, engine+account committed atomically, header width', sizes);
        legacy = true;
        await page.reload();
        await page.locator('.asst-head > .select').first().waitFor();
        assert.equal(await identity.count(), 0);
        assert.deepEqual(errors, []);
        console.log('PASS', layout, 'legacy gateway, no page errors');
      } catch (e) {
        console.error('UI', (await page.locator('body').innerText()).slice(-1200), 'errors', errors, 'requests', requests, 'recent calls', read.slice(-20));
        throw e;
      } finally {
        await page.close();
      }
    }
  } finally {
    await browser.close();
  }
})().catch(e => {
  console.error(e);
  process.exitCode = 1;
});
