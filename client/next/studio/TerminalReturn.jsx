import { useLayoutEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Keyboard } from 'lucide-react';
import { can, isSpectating, useMeState } from '../../src-ui/shared/me.jsx';
import { termFit, termFocus } from '../../src-ui/shared/termFrame.js';
import { consoleHost } from '../../src-ui/shared/consoleHost.js';

// WebKitGTK sometimes leaves focus on the outer GTK application after the
// second WebView closes. A click inside the WebView gives it real OS focus.
// Offer a safe target, including when the terminal runs a mouse-aware TUI.
export function TerminalReturn({frame,inst}) {
  const {me,verified}=useMeState();
  const {i18n}=useTranslation();
  const [resume,setResume]=useState(null);
  const allowed=verified && !me.login_required && can(me,'terminal') &&
    can(me,'write_session',inst) && !isSpectating(me,inst);
  useLayoutEffect(()=>{
    if(!allowed)return;
    const node=frame.current;
    if(!node)return;
    let cancel;
    const reset=()=>{
      cancel?.();
      cancel=null;
      setResume(null);
    };
    const onCover=event=>{
      reset();
      if(!event.detail || node!==frame.current || node.hidden || consoleHost.access.shellFocused())return;
      const last=event.detail.restore;
      if(last && last!==node && last!==document.body)return;
      const current=consoleHost.access.lease();
      const valid=()=>current() && node===frame.current && node.isConnected && !node.hidden;
      if(last===node){
        termFit(frame);
        termFocus(frame);
      }
      if(consoleHost.os!=='linux')return;
      const child=node.contentDocument;
      if(!child)return;
      let raf;
      const check=()=>{
        cancelAnimationFrame(raf);
        raf=requestAnimationFrame(()=>{
          if(!valid() || child!==node.contentDocument)return reset();
          if(child.hasFocus() && child.activeElement===node.contentWindow.term?.textarea)return reset();
          setResume(()=>activate);
        });
      };
      const activate=()=>{
        if(!valid() || child!==node.contentDocument || consoleHost.access.shellFocused())return reset();
        termFocus(frame);
        check();
      };
      // GTK can focus the inner textarea *before* dispatching pointerdown
      // to our button. A focus listener would remove the button mid-press,
      // send pointerup to the TUI underneath, then leave focus on the body.
      // Once visible, keep it mounted through click. A real interaction in
      // the terminal also dismisses it without handling the input itself.
      child.addEventListener('click',check,true);
      child.addEventListener('keydown',check,true);
      node.addEventListener('load',reset);
      cancel=()=>{
        cancelAnimationFrame(raf);
        child.removeEventListener('click',check,true);
        child.removeEventListener('keydown',check,true);
        node.removeEventListener('load',reset);
      };
      check();
    };
    document.addEventListener('ll-cover',onCover);
    document.addEventListener('visibilitychange',reset);
    return ()=>{
      document.removeEventListener('ll-cover',onCover);
      document.removeEventListener('visibilitychange',reset);
      reset();
    };
  },[frame,allowed,inst.id,inst.created_at]);
  if(!allowed || !resume)return null;
  return <button type="button" className="btn btn-primary next-terminal-return"
    onMouseDown={e=>{if(e.button===0)e.preventDefault()}} onClick={resume}>
    <Keyboard aria-hidden="true" size={16}/>
    {i18n.language.startsWith('en')?'Click to resume typing':'点击继续输入'}
  </button>;
}
