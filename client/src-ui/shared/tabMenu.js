// A menu belongs to the tab that opened it, not to the currently viewed session.
// Freeze membership/order at open; never sweep tabs created afterwards into a bulk action.
export function tabMenuTargets(opened, tabs, target, pinned, active, isStopped) {
  const result = { others: [], right: [], all: [], stopped: [] };
  if (!tabs.includes(target) || !opened.includes(target)) return result;
  const current = new Set(tabs);
  const pins = new Set(pinned);
  const right = new Set(tabs.slice(tabs.indexOf(target) + 1));
  const at = opened.indexOf(target);
  opened.forEach((id, index) => {
    if (!current.has(id) || pins.has(id)) return;
    result.all.push(id);
    if (id === target) return;
    result.others.push(id);
    if (index > at && right.has(id)) result.right.push(id);
    if (id !== active && isStopped(id)) result.stopped.push(id);
  });
  return result;
}

export function menuPlacement(x, y, width, height, vw, vh) {
  const clamp = (v, max) => Math.max(8, Math.min(v, max - 8));
  return { left: clamp(x, vw - width), top: clamp(y, vh - height) };
}

export function menuKeyIndex(key, index, count) {
  if (!count) return null;
  if (key === 'Home') return 0;
  if (key === 'End') return count - 1;
  if (key === 'ArrowDown') return (index + 1) % count;
  if (key === 'ArrowUp') return index <= 0 ? count - 1 : index - 1;
  return null;
}

export function menuDismissKey({ key, ctrlKey, metaKey, altKey }) {
  if (key === 'Escape') return 'escape';
  if (key !== 'Tab') return null;
  return ctrlKey || metaKey || altKey ? 'shortcut' : 'tab';
}


/** Undo an operation, not an entire desktop snapshot. Current tabs keep their
 * relative order; use the nearest surviving original neighbour as an anchor. */
export function restoreBatchOrder(prior, current, eligible, limit) {
  const next = [...current], restored = [], wanted = new Set(eligible);
  for (let i = 0; i < prior.length && next.length < limit; i++) {
    const id = prior[i];
    if (!wanted.has(id) || next.includes(id)) continue;
    let at = -1;
    for (let j = i - 1; j >= 0 && at < 0; j--) {
      const prev = next.indexOf(prior[j]);
      if (prev >= 0) at = prev + 1;
    }
    for (let j = i + 1; j < prior.length && at < 0; j++) at = next.indexOf(prior[j]);
    next.splice(at < 0 ? next.length : at, 0, id);
    restored.push(id);
  }
  return { next, restored };
}

/** A directory label is not an identity: the same path on another host is different. */
export function siblingTabs(id, order, projectOf) {
  const key = projectOf(id)?.key;
  return key == null || !order.includes(id) ? [] : order.filter(x => x !== id && projectOf(x)?.key === key);
}

// Transport open, a disk snapshot, or an optimistic put is not a successful catalogue read.
export function confirmedTabCatalog(source) {
  return Boolean(source && !source.stale && !source.error && Number.isSafeInteger(source.seq) && source.seq > 0);
}

// Distinguish a retryable transport failure from an authoritative refusal.
export function tabCatalogState(present, online, source, error, scope, row) {
  if (!present) return 'exclude';
  if (error) {
    const code = Number(error.status) || 0;
    if (code && code !== 408 && code !== 429 && code < 500) return 'exclude';
  }
  if (!online) return 'offline';
  if (error || !confirmedTabCatalog(source) || !scope || source.sourceScope !== scope || !source.focusRows) return 'check';
  // keepPut may show a just-created provisional row. A successful response for
  // the same device does not authorize that unconfirmed row for tab actions.
  return source.focusRows.has(row) ? 'ready' : 'exclude';
}
