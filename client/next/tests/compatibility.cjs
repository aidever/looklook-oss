// The workspace can be newer than the selected computer. Verify capability
// mismatches on real controls, including the path back after an upgrade.
const assert = require('node:assert/strict');

module.exports = async function compatibility(browser, root, helpers) {
  const {fixture, button, shot, home, id, instance, instances, workdir, input} = helpers;
  const at = path => home + '?at=' + encodeURIComponent(path);
  const missing = r => r.fulfill({status:404,json:{error:{code:'NOT_FOUND'}}});
  const down = r => r.fulfill({status:503,json:{error:{code:'INTERNAL'}}});

  for (const width of [1360,390]) {
    let releaseLaunch;
    const launch=new Promise(resolve=>{releaseLaunch=resolve});
    const {page,ready,check,requests} = await fixture(browser,root,{width,response:(p,r)=>{
      if(width===1360){
        if(p==='/api/tools')return r.fulfill({json:{tools:{claude:true,codex:true}}});
        if(p==='/api/draft/launch')return launch.then(()=>r.fulfill({json:{last:{launch:'codex',term:false}}}));
      }
      if (p==='/api/status') return r.fulfill({json:{
        version:'1.113.0',access:'local',hostname:'试用电脑',
        account:{allowed:true,logged_in:false},capabilities:{os:'linux',persistent:true},settings:{},plugins:[],instances,
      }});
      if (p==='/api/instances' && r.request().method()==='POST') return r.fulfill({json:instance});
    }});
    await check(async()=>{
      const f = await ready();
      await f.locator(input).waitFor();
      await button(page,'新会话').click();
      const picker=f.locator('.draft-ppick');
      await picker.waitFor();
      assert.equal(await picker.getByText('随手聊',{exact:true}).count(),0);
      assert.equal(await f.locator('.draft-proj').innerText(),'选择项目');
      assert.doesNotMatch(await f.locator('.draft-mode-hint').innerText(),/随手聊/);
      if(width===1360){
        // Let the last-used tool arrive after the picker opened. Even one
        // render advertising an unavailable Quick Chat destination is wrong.
        await f.locator('.draft-seg-tools .active').filter({hasText:'Claude'}).waitFor();
        const changes=await f.locator('.draft-proj').evaluateHandle(el=>{
          const labels=[];
          const observer=new MutationObserver(()=>labels.push(el.innerText));
          observer.observe(el,{subtree:true,childList:true,characterData:true});
          return {labels,observer};
        });
        releaseLaunch();
        await f.locator('.draft-seg-tools .active').filter({hasText:'Codex'}).waitFor();
        await f.locator('.draft-attach:enabled').first().waitFor();
        const labels=await changes.evaluate(({labels,observer})=>{observer.disconnect();return labels});
        await changes.dispose();
        assert.ok(labels.every(label=>label==='选择项目'),JSON.stringify(labels));
        assert.equal(await f.locator('.draft-proj').innerText(),'选择项目');
        assert.ok(await picker.isVisible());
      }
      assert.equal(requests.filter(r=>r.path==='/api/instances').length,0);
      const project=picker.locator('[role=option][title="'+workdir+'"]');
      await project.waitFor();
      await shot(page,'compat-picker-'+width);
      await project.click();
      await f.locator('.draft-proj[title="'+workdir+'"]').waitFor();
      await f.getByText('Codex',{exact:true}).first().click();
      await f.locator('.draft-input').fill('确认工作目录后开始 '+width);
      await f.locator('.draft-go:enabled').click();
      await page.waitForURL(new RegExp(id));
      const posts=requests.filter(r=>r.path==='/api/instances');
      assert.equal(posts.length,1);
      const body=JSON.parse(posts[0].body);
      assert.equal(body.workdir,workdir);
      assert.ok(!body.quick_chat);
      console.log('✓ '+width+' global new session with no Quick Chat folder, explicit destination, one creation');
    });
  }

  {
    let available=true;
    const {page,ready,check,requests}=await fixture(browser,root,{start:at('/new'),persistent:true,response:(p,r)=>{
      if(!available && p==='/api/status')return r.fulfill({json:{
        access:'local',hostname:'试用电脑',account:{allowed:true,logged_in:false},
        capabilities:{os:'linux',persistent:true},settings:{},plugins:[],instances,
      }});
    }});
    await check(async()=>{
      let f=await ready();
      await f.getByText('Codex',{exact:true}).first().click();
      const text='保持在原来的随手聊';
      await f.locator('.draft-input').fill(text);
      await f.locator('.draft-box input[type=file]').first().setInputFiles({
        name:'draft.txt',mimeType:'text/plain',buffer:Buffer.from('original'),
      });
      // The card appears before the transaction commits. A separate
      // interruption test reloads with the byte conversion still pending.
      await f.locator('.draft-box[data-backup=ready] .attachment-card').first().waitFor();
      available=false;
      await page.reload();
      f=await ready();
      await f.getByText(/这里的草稿仍在随手聊里/).first().waitFor();
      await f.locator('.attachment-card').filter({hasText:'draft.txt'}).first().waitFor();
      assert.equal(await f.locator('.draft-input').inputValue(),text);
      assert.equal(await f.locator('.draft-ppick').count(),0);
      assert.ok(await f.locator('.draft-go').isDisabled());
      await f.locator('.draft-proj').click();
      await f.locator('.draft-ppick [role=option][title="'+workdir+'"]').click();
      await f.locator('.draft-proj[title="'+workdir+'"]').waitFor();
      assert.equal(await f.locator('.draft-input').inputValue(),'');
      assert.equal(await f.locator('.attachment-card').count(),0);
      await page.reload();
      f=await ready();
      await f.locator('.attachment-card').filter({hasText:'draft.txt'}).first().waitFor();
      assert.equal(await f.locator('.draft-input').inputValue(),text);
      assert.equal(requests.filter(r=>r.path==='/api/instances').length,0);
      console.log('✓ old Quick Chat draft and attachment survive a capability change and stay out of the chosen project');
    });
  }

  {
    let state='old';
    const {page,ready,check,requests}=await fixture(browser,root,{start:at('/settings#translator'),response:(p,r)=>{
      if(p.endsWith('-profiles'))return r.fulfill({json:state==='old'?{}:{profiles:[]}});
      if(p!=='/api/translator/config')return;
      if(state==='old')return missing(r);
      if(state==='offline')return down(r);
      const config={enabled:false,user_lang:'zh',provider_preset:'custom',model:'local-817',blocks:{}};
      return r.fulfill({json:state==='broken'?{}:{config,presets:[],languages:[]}});
    }});
    await check(async()=>{
      const f=await ready();
      const card=f.locator('#translator');
      await card.getByText(/暂不支持翻译官/).waitFor();
      assert.equal(await card.getByText(/正在加载|内容不存在/).count(),0);
      const profiles=f.locator('#claude-accounts');
      await button(profiles,'重试').waitFor();
      state='reload';
      await button(profiles,'重试').click();
      await profiles.locator('.cprof-list').waitFor({state:'attached'});
      assert.equal(await profiles.getByRole('alert').count(),0);
      await button(profiles,'添加').waitFor();
      const retry=button(card,'重试');
      for (const mode of ['offline','broken','ok']) {
        state=mode;
        const returned=page.waitForResponse(r=>r.url().endsWith('/api/translator/config'));
        await retry.click();
        await returned;
        if(mode!=='ok')await card.getByRole('alert').waitFor();
      }
      await card.locator('.tr-current').filter({hasText:'local-817'}).waitFor();
      assert.equal(await retry.count(),0);
      assert.equal(requests.filter(r=>r.path.includes('/translator/')).length,0);
      console.log('✓ Translator unavailable, disconnected and malformed replies have distinct recovery from loading, no writes');
    });
  }

  {
    let state='old';
    const {page,ready,check,requests}=await fixture(browser,root,{start:at('/workbenches'),response:(p,r)=>{
      if(!['/api/workbenches','/api/workflows/runs'].includes(p))return;
      if(state==='old')return missing(r);
      if(state==='offline')return down(r);
      const workbenches=[{id:'local',manifest:{name:'目录核对'}}];
      return r.fulfill({json:p.endsWith('/runs')?{runs:[]}:{workbenches}});
    }});
    await check(async()=>{
      const f=await ready(), wb=f.locator('.wb-page');
      await wb.getByText(/暂不支持工作台/).waitFor();
      assert.doesNotMatch(await wb.innerText(),/HTTP 404|暂无运行记录|立即发起/);
      state='offline';
      await button(wb,'刷新工作台').click();
      await wb.getByRole('alert').filter({hasText:'检查连接'}).waitFor();
      assert.equal(await wb.locator('form').count(),0);
      state='ok';
      await button(wb,'刷新工作台').click();
      await wb.getByText('暂无运行记录。').waitFor();
      await button(wb,'启动 目录核对').waitFor();
      assert.equal(requests.filter(r=>r.path.includes('/workflows/')).length,0);
      console.log('✓ Workbenches distinguish missing API, failed read and confirmed empty list');
    });
  }

  {
    let state='old';
    const path='/api/instances/'+id+'/chat/branch';
    const {page,ready,check,requests}=await fixture(browser,root,{response:(p,r)=>{
      if(p!==path)return;
      if(r.request().method()==='POST')return r.fulfill({json:instances[1]});
      if(state==='old')return missing(r);
      if(state==='offline')return down(r);
      return r.fulfill({body:'null',contentType:'application/json'});
    }});
    await check(async()=>{
      const f=await ready();
      const label='从这里复制会话';
      await f.locator(input).fill('仍可继续当前对话');
      await f.getByText('整理一下本周的进展。',{exact:true}).first().hover();
      await button(f,label).click();
      const dialog=f.getByRole('dialog').filter({hasText:label});
      await dialog.getByText(/当前电脑或账号/).waitFor();
      assert.equal(await button(dialog,label).count(),0);
      await shot(page,'compat-branch');
      state='offline';
      await button(dialog,'重试').click();
      await dialog.getByRole('alert').waitFor();
      assert.equal(requests.filter(r=>r.path===path).length,0);
      state='ok';
      await button(dialog,'重试').click();
      await button(dialog,label).click();
      await page.waitForURL(new RegExp(instances[1].id));
      const posts=requests.filter(r=>r.path===path);
      assert.equal(posts.length,1);
      assert.equal(JSON.parse(posts[0].body).session,'test-1');
      console.log('✓ Branch dialog reads before creating, handles 404 and 503 without writes and accepts a null history');
    });
  }
};
