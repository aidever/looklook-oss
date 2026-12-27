import { localizedItems } from '../../src-ui/shared/translationView.js';

// Use the same visible user text and translations as the console. Tool arguments,
// private reasoning and raw terminal logs never cross the native reader boundary.
export function timeline(items, translator, budget = 400000) {
  const rows = [];
  let capped = false;
  const source = localizedItems(items, translator, translator?.displayMode || 'original');
  for (let n = source.length - 1; n >= 0; n--) {
    const item = source[n];
    const user = item.k === 'user';
    if (!user && item.k !== 'assistant') continue;
    const blocks = item.blocks || [];
    const text = user ? (typeof item.text==='string'?item.text:'') : blocks.filter(b=>b.t==='text' && typeof b.text==='string').map(b=>b.text).join('\n\n').trim();
    const tools = blocks.filter(b=>b.t==='tool_use').length;
    const images = user && Number.isSafeInteger(item.images) && item.images>0 ? item.images : 0;
    if (!text && !tools && !images) continue;
    // Most agent tool calls are separate assistant items followed by text.
    // Keep one detail action with that reply instead of a wall of empty rows.
    const reply=rows.at(-1);
    if(!user && !text && tools && reply && !reply.user) {
      reply.tools+=tools;
      continue;
    }
    if (text.length > budget || rows.length >= 400) { capped = true; break; }
    budget -= text.length;
    rows.push({ key: String(item.key ?? item.uuid ?? n), user, text, tools, images });
  }
  return { rows:rows.reverse(), capped };
}

export function changeRange(before, after) {
  if (before === after) return null;
  let from = 0, suffix = 0;
  const common = Math.min(before.length,after.length);
  while (from < common && before[from] === after[from]) from++;
  while (suffix < common - from && before[before.length - 1 - suffix] === after[after.length - 1 - suffix]) suffix++;
  return { from, to: before.length - suffix, insert: after.slice(from,after.length - suffix) };
}
