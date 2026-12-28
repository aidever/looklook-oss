import {expect,open,test} from 'nsh/test';

const entry='./Navigation.fixture.tsx';
for(const platform of ['android','ios'] as const){
  test(platform+' opens a search result on the first tap with the keyboard up',async()=>{
    const app=await open(entry,{platform,width:336,height:840});
    await app.type('搜索会话、项目或工具','站点');
    await app.setKeyboardHeight(290);
    await app.press('更新按钮');
    expect(app.texts()).toContain('session abcde234 demo 2026');
  });
}

test('find sessions, keep the owner and birth, filter pending work',async()=>{
  const app=await open(entry,{width:336,height:840});
  expect(app.texts()).toContain('更新按钮');
  await app.press('待处理');
  expect(app.texts()).not.toContain('更新按钮');
  await app.press('确认发布');
  expect(app.texts()).toContain('session abcde567 demo 2026');
  await app.press('待处理');
  await app.type('搜索会话、项目或工具','站点');
  expect(app.texts()).not.toContain('确认发布');
  await app.press('更新按钮');
  expect(app.texts()).toContain('session abcde234 demo 2026');
});

test('open a project, start a draft there, and use the independent escape',async()=>{
  const app=await open(entry,{width:300,height:790});
  await app.press('项目');
  await app.press('站点');
  expect(app.texts()).toContain('project p7');
  await app.press('role:button[在此新建会话]');
  expect(app.texts()).toContain('create p7');
  await app.press('经典版');
  expect(app.texts()).toContain('classic');
});

test('native runtime resolves a loopback origin and omits login data',async()=>{
  const app=await open(entry);
  await app.press('route');
  expect(app.texts()).toContain('http://127.0.0.1:17321/s/abcde234?d=other');
});

test('a replaced source cannot consume an old edit',async()=>{
  const app=await open(entry);
  await app.press('simulate');
  expect(app.texts()).toContain('draft retained');
});

test('docs always open against a project and downloads use the managed queue',async()=>{
  const app=await open(entry,{width:330,height:820});
  await app.press('工具');
  await app.press('文档');
  expect(app.texts()).toContain('文档 · 选择项目');
  await app.press('站点');
  expect(app.texts()).toContain('docs p7');
  await app.press('工具');
  await app.press('下载');
  expect(app.texts()).toContain('page downloads');
});
