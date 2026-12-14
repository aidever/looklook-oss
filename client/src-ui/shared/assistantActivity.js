// Older devices only send the board state. An idle session alone is no evidence of success.
export function signalOf(task) {
  if (task.state === 'waiting_for_user') return 'waiting';
  if (task.state === 'working') return ['quiet', 'quota'].includes(task.signal) ? task.signal : 'working';
  if (['done', 'failed', 'interrupted'].includes(task.signal)) return task.signal;
  return 'inactive';
}

const groups = {
  waiting: 'waiting', failed: 'review', interrupted: 'review', quiet: 'review', quota: 'review',
  working: 'working', done: 'done', inactive: 'inactive',
};

export function activityGroups(tasks, query = '') {
  const buckets = { waiting: [], review: [], working: [], done: [], inactive: [] };
  const terms = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
  for (const task of tasks) {
    const group = groups[signalOf(task)];
    // WaitingStrip is hidden when the panel is open. Never hide the only inline answer controls.
    if (terms.length && group !== 'waiting') {
      const text = [task.title, task.project, task.engine, task.doing, task.last_summary, task.session].join(' ').toLowerCase();
      if (!terms.every(term => text.includes(term))) continue;
    }
    buckets[group].push(task);
  }
  const time = task => Date.parse(task.last_active) || task.since || 0;
  for (const [key, list] of Object.entries(buckets)) {
    list.sort((a, b) => (key === 'waiting' ? (a.since || 0) - (b.since || 0) : time(b) - time(a))
      || a.session.localeCompare(b.session));
  }
  return buckets;
}
