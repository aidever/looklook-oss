// A release of the client protocol is self-contained. Verify the exact files
// in this checkout, even in a build without network or sibling repositories.
import { createHash } from 'node:crypto';
import { readFile, writeFile, readdir } from 'node:fs/promises';
import { deepStrictEqual, equal } from 'node:assert/strict';

const sdk = new URL('../client-sdk/', import.meta.url);
const lock = new URL('../client-sdk.lock.json', import.meta.url);
const pkg = JSON.parse(await readFile(new URL('package.json', sdk)));
const files = [...new Set(['package.json', ...Object.values(pkg.exports).map(name => name.slice(2))])].sort();
deepStrictEqual((await readdir(sdk)).sort(), files);
const hashes = {};
for (const file of files) {
  hashes[file] = createHash('sha256').update(await readFile(new URL(file, sdk))).digest('hex');
}
const current = { name: pkg.name, version: pkg.version, hashes };
equal(pkg.name, '@looklook/client-sdk');
if (process.argv.includes('--record')) {
  await writeFile(lock, JSON.stringify(current, null, 2) + '\n');
} else {
  deepStrictEqual(current, JSON.parse(await readFile(lock)), 'Client SDK differs from the pinned release');
}
console.log('Verified', pkg.name, pkg.version);
