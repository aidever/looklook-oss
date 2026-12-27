import assert from 'node:assert/strict';
import test from 'node:test';
import { fullHtml, HTML_MAX, htmlSiteUrl } from '../../src-ui/files/html.js';
import { readText } from '../../src-ui/files/text.js';

const text = '<p>整页✓</p>';
const bytes = new TextEncoder().encode(text);
const doc = {size:bytes.length, offset:0, end:3, text:'<p>', encoding:'UTF-8'};

test('HTML site token and filename must match the selected file',()=>{
  const token='73'.repeat(16);
  const name='a b#.html';
  assert.equal(htmlSiteUrl({name,token},name),'/api/fs/site/'+token+'/a%20b%23.html');
  assert.throws(()=>htmlSiteUrl({name,token:'other/path'},name));
  assert.throws(()=>htmlSiteUrl({name:'another.html',token},name));
  assert.throws(()=>htmlSiteUrl({name:'../a.html',token},'../a.html'));
});

test('full document avoids a second download, segments require an intact stream',async()=>{
  assert.equal(await fullHtml({...doc,end:bytes.length,text},assert.fail),text);
  const parts = [bytes.slice(0,4),bytes.slice(4,5),bytes.slice(5)];
  const download = ()=>new Response(new ReadableStream({
    start(controller) { for(const p of parts)controller.enqueue(p);controller.close(); },
  }),{headers:{'Content-Encoding':'gzip','Content-Length':'16'}});
  assert.equal(await fullHtml(doc,download),text);
  assert.equal(await fullHtml({...doc,offset:3,end:bytes.length},download),text);
  for(const response of [
    new Response(bytes.slice(0,4)),
    new Response(text+'!'),
    new Response(bytes,{status:206}),
    new Response(bytes,{headers:{'Content-Length':'5'}}),
    new Response(bytes,{headers:{'Content-Range':'bytes 0-3/5'}}),
  ])await assert.rejects(fullHtml(doc,()=>response),/HTML/);
  await assert.rejects(fullHtml({...doc,size:HTML_MAX+1},assert.fail),RangeError);
});

test('old services with no reliable length cannot turn a text prefix into a page',async()=>{
  const legacy = {get:async()=>{throw {status:404}}};
  for(const size of [null,'NaN','1']){
    const preview=await readText(legacy,{preview:()=>'/preview'},'/a.html',{fetchRaw:async()=>
      new Response('<p>',{headers:size==null?{}:{'x-looklook-size':size}})});
    assert.ok(preview.legacy && preview.estimatedSize);
    assert.equal(await fullHtml(preview,()=>new Response(bytes)),text);
    await assert.rejects(fullHtml(preview,()=>new Response('!')),/Incomplete/);
    await assert.rejects(fullHtml(preview,()=>new Response(bytes,{headers:{'Content-Length':String(HTML_MAX+1)}})),/HTML/);
  }
});

test('late and oversized HTML streams are cancelled before any preview is returned',async()=>{
  const ac=new AbortController();
  let cancelled=0;
  const response=()=>new Response(new ReadableStream({
    start(c){c.enqueue(bytes)},
    cancel(){cancelled++},
  }));
  await assert.rejects(fullHtml({...doc,size:5},response),/size changed/);
  await assert.rejects(fullHtml(doc,()=>{ac.abort();return response()},ac.signal),{name:'AbortError'});
  assert.equal(cancelled,2);
  await assert.rejects(fullHtml(doc,assert.fail,ac.signal),{name:'AbortError'});
});
