// Simulate only model output. The installed Codex CLI, app-server, gateway,
// both UIs and their persistent history are real. Require a loopback-only
// network namespace and a new HOME so this can never contact a real provider.
const { networkInterfaces } = require('node:os');
const { createServer } = require('node:http');
const { randomUUID } = require('node:crypto');
const { once } = require('node:events');
const { setTimeout: delay } = require('node:timers/promises');
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');

async function localProvider(home, env) {
  const addresses=Object.values(networkInterfaces()).flat();
  assert.ok(addresses.length && addresses.every(a=>a.internal),
    'Run this chat test in a private network namespace with only loopback active.');
  const dir=path.join(home,'.codex');
  fs.mkdirSync(dir,{mode:0o700});
  const prefix='/'+randomUUID()+'/v1';
  const turns=[];
  const prompts=['请核对第一份记录。','再核对第二份记录。'];
  const answers=['第一份记录已核对。','第二份记录已核对。'];
  const server=createServer(async(req,res)=>{
    if(req.method!=='POST'||req.url!==prefix+'/responses')return res.writeHead(404).end();
    try {
      const chunks=[];
      for await(const c of req)chunks.push(c);
      const data=JSON.parse(Buffer.concat(chunks));
      const last=data.input.findLast(i=>i.role==='user');
      const text=last.content.map(i=>i.text).join('');
      const n=prompts.findIndex(q=>text.includes(q));
      turns.push(n);
      if(n<0)return res.writeHead(400).end();
      const answer=answers[n];
      const id='resp_'+randomUUID();
      const msg={id:'msg_'+randomUUID(),type:'message',role:'assistant',status:'in_progress',content:[]};
      const response={id,object:'response',status:'in_progress',model:data.model,output:[]};
      res.writeHead(200,{'Content-Type':'text/event-stream','Cache-Control':'no-store'});
      let sequence=0;
      const event=(type,body)=>res.write('event: '+type+'\ndata: '+JSON.stringify({type,sequence_number:sequence++,...body})+'\n\n');
      event('response.created',{response});
      event('response.output_item.added',{output_index:0,item:msg});
      const part={type:'output_text',annotations:[],text:''};
      const point={output_index:0,item_id:msg.id,content_index:0};
      event('response.content_part.added',{...point,part});
      for(const delta of [answer.slice(0,5),answer.slice(5)]) {
        event('response.output_text.delta',{...point,delta});
        await delay(300);
      }
      part.text=answer;
      event('response.output_text.done',{...point,text:answer});
      event('response.content_part.done',{...point,part});
      msg.content.push(part);
      msg.status='completed';
      event('response.output_item.done',{output_index:0,item:msg});
      event('response.completed',{response:{...response,status:'completed',output:[msg]}});
      res.end();
    }catch{res.destroy()}
  });
  server.listen(0,'127.0.0.1');
  await once(server,'listening');
  const base='http://127.0.0.1:'+server.address().port+prefix;
  env.CODEX_HOME=dir;
  env.OPENAI_BASE_URL=base;
  fs.writeFileSync(path.join(dir,'config.toml'),[
    'model = "gpt-5.4"',
    'model_provider = "loopback"',
    '[model_providers.loopback]',
    'name = "Offline test"',
    'base_url = "'+base+'"',
    'wire_api = "responses"',
    'requires_openai_auth = false',
    '[analytics]',
    'enabled = false',
  ].join('\n'));
  return {turns,prompts,answers,close:()=>server.close()};
}
module.exports={localProvider};
