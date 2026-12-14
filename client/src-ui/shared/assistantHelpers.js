// 助理工作台纯逻辑：事件正文解析、实时脉冲状态、耗时格式化、任务筛选与命令面板项构建

/** 根据本地小时返回问候时段 */
export function greetingPeriod(hour = new Date().getHours()) {
  if (hour >= 5 && hour < 12) return 'morning';
  if (hour >= 12 && hour < 18) return 'afternoon';
  if (hour >= 18 && hour < 23) return 'evening';
  return 'night';
}

/** 格式化已运行耗时：0:42 / 12:05 / 1h 04m */
export function formatElapsed(ms) {
  const sec = Math.max(0, Math.floor((Number(ms) || 0) / 1000));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  if (h > 0) return `${h}h ${String(m).padStart(2, '0')}m`;
  return `${m}:${String(s).padStart(2, '0')}`;
}

/** 计算助理全局运行脉冲状态，优先级：等你处理 > 在干活 > 排队中 > 空闲就绪 */
export function assistantPulse(state) {
  const tasks = state?.tasks ?? [];
  const queue = state?.queue ?? [];
  const waits = state?.waits ?? [];
  const waiting = tasks.filter((x) => x.state === 'waiting_for_user').length;
  const working = tasks.filter((x) => x.state === 'working').length;
  const errands = tasks.filter((x) => x.errand && x.state === 'working').length;
  const done = tasks.filter((x) => x.state !== 'working' && x.state !== 'waiting_for_user').length;
  const queued = queue.length;
  const pendingMem = (state?.pending_memory ?? 0) + (state?.shared_pending ?? 0);
  const level = waiting > 0 ? 'waiting' : working > 0 ? 'working' : queued > 0 ? 'queued' : 'ready';
  return { level, waiting, working, errands, done, queued, waits: waits.length, pendingMem };
}

/** 过滤活动面板中的任务列表 */
export function filterTasks(tasks, filter = 'all', query = '') {
  const list = Array.isArray(tasks) ? tasks : [];
  const q = String(query || '').trim().toLowerCase();
  return list.filter((x) => {
    if (filter === 'waiting' && x.state !== 'waiting_for_user') return false;
    if (filter === 'working' && x.state !== 'working') return false;
    if (filter === 'errands' && !x.errand) return false;
    if (filter === 'done' && (x.state === 'working' || x.state === 'waiting_for_user')) return false;
    if (!q) return true;
    const hay = `${x.title || ''} ${x.project || ''} ${x.doing || ''} ${x.last_summary || ''}`.toLowerCase();
    return hay.includes(q);
  });
}

/**
 * 解析 `<looklook-event>` 正文：拆出主体回复与“看看从 git 看到的”事实段，
 * 提取提交数、未提交文件数、分支名与 diff 统计，供事件卡片结构化展示。
 */
export function parseAssistantEventBody(body) {
  const raw = String(body || '').trim();
  if (!raw) {
    return { summary: '', gitRaw: '', commits: [], uncommitted: [], branch: '', diffstat: '' };
  }
  const gitMarker = /(?:^|\n)(看看从\s*(?:多仓库目录\s*)?git 看到的[^\n]*：\n[\s\S]*)$/;
  const m = raw.match(gitMarker);
  let summary = m ? raw.slice(0, m.index).trim() : raw;
  const gitRaw = m ? m[1].trim() : '';

  // 去掉固定的前缀提示行，保留真正可读的回复正文
  summary = summary
    .replace(/^它最后说的（最多\s*\d+\s*字[^）]*）：\n?/, '')
    .replace(/^干活的会话主动告诉你（[^）]*）：\n?/, '')
    .trim();

  const commits = [];
  const uncommitted = [];
  let branch = '';
  let diffstat = '';
  if (gitRaw) {
    for (const line of gitRaw.split('\n')) {
      const trimmed = line.trim();
      if (line.startsWith('  - ')) {
        commits.push(trimmed.slice(2).trim());
      } else if (trimmed.startsWith('- 没提交的改动：')) {
        const rest = trimmed.slice('- 没提交的改动：'.length).replace(/\s*等\s*\d+\s*个$/, '').trim();
        if (rest) {
          for (const f of rest.split('、')) {
            if (f.trim()) uncommitted.push(f.trim());
          }
        }
      } else if (trimmed.startsWith('- 分支：') || trimmed.includes('分支：')) {
        const bm = trimmed.match(/分支：([^·\n]+)/);
        if (bm) branch = bm[1].trim();
        const dm = trimmed.match(/工作区统计：([^\n]+)/);
        if (dm) diffstat = dm[1].trim();
      }
    }
  }
  return { summary, gitRaw, commits, uncommitted, branch, diffstat };
}

/**
 * 构建 ⌘K 助理命令面板条目：在干的会话、排队任务、快捷指令、面板切换与项目速达。
 */
export function buildCommandPaletteItems(state, t) {
  const items = [];
  for (const x of state?.tasks ?? []) {
    items.push({
      id: `sess:${x.session}`,
      group: 'sessions',
      title: x.title || x.session,
      sub: `${t(`asst.state.${x.state === 'idle' ? 'turn_finished' : x.state}`, { defaultValue: x.state })} · ${baseFolder(x.project)}`,
      badge: x.errand ? t('asst.errand') : undefined,
      state: x.state,
      action: { type: 'open_session', session: x.session },
      keywords: `${x.title || ''} ${x.project || ''} ${x.doing || ''} ${x.engine || ''}`,
    });
  }
  for (const q of state?.queue ?? []) {
    items.push({
      id: `queue:${q.dispatch}`,
      group: 'queue',
      title: q.title || q.dispatch,
      sub: `${t('asst.cmd.queued_after', { name: q.after_title || q.after })} · ${baseFolder(q.project)}`,
      action: { type: 'start_queue', dispatch: q.dispatch },
      keywords: `${q.title || ''} ${q.project || ''} queue 排队`,
    });
  }
  const quickPrompts = [
    ['brief', t('asst.welcome.act_brief_title'), t('asst.welcome.act_brief_prompt')],
    ['parallel', t('asst.welcome.act_parallel_title'), t('asst.welcome.act_parallel_prompt')],
    ['errand', t('asst.welcome.act_errand_title'), t('asst.welcome.act_errand_prompt')],
    ['wait', t('asst.welcome.act_wait_title'), t('asst.welcome.act_wait_prompt')],
    ['memory', t('asst.welcome.act_memory_title'), t('asst.welcome.act_memory_prompt')],
    ['agreement', t('asst.welcome.act_agreement_title'), t('asst.welcome.act_agreement_prompt')],
  ];
  for (const [key, title, prompt] of quickPrompts) {
    items.push({
      id: `prompt:${key}`,
      group: 'prompts',
      title,
      sub: prompt,
      action: { type: 'insert_prompt', prompt },
      keywords: `${title} ${prompt}`,
    });
  }
  for (const p of (state?.projects ?? []).slice(0, 8)) {
    items.push({
      id: `proj:${p.path}`,
      group: 'projects',
      title: p.name || baseFolder(p.path),
      sub: p.path,
      action: { type: 'insert_prompt', prompt: `@${p.name || baseFolder(p.path)} ` },
      keywords: `${p.name || ''} ${p.path || ''}`,
    });
  }
  for (const tab of ['activity', 'memory', 'agreements', 'settings']) {
    items.push({
      id: `tab:${tab}`,
      group: 'nav',
      title: t(`asst.tab.${tab}`),
      sub: t('asst.cmd.open_panel'),
      action: { type: 'open_tab', tab },
      keywords: `${tab} ${t(`asst.tab.${tab}`)}`,
    });
  }
  items.push({
    id: 'act:restart',
    group: 'nav',
    title: t('asst.restart'),
    sub: t('asst.restart_hint'),
    action: { type: 'restart' },
    keywords: `restart 重启 ${t('asst.restart')}`,
  });
  return items;
}

/** 过滤命令面板条目 */
export function filterPaletteItems(items, query) {
  const q = String(query || '').trim().toLowerCase();
  if (!q) return items;
  const words = q.split(/\s+/).filter(Boolean);
  return items.filter((item) => {
    const hay = `${item.title || ''} ${item.sub || ''} ${item.keywords || ''}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

function baseFolder(p) {
  const s = String(p || '').replace(/[\\/]+$/, '');
  const idx = Math.max(s.lastIndexOf('/'), s.lastIndexOf('\\'));
  return idx >= 0 ? s.slice(idx + 1) : s;
}
