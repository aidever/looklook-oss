import test from 'node:test';
import assert from 'node:assert/strict';
import { projectIndex, projectHistory, touchExisting, removeFromCatalog } from './projectCatalog.js';

const root = { id:'main', workdir:'/repo', workspaces:[
  { id:1, workdir:'/repo', status:'ready' },
  { id:2, workdir:'/released', status:'missing' },
] };
const alias = { id:'old', parent_id:'main', legacy:true, workdir:'/released' };

test('a released checkout stays with its project without retargeting history', () => {
  const index = projectIndex([alias,root]);
  const p = index.resolve('/released', 2);
  assert.equal(p.id, root.id);
  assert.deepEqual(p.workdirs,['/repo','/released']);
  assert.equal(index.projects.length,1);
  const result = projectHistory(p, [
    { workdir:'/repo', total:2, counts:{codex:2}, items:[{agent:'codex',id:'a'}] },
    { workdir:'/released', total:1, counts:{codex:1}, items:[{agent:'codex',id:'b'}] },
  ]);
  assert.equal(result.total,3);
  assert.equal(result.counts.codex,3);
  assert.equal(result.items.find(c => c.id==='b').workdir,'/released');
});
test('removal includes aliases, preserves unrelated clones and resume never recreates a project', () => {
  const clone = {id:'other', workdir:'/clone',remote:'same'};
  const list = removeFromCatalog([root,alias,clone],'/repo');
  assert.deepEqual(list,[clone]);
  assert.equal(touchExisting(list,'/released',{}),list);
  assert.equal(projectIndex(list).resolve('/released',2),undefined);
  assert.equal(touchExisting([root,alias],'/released',{launch:'codex'})[0].workdir,'/repo');
});
test('only unconfirmed missing legacy entries disappear, not explicit, pinned or unknown projects', () => {
  const missing = {id:'x',workdir:'/x',legacy:true,workspaces:[{id:3,workdir:'/x',status:'missing'}]};
  assert.equal(projectIndex([missing]).projects.length,0);
  for (const p of [{...missing,legacy:false},{...missing,pinned:true},{...missing,workspaces:[]}]) {
    assert.equal(projectIndex([p]).projects.length,1);
  }
});

test('workspace IDs are scoped to one device and Windows folder matching ignores case', () => {
  const windows = projectIndex([{id:'pc', workdir:'D:\\Code',workspaces:[{id:2,workdir:'D:\\Code'}]}]);
  assert.equal(windows.resolve('d:/code/').id,'pc');
  assert.equal(windows.resolve('D:\\Code',2).id,'pc');
  assert.equal(projectIndex([root]).resolve('/released',2).id,'main');
  assert.equal(projectIndex([root]).resolve('/repo/subfolder'),undefined);
});
