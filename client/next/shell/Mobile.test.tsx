import { expect, open, test } from 'nsh/test';
import { usbTrial } from './generated/buildFlags';

// Exercise the actual App entry without a device or a reachable account.
// The headless driver does not render the OS WebView or connect to a server.
for (const platform of ['ios', 'android'] as const) {
  test(platform+' keeps the console address separate from access links and offers Classic before a response', async()=>{
    const app=await open('./App.tsx',{platform,width:375,height:800,locale:'zh-CN'});
    await app.waitFor('连接你的看看');
    expect(app.shows('通过 USB 配对')).toBe(usbTrial && platform==='android');
    for(const url of ['http://127.0.0.1:1234','https://console.example.invalid/?grant=test']){
      await app.clear('管理台地址');
      await app.type('管理台地址',url);
      await app.press('连接');
      expect(app.texts()).toContain('请填写 HTTPS 管理台地址，参数只支持电脑编号 ?d=。');
      expect(app.storage().origin).toBeUndefined();
    }
    await app.clear('管理台地址');
    await app.type('管理台地址','https://console.example.invalid/static/next/?d=pc_1');
    await app.press('连接');
    await app.waitFor('role:button[经典版]');
    await app.press('role:button[经典版]');
    await app.waitFor('返回 Next');
    expect(app.shows('role:button[浏览器打开]')).toBe(true);
    if(platform==='android')await app.back();
    else await app.press('返回 Next');
    expect(app.shows('返回 Next')).toBe(false);
    await app.press('role:button[连接设置]');
    expect(app.value('管理台地址')).toBe('https://console.example.invalid?d=pc_1');
    expect(app.storage().origin).toBeUndefined();
  });
}

if(usbTrial)test('Android USB trial never offers the paired origin to another browser',async()=>{
  const app=await open('./App.tsx',{platform:'android',width:360,height:790,locale:'zh-CN'});
  await app.press('通过 USB 配对');
  await app.press('role:button[经典版]');
  await app.waitFor('返回 Next');
  expect(app.shows('role:button[复制地址]')).toBe(false);
  expect(app.shows('role:button[浏览器打开]')).toBe(false);
  expect(app.storage().origin).toBeUndefined();
});
