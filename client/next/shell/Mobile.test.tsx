import { expect, open, test } from 'nsh/test';
import { usbTrial } from './generated/buildFlags';

// Exercise the actual App entry without a device or a reachable account.
// The headless driver does not render the OS WebView or connect to a server.
for (const platform of ['ios', 'android'] as const) {
  test(platform+' saves the address on the first tap while the keyboard is open',async()=>{
    const app=await open('./App.tsx',{platform,width:390,height:840,locale:'zh-CN'});
    await app.waitFor('使用管理台地址');
    await app.press('使用管理台地址');
    await app.type('管理台地址','qa.example.invalid?d=pc_1');
    await app.setKeyboardHeight(300);
    await app.press('role:button[连接]');
    await app.waitFor('id:next-workspace');
    await app.waitUntil(()=>app.storage().origin==='https://qa.example.invalid?d=pc_1');
    const reopened=await open('./App.tsx',{platform,width:390,height:840,locale:'zh-CN',storage:app.storage()});
    await reopened.waitFor('id:next-workspace');
    expect(reopened.shows('连接你的看看')).toBe(false);
  });
  test(platform+' keeps a slow page in place underneath connection details and the keyboard',async()=>{
    const address='https://qa.example.invalid?d=myPC';
    const app=await open('./App.tsx',{platform,clock:{},width:390,height:820,locale:'zh-CN',storage:{origin:address}});
    await app.setNetworkState({kind:'wifi'});
    await app.waitFor('id:next-workspace');
    const bounds=app.layout('id:next-workspace')!;
    expect(app.shows('id:next-opening')).toBe(false);
    await app.clock!.runFor(400);
    expect(app.shows('id:next-opening')).toBe(true);
    expect(app.texts()).toContain('qa.example.invalid');
    expect(app.shows('重试')).toBe(false);
    const opening=app.layout('id:next-opening')!;
    const settings=app.layout('role:button[连接设置]')!;
    await app.clock!.runFor(12500);
    expect(app.layout('id:next-opening')).toEqual(opening);
    expect(app.layout('role:button[连接设置]')).toEqual(settings);
    expect(app.shows('重试')).toBe(true);
    expect(app.layout('id:next-workspace')).toEqual(bounds);
    expect(app.texts().some(s=>s.includes('尚未连上'))).toBe(false);
    await app.press('role:button[正在等待工作区]');
    await app.waitFor('重新连接');
    expect(app.layout('id:next-workspace')).toEqual(bounds);
    if(platform==='android')await app.back();
    else await app.press('role:button[关闭]');
    expect(app.shows('重新连接')).toBe(false);
    await app.press('重试');
    await app.clock!.runFor(100);
    expect(app.layout('id:next-opening')).toEqual(opening);
    expect(app.layout('role:button[连接设置]')).toEqual(settings);
    await app.press('id:next-opening >> 连接设置');
    expect(app.value('管理台地址')).toBe(address);
    await app.press('返回工作区');
    await app.setLifecycle('background');
    await app.setNetworkState({kind:'none'});
    await app.setLifecycle('active');
    expect(app.shows('role:button[当前设备没有网络]')).toBe(true);
    await app.setNetworkState({kind:'cellular'});
    await app.clock!.runFor(2100);
    expect(app.layout('id:next-workspace')).toEqual(bounds);
    await app.setKeyboardHeight(248);
    expect(app.layout('id:next-workspace')!.height<bounds.height-190).toBe(true);
    await app.setKeyboardHeight(0);
    expect(app.layout('id:next-workspace')).toEqual(bounds);
    expect(app.storage().origin).toBe(address);
  });
  test(platform+' opens official web sign-in with no address to paste',async()=>{
    const app=await open('./App.tsx',{platform,width:360,height:790,locale:'zh-CN'});
    await app.waitFor('通过网页登录');
    await app.press('通过网页登录');
    await app.waitFor('looklook.dev');
    if(platform==='android')await app.back();
    else await app.press('role:button[返回]');
    expect(app.shows('looklook.dev')).toBe(false);
    expect(app.shows('通过网页登录')).toBe(true);
    expect(app.storage().origin).toBeUndefined();
  });
  test(platform+' keeps the console address separate from access links and offers Classic before a response', async()=>{
    const app=await open('./App.tsx',{platform,width:375,height:800,locale:'zh-CN'});
    await app.waitFor('连接你的看看');
    expect(app.shows('通过网页登录')).toBe(true);
    expect(app.shows('管理台地址')).toBe(false);
    await app.press('使用管理台地址');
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
    const address='https://console.example.invalid?d=pc_1';
    expect(app.storage().origin).toBe(address);
    const cold=await open('./App.tsx',{platform,width:375,height:800,locale:'zh-CN',storage:app.storage()});
    await cold.waitFor('role:button[经典版]');
    expect(cold.shows('连接你的看看')).toBe(false);
    await cold.press('role:button[连接设置]');
    expect(cold.value('管理台地址')).toBe(address);
    await cold.press('下次启动时重新选电脑');
    await cold.waitUntil(()=>cold.storage().origin===undefined);
  });
}

if(usbTrial)test('Android USB needs no default network after returning from the background',async()=>{
  const app=await open('./App.tsx',{platform:'android',clock:{},width:390,height:820,locale:'zh-CN'});
  await app.setNetworkState({kind:'none'});
  await app.press('通过 USB 配对');
  await app.waitFor('id:next-workspace');
  const bounds=app.layout('id:next-workspace')!;
  await app.setLifecycle('background');
  await app.setLifecycle('active');
  await app.clock!.runFor(1500);
  expect(app.shows('role:button[当前设备没有网络]')).toBe(false);
  expect(app.layout('id:next-workspace')).toEqual(bounds);
  expect(app.storage().origin).toBeUndefined();
});

if(usbTrial)test('Android USB trial never offers the paired origin to another browser',async()=>{
  const app=await open('./App.tsx',{platform:'android',width:360,height:790,locale:'zh-CN'});
  await app.press('通过 USB 配对');
  expect(app.storage().origin).toBeUndefined();
  await app.press('role:button[经典版]');
  await app.waitFor('返回 Next');
  expect(app.shows('role:button[复制地址]')).toBe(false);
  expect(app.shows('role:button[浏览器打开]')).toBe(false);
  expect(app.storage().origin).toBeUndefined();
});
