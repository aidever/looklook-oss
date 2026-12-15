// Capture entries before the drop event ends. Directory readers can return multiple batches.
export async function droppedFiles(transfer) {
  const entries = Array.from(transfer.items ?? [], (item) => item.webkitGetAsEntry?.()).filter(Boolean);
  if (!entries.some((entry) => entry.isDirectory)) return pickedFiles(transfer.files);
  const items = [];
  async function walk(entry, parents) {
    if (entry.isFile) {
      const file = await new Promise((resolve, reject) => entry.file(resolve, reject));
      items.push({ file, parents });
      return;
    }
    const path = [...parents, entry.name];
    items.push({ parents: path });
    const reader = entry.createReader();
    while (true) {
      const children = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
      if (!children.length) break;
      for (const child of children) await walk(child, path);
    }
  }
  for (const entry of entries) await walk(entry, []);
  return items;
}

export function pickedFiles(files) {
  return Array.from(files, (file) => ({ file, parents: (file.webkitRelativePath || '').split('/').slice(0, -1) }));
}

// Only descend into directories created by this batch. The server returns native paths
// and rejects collisions, including existing symlinks.
export async function prepareUpload(items, root, mkdir, signal) {
  const dirs = new Map([['', root]]);
  const destinations = new Map();
  for (const { parents } of items) {
    if (parents.some((part) => !part.trim() || /^\.{1,2}$/.test(part.trim()) || /[\\/]/.test(part))) {
      throw new Error(parents.join('/'));
    }
  }
  for (const { file, parents } of items) {
    let key = '';
    let path = root;
    for (const name of parents) {
      key += '/' + name;
      if (!dirs.has(key)) {
        signal.throwIfAborted();
        const created = await mkdir({ path, name });
        dirs.set(key, created.path);
      }
      path = dirs.get(key);
    }
    if (file) destinations.set(file, path);
  }
  return destinations;
}
