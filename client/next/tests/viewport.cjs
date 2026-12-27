// Only the outer page sees a visual viewport smaller than the layout.
// Keep the real iframe and its controls in place, including during IME input.
const assert = require('node:assert/strict');

module.exports = async function viewport(browser,root,{fixture,button,shot,input},width) {
  const {page,ready,requests,check}=await fixture(browser,root,{width});
  await check(async()=>{
    const f=await ready();
    const area=f.locator(input).first();
    const send=f.locator('.chat-send:not(.chat-stop):visible').first();
    const original=await area.elementHandle();
    const draft='请先核对这条草稿。';
    const writes=()=>requests.filter(r=>/\/(input|plan|permission|dialog|write)$/.test(r.path));
    const mock=async(height,offsetTop=0,event='resize',scale=1)=>{
      await page.evaluate(({height,offsetTop,event,scale})=>{
        for (const [key,value] of Object.entries({height,offsetTop,scale})) {
          if(height==null)delete visualViewport[key];
          else Object.defineProperty(visualViewport,key,{value,configurable:true});
        }
        const target=event==='visibilitychange'?document:event==='pageshow'?window:visualViewport;
        target.dispatchEvent(new Event(event));
      },{height,offsetTop,event,scale});
    };
    const fitted=async(height,top=0)=>{
      await page.waitForFunction(({height,top})=>{
        const app=document.getElementById('app').getBoundingClientRect();
        const frame=document.querySelector('iframe[title*="工作区"]').getBoundingClientRect();
        return Math.abs(app.top-top)<1 && Math.abs(app.height-height)<1 && Math.abs(frame.bottom-top-height)<2;
      },{height,top});
    };
    const checkInput=async(height,top=0)=>{
      await fitted(height,top);
      await f.waitForFunction(()=>{
        const el=document.querySelector('.chat-input-box > textarea');
        const rect=el?.getBoundingClientRect();
        return rect && rect.bottom<=innerHeight+1 && rect.top>=0;
      });
      for(const el of [area,send]){
        const r=await el.boundingBox();
        assert.ok(r && r.y>=top-1 && r.y+r.height<=top+height+1,JSON.stringify(r));
        assert.ok(r.x>=-1 && r.x+r.width<=width+1);
        assert.ok(await page.evaluate(r=>document.elementFromPoint(
          r.x+r.width/2,r.y+r.height/2)?.tagName==='IFRAME',r));
        assert.ok(await el.evaluate(node=>{
          const box=node.getBoundingClientRect();
          return node.contains(document.elementFromPoint(box.x+box.width/2,box.y+box.height/2));
        }));
      }
      assert.ok(await original.evaluate(el=>el.isConnected && el===document.activeElement));
    };
    await button(page,'专注阅读').waitFor();
    await area.tap();
    await area.fill(draft);
    await send.waitFor();
    await mock(335);
    await checkInput(335);
    await shot(page,'viewport-keyboard-'+width);
    await mock(335,190,'scroll');
    await checkInput(335,190);
    await mock(335,190,'resize',1.5);
    await fitted(860);
    await mock(420);
    await checkInput(420);
    await mock(null,0,'visibilitychange');
    await fitted(860);
    // Browsers that resize the layout already supply the shorter height.
    await page.setViewportSize({width,height:335});
    await checkInput(335);
    await page.setViewportSize({width,height:860});
    await fitted(860);
    await button(page,'专注阅读').tap();
    await button(page,'完整对话').waitFor();
    await area.tap();
    await mock(420);
    await checkInput(420);
    await area.evaluate(el=>el.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true})));
    await f.evaluate(()=>refreshChat({phase:'approval',pending:{
      id:41,kind:'plan',input:{plan:'等待本人核对'},
    }}));
    await f.getByText('等待本人核对',{exact:true}).first().waitFor();
    await button(page,'完整对话').waitFor({state:'hidden'});
    await area.evaluate(el=>{
      el.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,key:'Enter',isComposing:true,keyCode:229}));
      el.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:'核对'}));
    });
    assert.ok(await original.evaluate(el=>el===document.activeElement));
    assert.equal(await area.inputValue(),draft);
    assert.equal(await send.isDisabled(),true);
    assert.equal(await f.locator('.chat-ask kbd.chat-kbd').count(),0);
    // Wait beyond the 50 ms IME guard. This Enter belongs to the draft.
    await page.waitForTimeout(150);
    await area.evaluate(el=>el.setSelectionRange(el.value.length,el.value.length));
    await page.keyboard.press('Enter');
    assert.equal(await area.inputValue(),draft+'\n');
    await area.blur();
    assert.ok(await f.evaluate(()=>document.activeElement===document.body));
    await page.keyboard.press('Enter');
    await page.waitForTimeout(150);
    assert.equal(writes().length,0);
    // The notification opt-in must not push the two plan decisions out
    // of the scrollable area while the keyboard is still present.
    const tip=f.locator('.chat-dock > .chat-notify-tip');
    const offered=await tip.count();
    assert.equal(await tip.isVisible(),false);
    await f.waitForFunction(()=>{
      const controls=document.querySelectorAll('.chat-ask .chat-plan p,.chat-ask .chat-plan + .chat-acts button');
      return controls.length===3 && [...controls].every(el=>{
        const b=el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(b.x+b.width/2,b.y+b.height/2));
      });
    });
    await shot(page,'viewport-approval-'+width);
    await area.fill(draft);
    await f.evaluate(()=>refreshChat({phase:'idle',pending:null}));
    await button(page,'专注阅读').waitFor();
    await page.evaluate(()=>{window.open=()=>null});
    await button(page,'经典版').tap();
    const link=page.locator('#classic-link.prompt');
    await link.waitFor();
    const rect=await link.boundingBox();
    assert.ok(rect && rect.y>=0 && rect.y+rect.height<=(await area.boundingBox()).y);
    await page.locator('#classic-close').tap();
    await mock(null,0,'pageshow');
    await fitted(860);
    if(offered) await tip.waitFor();
    assert.equal(await area.inputValue(),draft);
    const long=draft+'\n最后一行需要可见。'.repeat(12);
    await area.tap();
    await area.fill(long);
    await area.evaluate(el=>el.setSelectionRange(el.value.length,el.value.length));
    await mock(250);
    await checkInput(250);
    await f.waitForFunction(()=>{
      const el=document.activeElement;
      return el.tagName==='TEXTAREA' && Math.abs(el.scrollHeight-el.clientHeight-el.scrollTop)<2;
    });
    await shot(page,'viewport-short-'+width);
    assert.equal(await area.inputValue(),long);
    assert.equal(writes().length,0);
    await send.tap();
    await f.waitForFunction(()=>document.querySelector('.chat-input-box > textarea')?.value==='');
    await mock(null);
    await fitted(860);
    assert.equal(writes().length,1);
    assert.ok(writes()[0].path.endsWith('/input'));
    assert.equal(JSON.parse(writes()[0].body).text,long);
    console.log('✓ '+width+' soft keyboard, pan, zoom, fallback, IME during approval and one intentional tap');
  });
};
