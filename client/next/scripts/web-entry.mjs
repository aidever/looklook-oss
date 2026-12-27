import {readFile, readdir, rename} from 'node:fs/promises';
import {join} from 'node:path';

// Both the existing Rust gateway and the standalone host use a restricted
// asset alphabet. NSH lists shared WASM parts only in the page manifest.
// Keep those content hashes and compressed siblings intact.
async function portableParts(dir, files, html) {
  for (const name of files) {
    if (!name.includes('~')) continue;
    if (!/^nsh-[a-z0-9~-]+\.[a-f0-9]{10}\.wasm(?:\.(br|gz))?$/.test(name))
      throw Error('Unexpected shared NSH file '+name);
    const replacement=name.replaceAll('~','_');
    if (files.includes(replacement)) throw Error('Duplicate shared NSH file '+replacement);
    if (name.endsWith('.wasm')) {
      const path='/static/next/'+name;
      if (!html.includes(path)) throw Error('Unreferenced shared NSH file '+name);
      html=html.replaceAll(path,'/static/next/'+replacement);
    }
    await rename(join(dir,name),join(dir,replacement));
  }
  return html;
}

export async function webEntry(dir, rescueCss) {
  const files=await readdir(dir);
  const original=await readFile(join(dir,'index.html'),'utf8');
  const html=await portableParts(dir,files,original);
  const style=html.match(/<link rel="stylesheet" href="\/static\/next\/(nsh-page\.[a-f0-9]{10}\.css)">/);
  const script=html.match(/<script src="\/static\/next\/nsh-prefetch\.[a-f0-9]{10}\.js"><\/script>/);
  const runtime=files.find(name=>/^browser\.[a-f0-9]{10}$/.test(name));
  const host=files.find(name=>/^host\.[a-f0-9]{10}\.js$/.test(name));
  if (!style || !script || !runtime || !host || !html.includes('</head>') || !html.includes('<body>'))
    throw Error('Unsupported NSH HTML template');

  // Let the emergency link paint even with a stalled first script or
  // stylesheet. Keep the prefetch ordered before nsh-start, never async.
  const css=(await readFile(join(dir,style[1]),'utf8'))+'\n'+rescueCss;
  if (/<\/style|@import|url\s*\(/i.test(css)) throw Error('Expected standalone startup CSS');
  const parts=await readdir(join(dir,runtime));
  const links=['runtime.js','page.js','rewrite.js'].map(name=>{
    if (!parts.includes(name)) throw Error('Missing NSH browser module '+name);
    return runtime+'/'+name;
  });
  links.push(host);
  const preload=links.map(name=>'<link rel="modulepreload" href="/static/next/'+name+'">').join('\n');
  return html.replace(script[0],script[0].replace('<script ','<script defer '))
    .replace(style[0],()=>'<style>'+css+'</style>\n'+preload);
}
