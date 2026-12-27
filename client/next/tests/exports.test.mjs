import {test} from 'node:test';
import assert from 'node:assert/strict';
import { desktopDownloads, exportName, mobileExporter } from '../studio/exports.js';
import {createChannel} from '../studio/channel.js';

test('only an actual desktop WebView on a compatible loopback service uses the local queue',async()=>{
  const window={location:{hostname:'127.0.0.1'}};
  window.top=window;
  let requests=0;
  window.fetch=async (url,init)=>{
    assert.equal(url,'/api/desktop/downloads');
    assert.equal(init.redirect,'error');
    requests++;
    return Response.json({items:[]});
  };
  assert.equal(await desktopDownloads({},window),false);
  const native={desktop:true};
  window.location.hostname='example.com';
  assert.equal(await desktopDownloads(native,window),false);
  window.location.hostname='127.0.0.1';
  window.__llrtc=true;
  assert.equal(await desktopDownloads(native,window),false);
  window.__llrtc=false;
  assert.equal(requests,0);
  assert.equal(await desktopDownloads(native, window),true);
  assert.equal(requests,1);
  for(const pinned of [false,true]){
    let supports;
    window.fetch=async()=>Response.json({items:[],...(pinned?{pinned_device_downloads:true}:{})});
    assert.equal(await desktopDownloads(native,window,v=>{supports=v}),true);
    assert.equal(supports,pinned);
  }
  for(const value of [Response.json({}),new Response('<html>'),new Response('missing',{status:404})]){
    window.fetch=async()=>value;
    assert.equal(await desktopDownloads(native,window),false);
  }
  window.fetch=async()=>{throw Error('offline')};
  assert.equal(await desktopDownloads(native,window),false);
});

test('exports retain their safe extension even with long UTF-8 names',()=>{
  const long=exportName('../.🏞️'+'例'.repeat(300)+'.xlsx');
  assert.ok(Buffer.byteLength(long)<=240);
  assert.ok(long.startsWith('🏞️') && long.endsWith('.xlsx'));
  assert.equal(exportName('../../foo\\a:b?.txt'),'a_b_.txt');
});

test('native channel requires a current challenge and never replays actions',async()=>{
  const sent=[],events={};
  const win={crypto,location:{origin:'https://connect.test'},setTimeout,clearTimeout,
    document:{documentElement:{classList:{add(){}}}},addEventListener:(k,fn)=>events[k]=fn,
    nsh:{postMessage:data=>sent.push(JSON.parse(data))},setInterval(){}};
  win.top=win;
  const channel=createChannel(win);
  const send=(kind,payload,challenge)=>events.message({source:null,origin:'',data:JSON.stringify({...sent[0],kind,payload,challenge})});
  assert.throws(()=>channel.send('export',{}));
  send('connect','a');
  send('features',{os:'windows',desktop:true},'stale');
  send('features',{os:'android',exportFile:true},'a');
  assert.deepEqual(await channel.environment,{os:'android',exportFile:true,desktop:false});
  channel.send('export',{id:'x'});
  channel.publish('pending','waiting');
  send('connect','b');
  assert.equal(sent.filter(x=>x.kind==='export').length,1);
  assert.equal(sent.filter(x=>x.kind==='pending').length,2);
});

function exchange(impl) {
  let listener;
  const events=[];
  const channel={
    listen(kind,fn){
      assert.equal(kind,'exportReply');
      assert.equal(listener,undefined);
      listener=fn;
      return ()=>{listener=undefined};
    },
    send(kind,v){
      assert.equal(kind,'export');
      events.push(v.op);
      if(v.op==='cancel')return;
      queueMicrotask(()=>impl(v,partial=>listener?.({id:v.id,op:v.op,offset:v.offset,...partial})));
    },
  };
  return {save:mobileExporter(channel,100),events};
}

test('download queue exports one acknowledged chunk at a time, without sending a path',async()=>{
  const bytes=new Uint8Array(102401);
  for(let i=0;i<bytes.length;i++)bytes[i]=i%251;
  const file=new File([bytes],'../gift.zip');
  let received=0;
  const {save,events}=exchange((v,reply)=>{
    assert.match(v.id,/^[0-9a-f]{32}$/);
    assert.equal(v.offset,received);
    if(v.op==='begin'){
      assert.equal(v.name,'gift.zip');
      assert.equal(v.size,bytes.length);
    }
    if(v.op==='chunk'){
      const data=new Uint8Array(Buffer.from(v.bytes,'base64'));
      assert.ok(data.length<=49152);
      assert.deepEqual(data,bytes.slice(received,received+data.length));
      received+=data.length;
    }
    reply({id:'unrelated',status:'error'});
    reply({offset:-1,status:'error'});
    reply({status:v.op==='finish'?'shared':'ok'});
  });
  const writing=save(file);
  await assert.rejects(save(file),/busy/);
  assert.equal(await writing,'shared');
  assert.equal(received,file.size);
  assert.deepEqual(events,['begin','chunk','chunk','chunk','finish']);
});

test('dismissal keeps the file ready, partial writes and timeouts are never reported as saved',async()=>{
  const file=new File([],'empty.txt');
  const first=exchange((v,reply)=>reply({status:v.op==='finish'?'dismissed':'ok'}));
  assert.equal(await first.save(file),undefined);
  const again=exchange((v,reply)=>{if(v.op==='begin')reply({status:'ok'});else reply({status:'error'})});
  await assert.rejects(again.save(new File(['x'],'t.md')),/save/);
  assert.deepEqual(again.events,['begin','chunk','cancel']);
  const user=exchange((v,reply)=>reply({status:'cancelled',op:null}));
  await assert.rejects(user.save(file),e=>e.name==='AbortError');
  const timedOut=exchange(()=>{});
  await assert.rejects(timedOut.save(file),/timeout/);
  assert.deepEqual(timedOut.events,['begin','cancel']);
});
