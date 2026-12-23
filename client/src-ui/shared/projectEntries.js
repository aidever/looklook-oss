const ts = (s) => Date.parse(s || '') || 0;
export const isActive = (i) => Boolean(i?.running || i?.task_alive);

/** 有会话就按上次输入排，未绑定的记录和旧版客户端才用记录文件的更新时间。 */
export const conversationAt = c => (c.instance_id && ts(c.instance_input_at)) || ts(c.updated_at);
export const isUnboundHistory = row => row.kind === 'conv' && !row.conv.instance_id;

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
export function dedupeInstancesById(items, { isActive: active = isActive } = {}) {
  const best = new Map();
  const order = [];
  for (const i of items ?? []) {
    if (!i?.id) {
      order.push({ item: i });
      continue;
    }
    const r = instanceRank(i, active);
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

/** 合并多台设备的会话列表并按实例 ID 去重，同时保留每条会话的来源设备 id：非过期快照优先、非共享宿主优先、运行中/更新更近的优先。 */
export function mergeDeviceGroupWithOwners(groups, sharedIds = new Set()) {
  const best = new Map();
  const order = [];
  for (const g of groups ?? []) {
    const owner = g?.id ?? null;
    for (const i of g?.items ?? []) {
      if (!i?.id) {
        order.push({ item: i });
        continue;
      }
      const r = [g?.stale ? 0 : 1, sharedIds.has(g?.id) ? 0 : 1, ...instanceRank(i, isActive)];
      const cur = best.get(i.id);
      if (!cur) {
        best.set(i.id, { item: i, owner, rank: r });
        order.push({ id: i.id });
      } else if (compareRank(r, cur.rank)) {
        best.set(i.id, { item: i, owner, rank: r });
      }
    }
  }
  const items = order.map((e) => (e.id ? best.get(e.id).item : e.item));
  const owners = new Map();
  for (const [id, entry] of best) {
    if (entry.owner) owners.set(id, entry.owner);
  }
  return { items, owners };
}

/** 合并多台设备的会话列表并按实例 ID 去重：非过期快照优先、非共享宿主优先、运行中/更新更近的优先。 */
export function mergeDeviceGroupItems(groups, sharedIds = new Set()) {
  return mergeDeviceGroupWithOwners(groups, sharedIds).items;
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
  const oldestConv = truncated ? Math.min(...convs.map((c) => ts(c.updated_at))) : 0;
  // /history/folders 在分页前列出还没有记录的对话。停下后实例往往不再带 conv_id。
  const unindexed = Array.isArray(p.unindexed) ? new Set(p.unindexed) : null;
  const paged = [];
  const stopped = [];
  const terms = [];
  for (const i of items) {
    if (isActive(i)) continue;
    if (p.persistent !== true || !agents.includes(i.launch)) {
      terms.push(i);
      continue;
    }
    const k = sessionConv(i);
    if (openInstIds.has(i.id) || (k && (liveConvs.has(k) || openConvs.has(k)))) {
      stopped.push(i);
      continue;
    }
    // 两份快照独立到达。新停下的会话可能还没出现在旧目录里，不能靠目录缺项隐藏它。
    const at = inputAt(i);
    const indexed = i.chat_ui && unindexed ? !unindexed.has(i.id) : Boolean(k);
    if (indexed && at > 0 && at < oldestConv) {
      // 较早的对话已在 total 中，保留实例供侧栏搜索或定位当前标签。
      paged.push(i);
      stopped.push(i);
    } else {
      terms.push(i);
    }
  }
  const inst = (i) => ({ kind: 'inst', key: i.id, inst: i, at: inputAt(i) });
  const rest = [...terms.map(inst), ...open.map((c) => ({ kind: 'conv', key: `${c.agent}:${c.id}`, conv: c, at: conversationAt(c) }))].sort((a, b) => b.at - a.at);
  return { live: live.map(inst), rest, stopped, paged: paged.map(inst), count: live.length + terms.length + Math.max(p.total, convs.length) - (convs.length - open.length) };
}

/** 目录已报运行，但实例列表还没跟上。只据此请求核对，不用文件最近写入的 live 推断进程状态。 */
export function needsInstanceRefresh(p) {
  return !p.offline && p.convs.some(c => c.instance_id && c.running === true &&
    !p.items.some(i => i.id === c.instance_id && isActive(i)));
}

/** 侧栏按点击后的去向分组。已绑定的记录也能打开原会话，只有没有实例的记录可能新建会话。 */
export function sidebarEntries(rows, { limit, currentId, expanded = false, filtering = false }) {
  const all = rows.filter(r => !r.m.offline || r.kind === 'conv')
    .sort((a, b) => Number(!!a.m.offline) - Number(!!b.m.offline) || b.at - a.at);
  if (filtering) return { shown: all, history: [], hidden: 0, canCollapse: false };
  const sessions = [];
  const history = [];
  for (const r of all) {
    if (isUnboundHistory(r)) history.push(r);
    else sessions.push(r);
  }
  const main = sessions.length ? sessions : all;
  const compact = main.filter((r, n) => {
    if (n < limit) return true;
    if (r.kind === 'inst') return isActive(r.inst) || r.inst.id === currentId;
    return !!r.conv.instance_id && (r.conv.running === true || r.conv.instance_id === currentId);
  });
  const shown = expanded ? main : compact;
  return {
    shown,
    history: sessions.length ? history : [],
    hidden: main.length - shown.length,
    canCollapse: expanded && compact.length < main.length,
  };
}
