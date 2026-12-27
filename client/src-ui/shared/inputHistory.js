// 对话输入框的输入历史：上下键翻、历史按钮里搜（像命令行的 Ctrl+R）。
// 当前对话里说过的在前；然后是客户端记的这个项目里发过的（GET chat/prompts，Claude Code 再加上它自己的
// history.jsonl，和终端里按上键翻的是同一份）；最后是这个浏览器里存着的（所有会话共用，接口取不到时也有）。

const KEY = 'll-chat-inputs';
// 看看送进助理对话的通知（会话做完了、在问……）：不是用户打的字，不进历史
const EVENT_OPEN = '<looklook-event';
const MAX = 300;

/** 本机存着的，最新的在前：[{ text, at }] */
export function readInputs(key = KEY) {
  try {
    const v = JSON.parse(localStorage.getItem(key) || '[]');
    return Array.isArray(v) ? v.filter((x) => x && typeof x.text === 'string') : [];
  } catch {
    return [];
  }
}

/** 发出去一句：放到最前面（同样的话只留一条） */
export function rememberInput(text, key = KEY) {
  const s = String(text ?? '').trim();
  if (!s) return;
  try {
    const list = [{ text: s, at: Date.now() }, ...readInputs(key).filter((x) => x.text !== s)].slice(0, MAX);
    localStorage.setItem(key, JSON.stringify(list));
  } catch {
    /* 存不了：只是少了历史 */
  }
}

/**
 * 翻历史用的列表，最新的在前：当前对话里说过的（倒着）在前，然后是 `saved`（[{ text, at, session? }]，最新的在前）；
 * 同样的话只留一条。`items` 是对话条目（用户消息 `k === 'user'`）；`session` 是当前对话的会话号。
 * 返回 [{ text, at?, here }]，`here` 表示是这段对话里的。
 */
export function inputHistory(items, saved = readInputs(), session = null) {
  const seen = new Set();
  const out = [];
  const add = (text, at, here) => {
    const s = String(text ?? '').trim();
    if (!s || seen.has(s) || s.startsWith(EVENT_OPEN)) return;
    seen.add(s);
    out.push({ text: s, at, here });
  };
  const mine = (items ?? []).filter((x) => x?.k === 'user');
  for (let i = mine.length - 1; i >= 0; i--) add(mine[i].text, null, true);
  for (const x of saved) if (x && typeof x.text === 'string') add(x.text, x.at, Boolean(session && x.session === session));
  return out;
}

/** 搜索：每个词都要出现（不分大小写） */
export function searchInputs(list, q) {
  const words = String(q ?? '').toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return list;
  return list.filter((x) => {
    const s = x.text.toLowerCase();
    return words.every((w) => s.includes(w));
  });
}
