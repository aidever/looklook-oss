const ts = (s) => Date.parse(s || '') || 0;

/**
 * 项目里的会话合成一个列表：在运行的（`live`）+ 停了的终端/未进历史的已停止会话和以前的对话（`rest`，从新到旧）。
 * 那台电脑能接着以前的对话时，只有已经出现在历史列表里（或已被运行中同对话覆盖、或属于更早分页历史）的已停止 AI 会话才收进 `stopped`；
 * 没有出现在历史里的已停止会话保留在 `rest`，避免停掉后从侧栏和项目页消失。
 */
export function buildProjectEntries(p, convs, { agents, isActive, dedupeByConv, sessionConv, inputAt }) {
  const live = dedupeByConv(p.items.filter(isActive));
  const liveIds = new Set(live.map((i) => i.id));
  const liveConvs = new Set(live.map(sessionConv).filter(Boolean));
  const open = convs.filter((c) => !(c.instance_id && liveIds.has(c.instance_id)) && !liveConvs.has(`${c.agent}:${c.id}`));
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
  const stopped = p.persistent === true ? p.items.filter((i) => !isActive(i) && canFoldStopped(i)) : [];
  const stoppedIds = new Set(stopped.map((i) => i.id));
  const terms = p.items.filter((i) => !isActive(i) && !stoppedIds.has(i.id));
  const inst = (i) => ({ kind: 'inst', key: i.id, inst: i, at: inputAt(i) });
  const rest = [...terms.map(inst), ...open.map((c) => ({ kind: 'conv', key: `${c.agent}:${c.id}`, conv: c, at: ts(c.updated_at) }))].sort((a, b) => b.at - a.at);
  return { live: live.map(inst), rest, stopped, count: live.length + terms.length + Math.max(p.total, convs.length) - (convs.length - open.length) };
}
