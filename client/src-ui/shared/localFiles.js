import { isLocalDevice, localApi, plainLinksWork, terminalDevice } from './api.js';

export function localTarget(device, container) {
  // Unknown owners can still resolve to another computer in multi-device mode.
  return !container && (plainLinksWork() || Boolean(device)) && isLocalDevice(device);
}

export async function inspectLocalFile(path, client = localApi) {
  // Attachment lines are part of the outgoing message. Never let a filename
  // introduce another line, or stat a different (trimmed) path.
  const invalid = { error: 'chat.local_missing' };
  if (typeof path !== 'string' || !path || path !== path.trim() || /[\r\n\u2028\u2029]/.test(path)) return invalid;
  try {
    const stat = await client.get('/fs/stat?path=' + encodeURIComponent(path));
    if (stat.dir) return { error: 'files.folder_not_allowed' };
    if (!stat.exists) return invalid;
    return { localPath: path, name: path.split(/[\\/]/).pop(), size: stat.size, type: '' };
  } catch {
    return invalid;
  }
}

export async function checkLocalFiles(id, files) {
  const refs = files.filter(f => f.localPath);
  if (!refs.length) return null;
  if (!localTarget(terminalDevice(id))) return 'chat.local_target';
  const results = await Promise.all(refs.map(f => inspectLocalFile(f.localPath)));
  return results.find(r => r.error)?.error;
}
