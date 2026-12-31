/**
 * 对话轮次定位纯计算：
 * 1. 判断当前阅读处于哪一轮、该轮提问是否已滚出视口顶部、以及本轮阅读深度（0-100）。
 * 2. 按各轮实际高度分配「空间时间脊柱」的段高，让用户一眼看出哪一轮回复最长。
 */

// 只给主对话里已渲染的提问建索引。通知、乐观回显和子代理消息不占轮次。
export function renderedTurns(items, nodes) {
  const byKey = new Map();
  for (const item of items) {
    if (item.k === 'user' || (item.k === 'reply_message' && item.role === 'user')) {
      byKey.set(String(item.key), item);
    }
  }
  const turns = [];
  for (const node of nodes) {
    const item = byKey.get(node.dataset.key);
    if (item) turns.push({ key: item.key, text: item.text, node });
  }
  return turns;
}

export function computeTurnMetrics(turns, viewTop, viewHeight) {
  if (!turns?.length) return { activeIndex: -1, userAbove: false, progress: 0 };
  let activeIndex = 0;
  for (let i = 0; i < turns.length; i += 1) {
    if (turns[i].top - viewTop <= 64) activeIndex = i;
  }
  const cur = turns[activeIndex];
  const userAbove = cur.userBottom < viewTop + 8;
  const span = Math.max(1, cur.bottom - cur.top - Math.min(viewHeight * 0.45, Math.max(0, cur.bottom - cur.top) * 0.5));
  const passed = viewTop + 48 - cur.top;
  const progress = Math.max(0, Math.min(100, Math.round((passed / span) * 100)));
  return { activeIndex, userAbove, progress };
}

export function computeSpineHeights(heights, { budget = 180, min = 18, max = 72 } = {}) {
  if (!heights?.length) return [];
  const safe = heights.map((h) => Math.max(80, Number(h) || 80));
  const total = safe.reduce((a, b) => a + b, 0) || 1;
  return safe.map((h) => Math.max(min, Math.min(max, Math.round((h / total) * budget))));
}
