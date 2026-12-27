import { cleanup, effect, signal, type JSX } from 'nsh';
import { AlertDialog } from 'nsh/base';
import { Application, currentWindow, Window } from 'nsh/desktop';

export function DesktopWindow(p:{render:()=>JSX.Element}) {
  const open=signal(true);
  // The system can activate a running app again. Never replace a live
  // workspace, or accept new ports, based on another launch's arguments.
  cleanup(Application.on('reopen',()=>{
    const win=Window.get('main');
    if (win) win.focus();
    else open.set(true); // e.g. a development app still in the Mac Dock
  }));
  return <Window id="main" title="Looklook Next" open={open()} onOpenChange={e=>open.set(e.open)}
    defaultSize={{width:1280,height:850}} minSize={{width:370,height:500}} restoreBounds>
    {p.render()}
  </Window>;
}

// The editor's unapplied text lives in this window. Request confirmation
// here even while another view (including Classic) covers the editor.
export function protectEditor(dirty:()=>boolean, en:()=>boolean, origin:()=>string) {
  const win=currentWindow();
  effect(()=>{
    const port=origin().match(/^http:\/\/127\.0\.0\.1:(\d+)$/)?.[1];
    win.set({title:port?'Looklook Next · 127.0.0.1:'+port:'Looklook Next'});
  });
  effect(()=>{
    if (!dirty()) return;
    let asking=false, active=true;
    const ask=async()=>{
      if (!active || asking || !dirty()) return;
      asking=true;
      try {
        const answer=await AlertDialog.show({
          title:en()?'Close Looklook Next?':'关闭看看 Next？',
          description:en()?'Unapplied code edits will be lost. Apply them to the draft and save the file first to keep them.':
            '代码编辑器里还有未应用的修改。要保留修改，请先应用到草稿，再保存文件。',
          closeOnEscape:true,
          actions:[
            {id:'keep',label:en()?'Keep editing':'继续编辑',role:'cancel'},
            {id:'discard',label:en()?'Discard and close':'放弃修改并关闭',role:'destructive'},
          ],
        });
        if (active && dirty() && answer.action==='discard') win.close();
      } catch { /* A failed prompt cannot authorize discarding an edit. */ }
      finally { asking=false }
    };
    win.set({closeOnPress:false});
    const offClose=win.on('closePress',ask);
    const offQuit=Application.on('quitRequest',ask);
    cleanup(()=>{
      active=false;
      offClose();
      offQuit();
      win.set({closeOnPress:true});
    });
  });
}
