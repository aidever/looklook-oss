import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Modal, useToast } from '../../src-ui/shared/ui.jsx';
import { consoleHost } from '../../src-ui/shared/consoleHost.js';
import { channel } from './channel.js';
import { panelPath, externalLink } from '../shell/model.ts';

// A srcdoc fallback has no response headers. Apply the restrictions before
// any supplied markup and never create a same-origin HTML tab for it.
export function isolatedHTML(text) {
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src blob: data:; media-src data: blob:; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'">`+text;
}

// Native WebViews may ignore target=_blank or replace their current document.
// Do not inject handlers into terminal, plugin or file preview frames. Existing
// link guards, fingerprint-browser routing and managed downloads run first.
export function NativeLinks(){
  const [html,setHtml]=useState('');
  const [source,setSource]=useState('');
  const toast=useToast();
  const en=useTranslation().i18n.language.startsWith('en');
  useEffect(()=>{
    const close=()=>setSource('');
    consoleHost.previewHtml=({url,text})=>{
      if(url && /^\/api\/fs\/site\/[a-f0-9]{32}\/[^/]+$/.test(url)){
        setSource('');
        setHtml(url);
      }else if(!url && typeof text==='string'){
        setHtml('');
        setSource(isolatedHTML(text));
      }
    };
    window.addEventListener('ll-next-viewer',close);
    return ()=>{delete consoleHost.previewHtml;window.removeEventListener('ll-next-viewer',close)};
  },[]);
  useEffect(()=>{
    if (consoleHost.os==='web')return;
    const open=window.open;
    const blocked=()=>toast(en?'This link cannot be opened here.':'无法在这里打开此链接。','error');
    const route=value=>{
      if(document.documentElement.hasAttribute('data-next-covered'))return;
      let url;
      try{url=new URL(value,location.href)}catch{return blocked()}
      if (url.origin===location.origin){
        if(url.protocol==='blob:' || /^\/api\/fs\/site\/[a-f0-9]{32}\//.test(url.pathname)){
          setHtml(url.href);
          return;
        }
        const path=panelPath(url.pathname+url.search);
        if(path){channel.send('panel',path);return}
        // The USB cookie is bound to this WebView. Sending a loopback URL to
        // the phone's browser cannot transfer the pairing session.
        if(location.origin==='http://127.0.0.1:17322')return blocked();
      }
      const link=externalLink(url.href);
      if(!link)return blocked();
      channel.send('link',link.url);
    };
    const click=e=>{
      if (e.defaultPrevented || e.button!==0)return;
      const link=e.target.closest?.('a[href]');
      if(!link || link.hasAttribute('download') || link.target!=='_blank')return;
      e.preventDefault();
      route(link.href);
    };
    const close=()=>setHtml('');
    window.open=(value,target,...args)=>{
      if(target && target!=='_blank')return open.call(window,value,target,...args);
      route(value);
      return null;
    };
    consoleHost.openWindow=route;
    window.addEventListener('click',click);
    window.addEventListener('ll-next-viewer',close);
    return ()=>{
      window.open=open;
      delete consoleHost.openWindow;
      window.removeEventListener('click',click);
      window.removeEventListener('ll-next-viewer',close);
    };
  },[toast,en]);
  const title=en?'HTML preview':'HTML 预览';
  return <Modal title={title} open={!!html||!!source} onClose={()=>{setHtml('');setSource('')}} showClose wide className="next-window">
    {source && <iframe title={title} srcDoc={source} sandbox="allow-scripts allow-modals" referrerPolicy="no-referrer"/>}
    {html && <iframe title={title} src={html} sandbox="allow-scripts allow-popups allow-modals allow-forms" referrerPolicy="no-referrer"/>}
  </Modal>;
}
