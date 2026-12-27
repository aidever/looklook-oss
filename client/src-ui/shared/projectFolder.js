import { ApiError } from './api.js';

// /fs/list 对缺失路径返回最近的已有上级。只在用户确认添加时补齐，沿用目标电脑的文件权限。
export async function ensureProjectFolder(client, workdir, check = () => {}) {
  check();
  const info = await client.get('/fs/list?path=' + encodeURIComponent(workdir));
  check();
  if (info.denied) throw new ApiError(403, 'WORKDIR_DENIED', { path: workdir });
  if (info.exists) return info.path;

  const invalid = () => new ApiError(400, 'WORKDIR_NOT_FOUND', { path: workdir });
  const normalize = (s) => (info.os === 'windows' ? s.replaceAll('\\', '/') : s).replace(/\/+$/, '');
  const target = normalize(info.home && /^~[\\/]/.test(workdir) ? info.home + '/' + workdir.slice(2) : workdir);
  const prefix = normalize(info.path) + '/';
  if (info.exists !== false || !target.startsWith(prefix)) throw invalid();
  const names = target.slice(prefix.length).split(/\/+/);
  if (names.some((n) => !n || n.trim() !== n || n === '.' || n === '..' || n.includes('\\'))) throw invalid();

  let path = info.path;
  for (const name of names) {
    check();
    try {
      ({ path } = await client.post('/fs/mkdir', { path, name }));
    } catch (e) {
      if (e.code !== 'FILE_EXISTS') throw e;
      check();
      // 另一个请求可能刚建了同名目录，同名文件仍要报错。
      const existing = await client.get('/fs/list?path=' + encodeURIComponent(normalize(path) + '/' + name));
      if (!existing.exists || existing.denied) throw e;
      path = existing.path;
    }
  }
  return path;
}
