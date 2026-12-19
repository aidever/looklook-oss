export function sessionState(i) {
  if (i.running && i.chat?.board === 'attn') return 'attn';
  if (i.running && i.chat?.pending) return 'attn';
  if (i.running && i.chat?.phase === 'tui') return 'attn';
  if (i.running && i.chat?.phase === 'running') return 'working';
  // 这一轮做完了，Claude Code 后台还有 shell、子代理在跑（做完会接着回来）：状态栏上的个数；
  // 没开对话界面的看它自己报的状态（sessions/<pid>.json 的 shell，电脑端算成 busy）
  if (i.running && (i.chat?.background?.length || (i.chat?.phase === 'idle' && i.busy))) return 'background';
  // 这一轮做完了、还没看过：完成蓝点，出错红点（打开看过就回到普通的运行中）
  if (i.running && i.chat?.board === 'ended') return i.chat.turn?.outcome === 'failed' ? 'failed' : 'done';
  // 没有对话界面的：AI 工具在回复、普通终端有命令在跑（电脑端看进程认出来的）
  if (i.running && !i.chat && i.busy) return 'working';
  if (i.running) return 'idle';
  return i.task_alive ? 'paused' : 'stopped';
}

export const rowState = (i) => i.error && !i.running ? 'error' : sessionState(i);

export function matchesSessionStatus(i, status) {
  if (status === 'running') return Boolean(i.running || i.task_alive);
  if (status === 'attn') return ['attn', 'done', 'failed', 'error'].includes(rowState(i));
  return true;
}

// 从项目原始实例取数，避免失败实例被合并到冷历史后丢失。
export function buildAttentionRows(projects, matches, inputAt) {
  const seen = new Set();
  const rows = new Map();
  for (const m of projects) {
    if (m.offline) continue;
    for (const inst of m.items) {
      if (seen.has(inst.id) || !matchesSessionStatus(inst, 'attn') || !matches(inst, m)) continue;
      seen.add(inst.id);
      if (!rows.has(m)) rows.set(m, []);
      rows.get(m).push({ kind: 'inst', key: inst.id, inst, m, at: inputAt(inst) });
    }
  }
  return { rows, count: seen.size };
}
