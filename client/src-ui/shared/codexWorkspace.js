/** Keep connection, model execution and human attention states distinct. */
export function codexWorkspaceState(status, { offline = false, online = true } = {}) {
  if (offline) return 'offline';
  if (!status || !online) return 'connecting';
  if (status.phase === 'detached') return 'disconnected';
  if (status.error) return 'error';
  if (status.limit?.waiting || status.limit?.resume_at > 0) return 'limited';
  if (status.phase === 'approval' || status.phase === 'tui') return 'attention';
  if (status.loading) return 'loading';
  if (status.phase === 'running') return 'running';
  return 'ready';
}

export function projectLabel(cwd) {
  const path = String(cwd || '').replace(/[\\/]+$/, '');
  return path.split(/[\\/]/).filter(Boolean).at(-1) || (cwd ? String(cwd) : '');
}

/** One source of truth for the button label and the actual send mode. */
export function sendActionKey({ running, canLater, queueFirst, waiting }) {
  if (waiting) return 'rlink.send_wait';
  if (!running) return 'chat.send';
  if (canLater) return queueFirst ? 'chat.way_later' : 'chat.way_steer';
  return 'chat.way_queue';
}
