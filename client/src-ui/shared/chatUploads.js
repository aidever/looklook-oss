import { agyMedia, attachmentLimit, newSubmitId } from './chat.js';
import { formatBytes } from './xfer.js';

export function confirmLargeFiles(files, confirm, t, agent) {
  const large = files.filter((f) => !f.localPath && f.size > attachmentLimit(agent, f));
  return !large.length || confirm({
    title: t('chat.large_title'),
    body: t('chat.large_body', { names: large.map((f) => f.name).join(', '), size: formatBytes(large.reduce((sum, f) => sum + f.size, 0)) }),
    confirm: t('chat.large_confirm'),
  });
}

export function attachment(file, images = true, agent = null) {
  if (file.localPath) return { file, ...file, path: file.localPath, key: newSubmitId() };
  const large = file.size > attachmentLimit(agent, file);
  const image = !large && images && Boolean(file.type?.startsWith('image/'));
  return { file, large, image, preview: image ? file : null };
}

// A composer owns its queue. Terminal uploads on the same instance are independent.
export function enqueueAttachment(store, item) {
  if (item.localPath) return item;
  const [key] = store.add([item.file], { dest: item.large ? 'cwd' : 'attach' });
  return { key, image: item.image, preview: item.preview, large: item.large };
}

export function attachmentState(item, tasks) {
  if (item.localPath || (item.restored && item.path)) return { ...item, state: 'done' };
  if (item.native && item.path) return { ...item, state: 'done', size: 0 };
  const task = tasks.find((x) => x.key === item.key);
  if (!task) return { ...item, name: item.file.name, size: item.file.size, state: 'queued', sent: 0 };
  // Creation reserves a path before the first byte is sent. Only publish a finished path.
  return { ...item, ...task, path: task.state === 'done' ? task.path : null };
}

export function waitForUploads(store) {
  return new Promise((resolve, reject) => {
    const check = () => {
      const tasks = store.getSnapshot();
      if (tasks.some((x) => !['error', 'done', 'canceled'].includes(x.state))) return;
      unsubscribe();
      const failed = tasks.find((x) => x.state === 'error');
      if (failed) reject(failed.error);
      else resolve(tasks);
    };
    const unsubscribe = store.subscribe(check);
    check();
  });
}

// Include completed files in the denominator so finishing one never resets the bar.
export function uploadSummary(items) {
  let total = 0;
  let sent = 0;
  let done = 0;
  let failed = 0;
  for (const item of items) {
    total += item.size;
    if (item.state === 'done') {
      done++;
      sent += item.size;
    } else {
      if (item.state === 'error') failed++;
      sent += Math.min(item.size, Math.max(0, item.sent || 0));
    }
  }
  const complete = done === items.length;
  const pct = complete ? 100 : Math.min(99, Math.floor(100 * sent / Math.max(1, total)));
  return { total, done, failed, complete, pct };
}

// The gateway restricts inline media to the session attachment directory.
// Original paths (including pictures and agy PDFs) always use attachment lines.
export function attachmentPaths(files, agent) {
  const images = [];
  const docs = [];
  for (const f of files) {
    if (!f.path) continue;
    const inline = !f.localPath && (f.image || f.native || (!f.large && agyMedia(agent, f.name)));
    (inline ? images : docs).push(f.path);
  }
  return { images, docs };
}
