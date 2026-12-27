// The three release workers use the same exported NSH runtime and workspace.
// Check the uncompressed files and their wire representations before embedding.
import { createHash } from 'node:crypto';
import { readFile, readdir, writeFile } from 'node:fs/promises';
import { brotliDecompressSync, gunzipSync } from 'node:zlib';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';

const next = fileURLToPath(new URL('../', import.meta.url));
const root = join(next, 'dist', 'web');
const manifest = join(next, 'dist', 'web.sha256');
const version = JSON.parse(await readFile(join(next, 'shell', 'nsh.json'), 'utf8')).version;
const files = [];
async function walk(dir) {
  for (const entry of await readdir(join(root, dir), { withFileTypes: true })) {
    const path = dir + entry.name;
    if (!/^[a-zA-Z0-9_@.-]+$/.test(entry.name) || entry.name.startsWith('.')) throw Error('Unexpected file ' + path);
    if (entry.isDirectory()) await walk(path + '/');
    else if (entry.isFile() && /\.(html|webmanifest|js|mjs|wasm|bin|css|txt|svg|png|webp|woff2?|ttf|gz|br)$/.test(path)) files.push(path);
    else throw Error('Unexpected file ' + path);
  }
}
await walk('');
const bytes = path => readFile(join(root, path));
for (const page of ['index.html', 'workspace.html']) {
  const html = (await bytes(page)).toString();
  if (!html.includes('<meta name="looklook-next-version" content="' + version + '">')) throw Error('Stale ' + page);
  if (page === 'index.html' && !html.includes('id="classic-link"')) throw Error('Missing Classic fallback');
  for (const [,name] of html.matchAll(/(?:src|href)="\/static\/next\/([^"]+)"/g)) {
    if (!files.includes(name)) throw Error('Missing linked file ' + name);
  }
}
if (!(await bytes('realm.html')).includes('<meta name="looklook-next-realm">') ||
    !files.some(path => /^nsh\.[a-f0-9]+\.wasm$/.test(path)) ||
    !files.some(path => /^chunks\/.+\.js$/.test(path)) ||
    !files.some(path => /^browser\.[a-f0-9]+\/LICENSES\.txt$/.test(path)) ||
    !files.includes('lucide-license.txt')) throw Error('Incomplete Next workspace');
const lines = [];
for (const file of files.sort()) {
  const body = await bytes(file);
  const match = file.match(/^(.+)\.(br|gz)$/);
  if (match) {
    const plain = match[2] === 'br' ? brotliDecompressSync(body) : gunzipSync(body);
    if (!plain.equals(await bytes(match[1]))) throw Error('Mismatched compression for ' + match[1]);
  }
  lines.push(createHash('sha256').update(body).digest('hex') + '  ' + file);
}
const expected = lines.join('\n') + '\n';
if (process.argv[2] === '--record') await writeFile(manifest, expected);
else if (await readFile(manifest, 'utf8') !== expected) throw Error('Next asset checksum mismatch');
console.log('Verified Next ' + version + ', ' + files.length + ' files, ' + createHash('sha256').update(expected).digest('hex'));
