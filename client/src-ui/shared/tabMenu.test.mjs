import { test } from 'node:test';
import assert from 'node:assert/strict';
import { tabMenuTargets, menuPlacement, menuKeyIndex, menuDismissKey, restoreBatchOrder, siblingTabs, confirmedTabCatalog, tabCatalogState } from './tabMenu.js';

test('snapshot never sweeps in new/moved-right tabs or a newly pinned tab', () => {
 const result = tabMenuTargets(['l','t','r','p','d'], ['t','l','new','p','r'], 't', ['p'], 'l', () => true);
 assert.deepEqual(result, { others:['l','r'], right:['r'], all:['l','t','r'], stopped:['r'] });
});
test('only eligible stopped tabs, never context or active; a vanished target is inert', () => {
 const ids=['t','view','busy','off','unknown','done'];
 assert.deepEqual(tabMenuTargets(ids,ids,'t',[],'view', id=>['t','view','done'].includes(id)).stopped,['done']);
 assert.deepEqual(tabMenuTargets(ids,ids.slice(1),'t',[],'view',()=>true), {others:[],right:[],all:[],stopped:[]});
});
test('pinning the target never makes it a bulk-close target', () => {
 const ids=['pin','t']; assert.deepEqual(tabMenuTargets(ids,ids,'t',ids,'t',()=>true).all,[]);
});
test('menu fits at viewport edges and keyboard wraps enabled items', () => {
 assert.deepEqual(menuPlacement(900,600,260,350,960,640),{left:692,top:282});
 assert.deepEqual(menuPlacement(-3,-5,120,150,400,300),{left:8,top:8});
 assert.equal(menuKeyIndex('ArrowUp',0,4),3);assert.equal(menuKeyIndex('ArrowDown',3,4),0);
 assert.equal(menuKeyIndex('Home',2,4),0);assert.equal(menuKeyIndex('End',0,4),3);
 assert.equal(menuKeyIndex('Escape',1,4),null);assert.equal(menuKeyIndex('Home',1,0),null);
});

test('dismissal keeps normal focus traversal and never swallows session or OS tab shortcuts', () => {
  assert.equal(menuDismissKey({ key: 'Escape' }), 'escape');
  assert.equal(menuDismissKey({ key: 'Tab', shiftKey: true }), 'tab');
  for (const mod of ['ctrlKey', 'metaKey', 'altKey']) {
    assert.equal(menuDismissKey({ key: 'Tab', [mod]: true, shiftKey: false }), 'shortcut');
    assert.equal(menuDismissKey({ key: 'Tab', [mod]: true, shiftKey: true }), 'shortcut');
  }
  assert.equal(menuDismissKey({ key: 'Enter' }), null);
});


test('one batch restores 39 hidden tabs even though the closed history only keeps 20', () => {
 const ids=Array.from({length:40},(_,n)=>String(n));
 assert.deepEqual(restoreBatchOrder(ids,[ids[11]],ids.filter(id=>id!==ids[11]),40).next,ids);
 assert.deepEqual(restoreBatchOrder(ids,[],ids,40).next,ids);
});
test('undo preserves concurrent opens, reorder, closures and the live capacity', () => {
 const old=['pin','a','b','c','d','gone'];
 const now=['d','new','pin'];
 const r=restoreBatchOrder(old,now,['b','c'],40);
 assert.deepEqual(r.next,['d','new','pin','b','c']);
 assert.deepEqual(r.next.filter(id=>now.includes(id)),now);
 assert.equal(r.next.includes('a')||r.next.includes('gone'),false);
 assert.deepEqual(restoreBatchOrder(old,now,['a','b','d'],4), {next:['d','new','pin','a'],restored:['a']});
 assert.deepEqual(restoreBatchOrder(old,now,['a','b','d'],3), {next:now,restored:[]});
});
test('same-project switching uses exact live project keys; a disappeared or ungrouped opener yields none', () => {
 const ids=['a','b','c','d','e'],keys={a:'computer-A:/x/api',b:'computer-A:/x/api',c:'computer-B:/x/api',d:'computer-A:/y/api'};
 const get=id=>keys[id]?{key:keys[id]}:null;
 assert.deepEqual(siblingTabs('a',ids,get),['b']);
 assert.deepEqual(siblingTabs('e',ids,get),[]);
 assert.deepEqual(siblingTabs('a',ids.slice(1),get),[]);
});

test('an SSE handshake clearing stale does not confirm access; only a real current directory response does', () => {
 for(const record of [null,{}, {stale:false}, {seq:0}, {seq:4,stale:true}, {seq:8,error:{status:403}}]) assert.equal(confirmedTabCatalog(record),false);
 assert.equal(confirmedTabCatalog({seq:1,items:[]}),true);
});

test('a transport timeout cannot consume a receipt as if the session were forbidden', () => {
 const row={id:'a'},scope=Symbol();
 const r={seq:2,sourceScope:scope,focusRows:new Set([row])};
 for(const status of [0,408,429,500,503]) assert.equal(tabCatalogState(true,true,r,{status}),'check');
 for(const status of [401,403,404]) assert.equal(tabCatalogState(true,true,r,{status}),'exclude');
 assert.equal(tabCatalogState(false,true,r,null),'exclude');
 assert.equal(tabCatalogState(true,false,r,null),'offline');
 assert.equal(tabCatalogState(true,true,{stale:false},null),'check');
 assert.equal(tabCatalogState(true,true,r,null,scope,row),'ready');
 assert.equal(tabCatalogState(true,true,r,null,Symbol(),row),'check');
 assert.equal(tabCatalogState(true,true,r,null,scope,{id:'a'}),'exclude');
 assert.equal(tabCatalogState(true,true,r,null,scope,undefined),'exclude');
 assert.equal(tabCatalogState(true,false,null,null,scope,undefined),'offline');
});
