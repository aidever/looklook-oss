// The workspace installs consoleHost before it evaluates shared UI modules.
// Its entry imports each boot step in order. Warm only those steps and their
// static dependencies. Following nested dynamic imports here would pull in
// document renderers and every tool before a user has opened them.
export function workspacePreloads(output) {
  const files=new Map(output.map(part=>[part.fileName,part]));
  const entry=output.find(part=>part.type==='chunk' && part.isEntry);
  if(!entry)throw new Error('Missing workspace entry');
  const seen=new Set([entry.fileName]);
  const links=[];
  function visit(name){
    if(seen.has(name) || !/^chunks\/[\w.-]+\.(js|css)$/.test(name))return;
    const part=files.get(name);
    if(!part)return;
    seen.add(name);
    // Preloading CSS must not apply a stylesheet out of order.
    const rel=name.endsWith('.css')?'rel="preload" as="style"':'rel="modulepreload"';
    links.push('<link '+rel+' crossorigin href="/static/next/'+name+'">');
    if(part.type==='chunk'){
      for(const imported of part.imports)visit(imported);
      for(const css of part.viteMetadata?.importedCss||[])visit(css);
    }
  }
  for(const name of entry.dynamicImports)visit(name);
  // Vite emits a direct import of a pure CSS file as just an asset.
  for(const file of output){
    if(file.type==='asset' && file.names?.includes('studio.css'))visit(file.fileName);
  }
  return links.join('\n');
}
