// Keep the anchor identical across paging and re-renders. Codex can reuse
// line-based keys after a /new or rewind; key alone is not a stable identity.
export function replyAnchor(item, session) {
  if (!session || !item?.key || !['assistant', 'user'].includes(item.k)) return null;
  const text = item.k === 'user' ? item.text ?? '' :
    (item.blocks ?? []).filter((b) => b.t === 'text').map((b) => b.text).join('\n\n');
  if (item.k === 'user' && text.trimStart().startsWith('<looklook-event')) return null;
  if (!text.trim() && !(item.k === 'user' && item.images > 0)) return null;
  // Rust chars() counts Unicode scalar values, not UTF-16 code units.
  let preview = '';
  let n = 0;
  for (const c of text) {
    if (n++ >= 100) break;
    preview += c;
  }
  return { session, key: item.key, role: item.k, ts: item.ts ?? null, preview };
}

export const replyKey = (a) => JSON.stringify([a.session, a.key, a.role, a.ts ?? null, a.preview]);

export function acceptsReply(req, result) {
  return Boolean(result?.id && result.id !== req.parent && result.parent === req.parent && result.anchor &&
    (req.child || req.anchor) && (!req.child || req.child === result.id) &&
    (!req.anchor || replyKey(req.anchor) === replyKey(result.anchor)));
}

export function replyState(link) {
  if (!link) return 'start';
  if (link.phase === 'approval' || link.board === 'attn') return 'waiting';
  if (link.phase === 'running' || link.board === 'working') return 'working';
  if (link.board === 'ended') return 'new';
  return 'resume';
}
