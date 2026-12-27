import test from 'node:test';
import assert from 'node:assert/strict';
import { ensureProjectFolder } from '../../src-ui/shared/projectFolder.js';
import { projectWriter } from '../../src-ui/shared/projectWriter.js';
import { externalLink, panelPath } from '../shell/model.ts';
import { draftFiles } from '../studio/draftFiles.js';
import { changeSession } from '../../src-ui/shared/sessionArchive.js';
import { consoleHost } from '../../src-ui/shared/consoleHost.js';

test('a stale or unreadable project snapshot can never be written',async()=>{
  const save=projectWriter();
  let current=true, writes=0;
  const api={get:async()=>{throw Error('offline')},put:async()=>writes++};
  await assert.rejects(save('pc',api,()=>[],()=>current),/offline/);
  api.get=async()=>({});
  await assert.rejects(save('pc',api,()=>[],()=>current),/missing/);
  api.get=async()=>{current=false;return {items:[]}};
  await assert.rejects(save('pc',api,()=>[],()=>current),/identity/);
  assert.equal(writes,0);
});

test('simultaneous local project actions merge into the verified list and do not retry an unknown write',async()=>{
  const save=projectWriter();
  let items=[{workdir:'a',pinned:true,shell:'sh'}],calls=0;
  const api={
    get:async()=>({items}),
    put:async(path,req)=>{
      calls++;
      assert.equal(path,'/projects');
      assert.deepEqual(req.if_items,items);
      items=req.items;
      if(calls===2)throw Error('response lost');
      return {items};
    },
  };
  const add=dir=>save(null,api,old=>[...old,{workdir:dir}],()=>true);
  const first=add('b');
  const second=add('c');
  await first;
  await assert.rejects(second,/response lost/);
  assert.equal(calls,2);
  const updated=await add('d');
  assert.deepEqual(updated,[{workdir:'a',pinned:true,shell:'sh'},{workdir:'b'},{workdir:'c'},{workdir:'d'}]);
  assert.equal(calls,3);
  items=Array.from({length:200},(_,i)=>({workdir:String(i)}));
  await assert.rejects(add('e'),/too many/);
  assert.equal(calls,3);
});

test('adding a folder uses the resolved path and preserves another window’s changes during mkdir', async () => {
  const save = projectWriter();
  const log = [];
  const peer = { workdir: '/other', pinned: true };
  let items = [];
  const api = {
    get: async path => {
      log.push(path);
      return path === '/projects' ? { items } : { path: '/home', home: '/home', exists: false };
    },
    post: async (path, body) => {
      log.push(path);
      assert.deepEqual(body, { path: '/home', name: 'new' });
      items = [peer];
      return { path: '/home/new' };
    },
    put: async (path, body) => {
      log.push('PUT ' + path);
      assert.deepEqual(body.if_items, [peer]);
      return { items: body.items };
    },
  };
  let folder;
  const result = await save('pc', api, old => [{ workdir: folder }, ...old], () => true, async (client, check) => {
    folder = await ensureProjectFolder(client, '~/new', check);
  });
  assert.deepEqual(log, ['/fs/list?path=~%2Fnew', '/fs/mkdir', '/projects', 'PUT /projects']);
  assert.deepEqual(result, [{ workdir: '/home/new' }, peer]);
});

test('a changed account or device stops all remaining folder and project writes', async () => {
  for (const stop of ['list', 'first', 'last', 'collision']) {
    let current = true;
    const created = [];
    const api = {
      get: async path => {
        assert.equal(path, '/fs/list?path=%2Fa%2Fb');
        if (stop === 'list') current = false;
        return { path: '/', exists: false };
      },
      post: async (path, body) => {
        assert.equal(path, '/fs/mkdir');
        created.push(body.name);
        if (stop !== 'last' || body.name === 'b') current = false;
        if (stop === 'collision') throw Object.assign(Error(), { code: 'FILE_EXISTS' });
        return { path: '/' + created.join('/') };
      },
      put: async () => assert.fail('unexpected project write'),
    };
    await assert.rejects(projectWriter()('pc', api, () => [], () => current,
      (client, check) => ensureProjectFolder(client, '/a/b', check)), { code: 'INVALID_ACTOR_CAP' });
    assert.deepEqual(created, stop === 'list' ? [] : stop === 'last' ? ['a', 'b'] : ['a']);
  }
});

test('secondary views accept file and terminal routes only. Browser prompts reject privileged protocols',()=>{
  assert.equal(panelPath('/view?path=%2Fdocs%2Freadme.md&line=20&diff=1&id=abcde222&token=no&device=pc'),'/view?path=%2Fdocs%2Freadme.md&id=abcde222&line=20&diff=1');
  assert.equal(panelPath('/t/abcde234?d=pc&start=1'),'/t/abcde234?d=pc');
  for(const path of ['/view?path=%0A','/view?path=a&device=../pc','/view?path=f&id=1','/api/secret','//f/t/abcde234','/t/abcde234/..','https://example.test/'])assert.equal(panelPath(path),'');
  for(const link of ['file:///x','blob:https://a.test/x','javascript:void(1)','http://user@x.com','http://invalid\\x','https://user:pass@a.test','https://x.com\n'])assert.equal(externalLink(link),null);
  assert.equal(externalLink('https://app.example:9888/login?secret=abc').host,'https://app.example:9888');
});

test('byte fallback can round-trip file name, type, modification time and non-text data',async()=>{
  const a=new File([Uint8Array.from([0,1,232,255])],'笔记.bin',{type:'application/octet-stream',lastModified:8729});
  let row;
  assert.equal(await draftFiles.write({text:[a],mtime:5,at:8},async d=>{row=structuredClone(d);return true}),true);
  const [b]=draftFiles.read(row).text;
  for(const key of ['name','type','lastModified','size'])assert.equal(b[key],a[key]);
  assert.deepEqual(await b.arrayBuffer(),await a.arrayBuffer());
  assert.equal(draftFiles.read({text:[null]}),null);
});

test('only delete a scoped Next draft after a matching server acknowledgement',async()=>{
  const log=[];
  globalThis.localStorage={removeItem:key=>log.push(key)};
  consoleHost.archiving=(item,dev)=>()=>log.push(dev+'/'+item.id);
  const client={device:'pc',del:async()=>{throw Error('unknown')}};
  const item={id:'abcde222',archived_at:2};
  try{
    await assert.rejects(changeSession(client,item,'delete'));
    assert.deepEqual(log,[]);
    client.del=async()=>{};
    await changeSession(client,item,'delete');
    assert.deepEqual(log,['pc/abcde222']);
  }finally{delete consoleHost.archiving;delete globalThis.localStorage}
});
