import { expect, open, test } from 'nsh/test';

const entry='./Desktop.fixture.tsx';

test('reactivation keeps the same editor and a cancelled close leaves changes in place',async()=>{
  const app=await open(entry,{platform:'linux'});
  const win=app.window('main');
  const dialogs:string[]=[];
  app.onDialog(dialog=>{
    dialogs.push(dialog.title||'');
    return '继续编辑';
  });
  await app.press('编辑文件');
  await app.reopen();
  await app.waitFor('应用到草稿');
  await win.pressClose();
  await app.waitFor('应用到草稿');
  expect(dialogs).toEqual(['关闭看看 Next？']);
  await app.press('应用到草稿');
  await win.pressClose();
  await app.waitUntil(()=>win.state()===null);
  expect(dialogs.length).toBe(1);
});

test('quit and close both protect the unapplied edit, only discard closes',async()=>{
  const app=await open(entry,{platform:'macos'});
  const win=app.window('main');
  let requests=0;
  app.onDialog(()=>++requests===1?null:'放弃修改并关闭');
  await app.press('编辑文件');
  await app.quitRequest();
  expect(app.quit()).toBe(false);
  await app.waitFor('应用到草稿');
  await win.pressClose();
  await app.waitUntil(()=>win.state()===null);
  expect(requests).toBe(2);
  // A source run on macOS can remain in the Dock. The portable desktop
  // build also checks that its final window exits the native process.
  await app.reopen();
  await app.waitFor('编辑文件');
});
