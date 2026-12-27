import './icons.mjs';
import { installRtcRealm } from './rtc-realm.mjs';
import { workspacePreloads } from './workspace-preloads.mjs';
import { webEntry } from './web-entry.mjs';
import { execFileSync } from 'node:child_process';
import { mkdir, readFile, writeFile, readdir, rm, rename, copyFile, cp } from 'node:fs/promises';
import { resolve, join } from 'node:path';
import { gzipSync } from 'node:zlib';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';
import react from '@vitejs/plugin-react';

const root = fileURLToPath(new URL('../', import.meta.url));
const source = join(root, 'shell');
let shell=source;
const target = process.argv[2] ?? 'web';
const usb = target==='android' && process.argv.includes('--usb');
await writeFile(join(source,'generated','buildFlags.ts'), 'export const usbTrial = false;\n');
const nsh = (args, options) => execFileSync(process.env.NSH_BIN || 'nsh', args, {cwd:shell,stdio:'inherit',...options});
const version = nsh(['--version'],{stdio:'pipe',encoding:'utf8'}).trim();
if (!/^nsh 0\.11\.0\b/.test(version)) throw new Error('Expected Native Shell 0.11.0, got ' + version);
// On a clean checkout Vite needs the generated .nsh/tsconfig.json
// as soon as web-host.js imports model.ts.
nsh(['check']);
// NSH copies its web.host as a stand-alone ES module. Bundle it so every
// platform uses the same route allowlist, including before the player mounts.
await build({
  root:shell, configFile:false, publicDir:false, logLevel:'warn',
  build:{outDir:join(shell,'generated'), emptyOutDir:false,
    lib:{entry:join(shell,'web-host.js'),formats:['es'],fileName:()=>'host.js'}},
});
if (target==='test') {
  nsh(['test']);
} else if (target==='web') {
  // Build away from both the live directory and Vite's classic output. The
  // workspace's dynamic imports use an absolute base even on a session URL.
  const tmp = resolve(root,'.tmp','web-'+process.pid);
  const bundle = join(tmp,'Looklook Next');
  const studio = join(tmp,'studio');
  const out = resolve(root,'dist','web');
  await mkdir(tmp,{recursive:true});
  try {
    nsh(['package','--target','web','-o',tmp]);
    await installRtcRealm(bundle);
    const base = '/static/next/';
    const appVersion = JSON.parse(await readFile(join(shell,'nsh.json'),'utf8')).version;
    if (!/^\d+\.\d+\.\d+$/.test(appVersion)) throw Error('Expected a semantic Next version');
    const versionTag = '<meta name="looklook-next-version" content="'+appVersion+'">';
    const workspaceBuild = await build({
      configFile:false,
      root:join(root,'studio'),
      publicDir:false,
      plugins:[react()],
      define:{ __NEXT_VERSION__: JSON.stringify(appVersion) },
      base,
      logLevel:'warn',
      build:{ outDir:studio, emptyOutDir:true, assetsDir:'chunks', reportCompressedSize:false },
    });
    // NSH supplies compressed siblings for its own runtime. Give the Vite
    // workspace (including PDF workers) the same option over slow HTTP links.
    const assets=join(studio,'chunks');
    for(const name of await readdir(assets)){
      if(!/\.(js|mjs|css)$/.test(name))continue;
      const bytes=await readFile(join(assets,name));
      if(bytes.length<4096)continue;
      const gzip=gzipSync(bytes,{level:7});
      if(gzip.length<bytes.length)await writeFile(join(assets,name+'.gz'),gzip);
    }
    const output = [workspaceBuild].flat().flatMap(result=>result.output);
    const links = workspacePreloads(output);
    const workspace = await readFile(join(studio,'index.html'),'utf8');
    await writeFile(join(bundle,'workspace.html'),workspace.replace('</head>',links+'\n'+versionTag+'\n</head>'));
    await rename(join(studio,'chunks'),join(bundle,'chunks'));
    await copyFile(join(shell,'generated','LICENSE'),join(bundle,'lucide-license.txt'));
    const entry = await webEntry(bundle,await readFile(join(shell,'rescue.css'),'utf8'));
    const page = entry.replace('maximum-scale=1, ', '')
      .replace('viewport-fit=cover"', 'viewport-fit=cover, interactive-widget=resizes-content"')
      .replace('</head>', '<meta name="referrer" content="no-referrer">\n'+versionTag+'\n</head>')
      .replace('<body>', '<body>\n<div id="classic-exit">'+
        '<a id="classic-link" href="/" target="_blank" rel="noopener noreferrer">打开经典版 · Open Classic ↗</a>'+
        '<button id="classic-close" type="button" hidden aria-label="关闭提示 · Dismiss">×</button></div>'+
        '<span id="classic-status" role="status" aria-atomic="true"></span>');
    await writeFile(join(bundle,'index.html'),page);
    for (const suffix of ['.gz','.br']) await rm(join(bundle,'index.html'+suffix),{force:true});
    await mkdir(join(root,'dist'),{recursive:true});
    await rm(out,{force:true,recursive:true});
    await rename(bundle,out);
    console.log('Built Looklook Next at',out);
  } finally {
    await rm(tmp,{force:true,recursive:true});
  }
} else {
  if (!['linux','macos','windows','ios','ios-simulator','android'].includes(target)) throw new Error('Unknown target '+target);
  const options=process.argv.slice(3).filter(s=>s!=='--usb');
  if (usb && options.some(s=>s!=='--offline' && !/^--abi=(?:arm64-v8a|armeabi-v7a|x86_64)$/.test(s))) {
    throw Error('USB is for debug builds only. Optional --abi= selects a single architecture.');
  }
  if(usb && !options.some(s=>s.startsWith('--abi=')))options.push('--abi','arm64-v8a,armeabi-v7a,x86_64');
  const crossMac=target==='macos' && process.platform!=='darwin';
  if(crossMac && options.some(s=>s.startsWith('--sign') || s.startsWith('--format')))throw Error('Use a Mac for signing and installers.');
  const out=join(root,'dist',target);
  // Only the desktop runner needs the NSH application lifecycle capability.
  // Never write it or the USB option back to the shared source manifest.
  const desktop=['linux','windows','macos'].includes(target);
  const staged=join(root,'.tmp',target+'-'+process.pid);
  try {
    if (usb || desktop) {
      await cp(source,staged,{recursive:true,filter:p=>!p.split(/[\\/]/).some(x=>x==='.nsh' || x==='target')});
      shell=staged;
      if(usb)await writeFile(join(shell,'generated/buildFlags.ts'),'export const usbTrial = true;\n');
      if(desktop){
        const manifest=JSON.parse(await readFile(join(shell,'nsh.json'),'utf8'));
        // NSH 0.11 checks even its automatic last-window quit against this
        // capability. Otherwise a hidden process retains the single instance.
        manifest.application={quitMode:'lastWindowClosed'};
        manifest.capabilities.application=true;
        // Cross builds copy the client's ICNS below instead of using sips.
        if(crossMac)delete manifest.icon;
        await writeFile(join(shell,'nsh.json'),JSON.stringify(manifest));
      }
      // Recreate generated types/tsconfig in the isolated directory. The NSH
      // packager can otherwise emit an app even after diagnostics from tsc.
      nsh(['check',...options.filter(s=>s==='--offline')]);
    }
    nsh(['package','--target',target,'-o',out,...options]);
    if(crossMac) {
      const contents=join(out,'Looklook Next.app','Contents');
      await copyFile(join(root,'../icons/icon.icns'),join(contents,'Resources/icon.icns'));
      const path=join(contents,'Info.plist');
      const plist=await readFile(path,'utf8');
      const end=plist.lastIndexOf('</dict>');
      if(end<0 || plist.includes('CFBundleIconFile'))throw Error('Unexpected app plist');
      // Add the icon at the top level, outside nested network exceptions.
      await writeFile(path,plist.slice(0,end)+'<key>CFBundleIconFile</key><string>icon.icns</string>\n'+plist.slice(end));
    }
    if(usb)execFileSync(process.env.PYTHON||'python3',[join(root,'scripts','android-usb.py')],{stdio:'inherit'});
  } finally {
    if(shell===staged)await rm(staged,{recursive:true,force:true});
  }
}
