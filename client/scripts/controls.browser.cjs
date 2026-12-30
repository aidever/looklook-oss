// Start Vite first. Run with playwright-core and Chromium installed.
const assert = require('node:assert/strict');
const { chromium } = require('playwright-core');

async function verify(browser, mobile, colorScheme) {
  const page = await browser.newPage({
    viewport: { width: mobile ? 360 : 1280, height: 800 },
    hasTouch: mobile, isMobile: mobile, colorScheme,
  });
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('console', msg => { if (msg.type() === 'error') errors.push(msg.text()); });
  const key = k => page.keyboard.press(k);
  const click = el => mobile ? el.tap() : el.click();
  const button = name => page.getByRole('button', { name, exact: true });
  const menu = page.getByRole('listbox');
  const picker = page.locator('form [role=combobox]');
  const tr = page.locator('.tr-user-sent-btn');
  try {
    if (!mobile) await page.addInitScript(() => { window.__LOOKLOOK_DESKTOP__ = true; });
    await page.goto(new URL('/scripts/controls.html', process.argv[2] || 'http://localhost:5173').href);
    await tr.waitFor();
    await click(tr);
    await page.getByText('Show translation').waitFor();
    assert.equal(await tr.evaluate(el => getComputedStyle(el).outlineStyle), 'none');
    await click(page.locator('h1'));
    await key('Tab');
    assert(await tr.evaluate(el => {
      const s = getComputedStyle(el);
      return el.matches(':focus-visible') && s.outlineColor === s.color && s.outlineStyle === 'solid' && parseFloat(s.borderRadius) > 0;
    }));
    await click(button('提交'));
    await page.getByRole('alert').waitFor();
    assert(await picker.evaluate(el => el === document.activeElement));
    if (mobile) await click(picker);
    else await key('Enter');
    await menu.waitFor();
    assert.equal(await menu.evaluate(el => el.classList.contains('menu-pop-sheet')), mobile);
    assert.equal(await menu.locator('.menu-pop-head').count(), 2);
    const rect = await menu.boundingBox();
    assert(rect.x >= 0 && rect.x + rect.width <= page.viewportSize().width + 1);
    if (mobile) await click(menu.getByText('个人浏览器'));
    else {
      await key('ArrowDown');
      await key('Enter');
    }
    await click(button('提交'));
    assert.equal(await page.locator('output').textContent(), 'c');
    await click(button('弹窗内选择'));
    const dialog = page.getByRole('dialog');
    await click(dialog.getByRole('combobox'));
    await menu.waitFor();
    await key('Escape');
    await menu.waitFor({ state: 'hidden' });
    assert(await dialog.isVisible());
    await key('Escape');
    await dialog.waitFor({ state: 'hidden' });
    await click(button('手动复制'));
    const copy = dialog.locator('textarea');
    assert.equal(await copy.inputValue(), '第一行\n第二行');
    assert(await copy.evaluate(el => el.readOnly && el.selectionStart === 0 && el.selectionEnd === el.value.length));
    await key('Escape');
    const field = page.getByPlaceholder('请输入名称');
    const context = page.locator('.context-menu');
    await field.fill('Keep this draft');
    if (mobile) {
      for (const target of [field, page.locator('h1')]) {
        assert(await target.evaluate(el => el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))));
      }
      assert.equal(await context.count(), 0);
    } else {
      await field.click({ button: 'right' });
      await context.waitFor();
      await context.getByRole('menuitem').last().click();
      assert(await field.evaluate(el => el.selectionStart === 0 && el.selectionEnd === el.value.length));
      await field.click({ button: 'right' });
      await key('ArrowDown');
      await key('Escape');
      assert(await field.evaluate(el => document.activeElement === el));
      await context.waitFor({ state: 'hidden' });
      assert.equal(await field.inputValue(), 'Keep this draft');
      assert(await page.locator('h1').evaluate(el =>
        !el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))));
    }
    await click(button('填写意见'));
    await dialog.locator('input').fill('draft');
    await key('Escape');
    await page.getByText('取消', { exact: true }).waitFor();
    assert.deepEqual(errors, []);
    console.log('Passed', page.viewportSize().width, colorScheme);
  } catch (error) {
    console.error(errors, await page.locator('body').innerText());
    throw error;
  } finally { await page.close(); }
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  try {
    for (const mobile of [false, true]) {
      for (const scheme of ['light', 'dark']) await verify(browser, mobile, scheme);
    }
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
