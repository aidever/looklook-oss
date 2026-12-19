const ts = (s) => Date.parse(s || '') || 0;

function compareRank(a, b) {
  for (let k = 0; k < a.length; k++) {
    if (a[k] !== b[k]) return a[k] > b[k];
  }
  return false;
}

function instanceRank(i, isActive) {
  return [
    isActive(i) ? 1 : 0,
    i?.chat?.board === 'attn' || i?.chat?.pending || i?.chat?.phase === 'running' ? 1 : 0,
    Math.max(Number(i?.chat?.active_at) || 0, ts(i?.last_activity_at), ts(i?.input_at), ts(i?.updated_at), ts(i?.created_at)),
  ];
}

/** 按实例 ID 去重（同一实例从多台设备/多条流重复返回时保留状态最新的一份，保持首次出现顺序）。 */
export function dedupeInstancesById(items, { isActive = (i) => Boolean(i?.running || i?.task_alive) } = {}) {
  const best = new Map();
  const order = [];
  for (const i of items ?? []) {
    if (!i?.id) {
      order.push({ item: i });
      continue;
    }
    const r = instanceRank(i, isActive);
    const cur = best.get(i.id);
    if (!cur) {
      best.set(i.id, { item: i, rank: r });
      order.push({ id: i.id });
    } else if (compareRank(r, cur.rank)) {
      best.set(i.id, { item: i, rank: r });
    }
  }
  return order.map((e) => (e.id ? best.get(e.id).item : e.item));
}

/** 合并多台设备的会话列表并按实例 ID 去重：非过期快照优先、非共享宿主优先、运行中/更新更近的优先。 */
export function mergeDeviceGroupItems(groups, sharedIds = new Set()) {
  const isActive = (i) => Boolean(i?.running || i?.task_alive);
  const best = new Map();
  const order = [];
  for (const g of groups ?? []) {
    for (const i of g?.items ?? []) {
      if (!i?.id) {
        order.push({ item: i });
        continue;
      }
      const r = [g?.stale ? 0 : 1, sharedIds.has(g?.id) ? 0 : 1, ...instanceRank(i, isActive)];
      const cur = best.get(i.id);
      if (!cur) {
        best.set(i.id, { item: i, rank: r });
        order.push({ id: i.id });
      } else if (compareRank(r, cur.rank)) {
        best.set(i.id, { item: i, rank: r });
      }
    }
  }
  return order.map((e) => (e.id ? best.get(e.id).item : e.item));
}

/**
 * 项目里的会话合成一个列表：在运行的（`live`）+ 停了的终端/未进历史的已停止会话和以前的对话（`rest`，从新到旧）。
 * 那台电脑能接着以前的对话时，只有已经出现在历史列表里（或已被运行中同对话覆盖、或属于更早分页历史）的已停止 AI 会话才收进 `stopped`；
 * 没有出现在历史里的已停止会话保留在 `rest`，避免停掉后从侧栏和项目页消失。
 */
export function buildProjectEntries(p, convs, { agents, isActive, dedupeByConv, sessionConv, inputAt }) {
  const items = dedupeInstancesById(p.items, { isActive });
  const live = dedupeByConv(items.filter(isActive));
  const liveIds = new Set(live.map((i) => i.id));
  const liveConvs = new Set(live.map(sessionConv).filter(Boolean));
  const open = convs.filter((c) => !c.archived_at && !(c.instance_id && liveIds.has(c.instance_id)) && !liveConvs.has(`${c.agent}:${c.id}`));
  const openInstIds = new Set(open.map((c) => c.instance_id).filter(Boolean));
  const openConvs = new Set(open.map((c) => `${c.agent}:${c.id}`));
  const truncated = p.total > convs.length && convs.length > 0;
  const oldestConv = truncated ? Math.min(...convs.map((c) => ts(c.updated_at)).filter(Boolean)) : 0;
  const canFoldStopped = (i) => {
    if (!agents.includes(i.launch)) return false;
    if (openInstIds.has(i.id)) return true;
    const k = sessionConv(i);
    if (k && (liveConvs.has(k) || openConvs.has(k))) return true;
    if (k && truncated && oldestConv > 0 && inputAt(i) < oldestConv) return true;
    return false;
  };
  const stopped = p.persistent === true ? items.filter((i) => !isActive(i) && canFoldStopped(i)) : [];
  const stoppedIds = new Set(stopped.map((i) => i.id));
  const terms = items.filter((i) => !isActive(i) && !stoppedIds.has(i.id));
  const inst = (i) => ({ kind: 'inst', key: i.id, inst: i, at: inputAt(i) });
  const rest = [...terms.map(inst), ...open.map((c) => ({ kind: 'conv', key: `${c.agent}:${c.id}`, conv: c, at: ts(c.updated_at) }))].sort((a, b) => b.at - a.at);
  return { live: live.map(inst), rest, stopped, count: live.length + terms.length + Math.max(p.total, convs.length) - (convs.length - open.length) };
}
