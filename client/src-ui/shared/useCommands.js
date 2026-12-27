import { directorySkills } from './composerSkills.js';
import { useEffect, useMemo, useState } from 'react';

// 打开菜单或显示引用时加载，换设备、项目、会话或工具后不沿用旧结果。
export function useCommands(client, path, scope, open, agent) {
  const [result, setResult] = useState(null);
  const [requestKey, refresh] = useState(null);
  const scopeKey = JSON.stringify([scope, path]);
  const revision = requestKey?.scope === scopeKey ? requestKey.n : 0;
  const key = JSON.stringify([scope, path, revision]);
  const current = result?.key === key ? result : null;
  useEffect(() => {
    if ((!open && (!revision || current)) || (current?.items && Date.now() - current.time < 30000)) return;
    let alive = true;
    // 未选择目录也可引用设备上的个人技能。项目列表仍使用工具原生接口。
    const request = path === '/skills' || path.startsWith('/skills?') ? client.get(path).then(r => ({
      items: directorySkills(r, agent),
    })) : client.get(path);
    request.then(
      (r) => alive && setResult({ key, items: r?.items ?? [], time: Date.now() }),
      () => alive && setResult({ key, failed: true }),
    );
    return () => { alive = false; };
  }, [key, open]);
  const catalog = useMemo(() => {
    const map = new Map();
    for (const c of current?.items ?? []) {
      if ((c.name.startsWith('$') || c.source?.endsWith('_skill')) && !map.has(c.name)) map.set(c.name, c.description);
    }
    return map;
  }, [current?.items]);
  return { catalog, items: current?.items, failed: current?.failed, reload: () => refresh({ scope: scopeKey, n: revision + 1 }) };
}
