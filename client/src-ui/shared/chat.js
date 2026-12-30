// Claude Code 对话界面（docs/CLAUDE_UI.md §5）的纯逻辑：事件合并、工具卡片摘要、diff、哪些命令要到终端里操作。
// 不依赖 React 和浏览器，`node --test` 直接测。
import { parseInstant } from './time.js';

/** 有对话界面的启动类型（和服务端 instances.rs 的 CHAT_LAUNCHES 一致） */
export const CHAT_LAUNCHES = ['claude', 'codex', 'agy'];


// Codex 的消息键来自 rollout 行号，编辑产生的新分支会复用旧键。
// 切换期间可能先收到空快照或只收到前几轮，此时仍保留编辑中的消息。
export function editArrived(cut, items, sessionId) {
  return items.some((x) => {
    if (x.k !== 'user') return false;
    if (!cut.known.has(x.key)) return true;
    if (x.key !== cut.key) return false;
    return x.text !== cut.original || (cut.sessionId && sessionId && sessionId !== cut.sessionId && x.text === cut.text);
  });
}

// 按全局下标暂存少量先到的尾部；不把跳号的 start 当成数组长度或稀疏数组下标。
const MAX_GAP_ITEMS = 64;

/** 空的对话状态 */
export const EMPTY = { status: null, items: [], start: 0, total: 0, itemsSessionId: null };

// 只和本轮最近一段正文去重。上一轮答复可能有相同开头，长回复的预览也可能只剩末尾。
export function previewVisible(items, status) {
  const preview = status?.preview?.trim();
  if (!preview) return false;
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (['user', 'turn', 'interrupt', 'error'].includes(item.k)) break;
    if (item.k !== 'assistant') continue;
    const text = item.blocks?.filter((b) => b.t === 'text').map((b) => b.text).join('\n');
    if (!text) continue;
    // 旧版 Claude TUI 从屏幕读预览，换行和空格可能不同。
    if (status.agent === 'claude' && !status.preview_md) {
      return !text.replace(/\s+/g, '').includes(preview.slice(0, 30).replace(/\s+/g, ''));
    }
    return !text.includes(preview);
  }
  return true;
}

// Codex 和 Claude SDK 都可能在记录文件写入前先清空实时预览。
function pendingPreview(state, next) {
  const prev = state.status;
  if (!prev || next.agent !== prev.agent || next.session_id !== prev.session_id) return null;
  if (next.preview || next.loading || !['running', 'idle'].includes(next.phase)) return null;
  if (prev.phase === 'idle' && next.phase === 'running') return null;
  if (!prev.preview) return state.pendingPreview;
  if (prev.phase !== 'running' || !previewVisible(state.items, prev)) return null;
  return { agent: prev.agent, preview: prev.preview, preview_md: prev.preview_md, ...(prev.preview_offset && { preview_offset: prev.preview_offset }) };
}

/**
 * 合并服务端事件（SSE）：
 * - snapshot：{ status, items, start, total } 整个替换；
 * - status：只换状态；
 * - items：{ start, items }，从全局第 start 条起新增或更新（同一条 assistant 回复会多次更新）；
 * - fillGap：只用同一会话的补读和暂存片段补齐缺口；reset 先作废旧缺口，等真实快照。
 */
export function applyEvent(state, type, data) {
  if (type === 'revoke') return { ...EMPTY, pageToken: {} };
  if (type === 'retryHistory' && state.historyRetry) {
    const old=state.historyRetry;
    if(old.session!==state.status?.session_id || old.before!==state.start+1)return state;
    return {...state,historyRetry:null,missingHistory:{...old}};
  }
  if (type === 'reset') return { ...state, gap: null, missingHistory: null, historyRetry:null, pageToken: {} };
  if (!data || typeof data !== 'object') return state;
  switch (type) {
    case 'snapshot': {
      const session = data.status?.session_id ?? null;
      const next = { status: data.status ?? null, items: data.items ?? [], start: data.start ?? 0, total: data.total ?? 0, itemsSessionId: session, pageToken: {} };
      // 重连快照只有尾部。只保留同一会话、重叠位置有稳定锚点的历史，尾部以服务端为准。
      const offset = next.start - state.start;
      if (session && session === state.itemsSessionId && session === state.status?.session_id &&
          offset > 0 && next.items[0]?.key && state.items[offset]?.key === next.items[0].key) {
        next.start = state.start;
        next.items = state.items.slice(0, offset).concat(next.items);
      } else if (session && session === state.itemsSessionId && session === state.status?.session_id &&
          state.items.at(-1)?.key && next.items[0]?.key && offset >= state.items.length &&
          offset - state.items.length <= 498) {
        // 离开期间新增条数超过快照窗口。按 history 接口的单页上限补读，两端各多取一条核对。
        const start = state.start + state.items.length - 1;
        next.missingHistory = { session, start, before: next.start + 1, prefix: state.items };
      }
      return next;
    }
    case 'restoreHistory': {
      const { request, page } = data;
      if (!request || request !== state.missingHistory) return state;
      const next = { ...state, missingHistory: null };
      // Transport loss is retryable. A reply whose two ends no longer
      // match is not permission to join different revisions of a chat.
      if (!page && data.retryable && request.session===state.status?.session_id)
        return {...next,historyRetry:request};
      if (request.session !== state.status?.session_id || page?.start !== request.start ||
          !Array.isArray(page.items) || page.items.length !== request.before - request.start ||
          page.items[0]?.key !== request.prefix.at(-1).key || page.items.at(-1)?.key !== state.items[0]?.key) return next;
      const items = request.prefix.slice(0, -1).concat(page.items.slice(0, -1), state.items);
      return { ...next, start: request.start + 1 - request.prefix.length, items };
    }
    case 'expirePreview':
      return state.pendingPreview === data ? { ...state, pendingPreview: null } : state;
    case 'status': {
      // 正在加载历史且还没收到条目时，不要让单独的 status 事件先清掉 loading，等 reset 触发的新快照把状态和条目一起换掉
      const keepLoading = state.status?.loading && !data?.loading && data?.phase !== 'detached' && !state.items.length;
      const status = keepLoading ? { ...data, loading: true } : data;
      const changed = state.gap && state.gap.request.sessionId !== (data.session_id ?? null);
      const next = { ...state, status, pendingPreview: pendingPreview(state, status) };
      if (state.missingHistory && state.missingHistory.session !== data.session_id) next.missingHistory = null;
      if (state.historyRetry && state.historyRetry.session !== data.session_id) next.historyRetry = null;
      return changed ? { ...next, gap: null } : next;
    }
    case 'fillGap': {
      // 仅用补读填尾部的洞，绝不以它替换已经显示的正文或状态。
      const { request, snapshot } = data;
      if (!state.gap || request !== state.gap.request || request.sessionId !== (snapshot?.status?.session_id ?? null)) return state;
      if (state.itemsSessionId != null && state.itemsSessionId !== request.sessionId) return state;
      const end = state.start + state.items.length;
      const from = snapshot?.start;
      if (!Number.isSafeInteger(from) || from < 0 || from > end || !Array.isArray(snapshot.items)) return state;
      const tail = snapshot.items.slice(end - from);
      for (const [at, item] of state.gap.queued) {
        if (at >= end && at < end + tail.length) tail[at - end] = item;
      }
      return applyEvent(state, 'items', { start: end, items: tail });
    }
    case 'items': {
      const { start, items: incoming } = data;
      if (!Array.isArray(incoming) || !incoming.length || !Number.isSafeInteger(start) || start < 0 || !Number.isSafeInteger(start + incoming.length)) return state;
      if (start > state.start + state.items.length) {
        // 先到的 3–5 不应被放进 0–2；同一缺口只补读一次，重复更新同一下标只保留最新值。
        const request = state.gap?.request ?? { sessionId: state.status?.session_id ?? null };
        const queued = new Map(state.gap?.queued);
        for (let i = 0; i < incoming.length; i++) {
          const at = start + i;
          if (queued.size >= MAX_GAP_ITEMS && !queued.has(at)) {
            // 优先保留离可见尾部最近的片段，以便前缀到达时尽可能向前推进。
            const farthest = Math.max(...queued.keys());
            if (at >= farthest) break;
            queued.delete(farthest);
          }
          queued.set(at, incoming[i]);
        }
        return { ...state, gap: { request, queued } };
      }
      const items = state.items.slice();
      incoming.forEach((item, i) => {
        const p = start + i - state.start;
        if (p >= 0) items[p] = item;
      });
      let gap = state.gap;
      if (gap) {
        const queued = new Map(gap.queued);
        for (const at of queued.keys()) if (at < state.start + items.length) queued.delete(at);
        while (queued.has(state.start + items.length)) {
          const at = state.start + items.length;
          items.push(queued.get(at));
          queued.delete(at);
        }
        gap = queued.size ? { ...gap, queued } : null;
      }
      // 只在条目真正可见时交接，包括刚刚补齐缺口的片段。
      const arrived = state.pendingPreview && items.slice(state.items.length).some((item) =>
        ['user', 'turn', 'interrupt', 'error'].includes(item.k) ||
        (item.k === 'assistant' && item.blocks?.some((b) => b.t === 'text' && b.text)));
      const hold = state.pendingPreview && !arrived && previewVisible(items, state.pendingPreview);
      return { ...state, gap, items, pendingPreview: hold ? state.pendingPreview : null, total: Math.max(state.total, state.start + items.length), itemsSessionId: state.status?.session_id ?? state.itemsSessionId ?? null };
    }
    case 'older': {
      // 往上翻取到的更早的条目
      const older = data.items;
      if (!Array.isArray(older) || !older.length) return state;
      if (data.request && (data.request.token !== state.pageToken || data.request.before !== state.start ||
          data.request.session !== state.status?.session_id)) return state;
      const start = data.start ?? state.start - older.length;
      if (!Number.isSafeInteger(start) || start < 0 || start + older.length !== state.start) return state;
      return { ...state, missingHistory: null, historyRetry:null, items: [...older, ...state.items], start };
    }
    default:
      return state;
  }
}

/** tool_use_id → tool_result 条目 */
export function resultsById(items) {
  const m = new Map();
  for (const i of items) if (i.k === 'tool_result') m.set(i.tool_use_id, i);
  return m;
}

/** 列表里出现过的 tool_use id（对应的结果画在卡片里，不单独显示） */
export function toolUseIds(items) {
  const s = new Set();
  for (const i of items) if (i.k === 'assistant') for (const b of i.blocks ?? []) if (b.t === 'tool_use') s.add(b.id);
  return s;
}

const short = (s, n = 120) => {
  const one = String(s ?? '').replace(/\s+/g, ' ').trim();
  return one.length > n ? `${one.slice(0, n - 1)}…` : one;
};
const tail = (p) => String(p ?? '').split(/[\\/]/).filter(Boolean).slice(-2).join('/');

/** 卡片标题后面那一小段：挑最能说明这次调用的参数。认不出的工具取第一个字符串参数。 */
export function toolSummary(name, input = {}) {
  const i = input ?? {};
  switch (name) {
    case 'Bash':
      // Claude 自己写的一句说明比命令好读；没有说明时显示命令
      return short(i.description || i.command);
    case 'Read':
    case 'Edit':
    case 'MultiEdit':
    case 'Write':
    case 'NotebookEdit':
      return tail(i.file_path ?? i.notebook_path);
    case 'Grep':
      return short(`${i.pattern ?? ''}${i.path ? ` · ${tail(i.path)}` : ''}`);
    case 'Glob':
      return short(i.pattern);
    case 'WebFetch':
      return short(i.url);
    case 'WebSearch':
      return short(i.query);
    case 'ImageGen':
      return short(i.prompt);
    case 'Task':
    case 'Agent':
      return short(i.description ?? i.prompt);
    case 'TodoWrite':
      return `${(i.todos ?? []).filter((x) => x.status === 'completed').length}/${(i.todos ?? []).length}`;
    default: {
      // MCP 等认不出的工具（Artifact、文档、浏览器……）：先挑常见的说明性参数，再取第一个字符串参数
      const key = SUMMARY_KEYS.find((k) => typeof i[k] === 'string' && i[k].trim());
      if (key) return /(^|_)path$/.test(key) ? tail(i[key]) : short(i[key]);
      const first = Object.values(i).find((v) => typeof v === 'string' && v.trim());
      return first ? short(first) : '';
    }
  }
}
const SUMMARY_KEYS = ['file_path', 'path', 'url', 'query', 'command', 'title', 'name', 'description', 'action'];

// ---------------- 工具参数与结果里的富文本 ----------------

/** 整段是 JSON 对象 / 数组时解析出来（MCP 工具的结果常是一整段 JSON），不是就返回 null */
export function parseJson(text) {
  const s = typeof text === 'string' ? text.trim() : '';
  if (!/^[[{]/.test(s) || !/[\]}]$/.test(s)) return null;
  try {
    const v = JSON.parse(s);
    return v && typeof v === 'object' ? v : null;
  } catch {
    return null;
  }
}

/** 文字里的网址拆出来：[{ text }, { text, url }, …]（末尾的标点不算网址） */
export function splitLinks(text) {
  const s = String(text ?? '');
  const out = [];
  let at = 0;
  for (const m of s.matchAll(URL_RE)) {
    // 紧跟在网址后面的中文（“……/abc。完成”）不算网址
    const url = m[0].replace(/[\u3000-\u303f\u4e00-\u9fff\uff00-\uffef].*$/, '').replace(/[.,;:!?]+$/, '');
    if (!url) continue;
    if (m.index > at) out.push({ text: s.slice(at, m.index) });
    out.push({ text: url, url });
    at = m.index + url.length;
  }
  if (at < s.length) out.push({ text: s.slice(at) });
  return out;
}

/**
 * 工具参数的一个值怎么显示：json（对象、数组、整段 JSON 字符串，格式化成多行）、block（多行或很长的文字）、
 * link（网址）、inline（短的文字、数字、开关）。
 */
export function fieldKind(v) {
  if (v && typeof v === 'object') return 'json';
  if (typeof v !== 'string') return 'inline';
  if (parseJson(v)) return 'json';
  if (/^https?:\/\/\S+$/.test(v.trim())) return 'link';
  return v.includes('\n') || v.length > 120 ? 'block' : 'inline';
}

/**
 * 改动的 diff 行：[{ t: '+' | '-' | ' ' | '@', text }]。
 * 优先用 Claude Code 给的 structuredPatch（toolUseResult），没有就用 old_string / new_string 自己算。
 */
export function diffLines(name, input = {}, extra = null) {
  const patch = extra?.structuredPatch;
  if (Array.isArray(patch) && patch.length) {
    const out = [];
    for (const h of patch) {
      out.push({ t: '@', text: `@@ -${h.oldStart},${h.oldLines} +${h.newStart},${h.newLines} @@` });
      // 行号：删掉的行是原文件的行号，其余是改后的行号
      let o = h.oldStart;
      let n = h.newStart;
      for (const l of h.lines ?? []) {
        const c = l[0];
        if (c === '-') out.push({ t: '-', text: l.slice(1), no: o++ });
        else if (c === '+') out.push({ t: '+', text: l.slice(1), no: n++ });
        else {
          out.push({ t: ' ', text: l.slice(1), no: n++ });
          o++;
        }
      }
    }
    return out;
  }
  if (name === 'Edit') return lineDiff(input.old_string ?? '', input.new_string ?? '');
  if (name === 'MultiEdit') return (input.edits ?? []).flatMap((e, n) => [...(n ? [{ t: '@', text: '…' }] : []), ...lineDiff(e.old_string ?? '', e.new_string ?? '')]);
  if (name === 'Write') {
    // 末尾的换行不算一行
    const lines = String(input.content ?? '').split('\n');
    if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop();
    return lines.map((text, i) => ({ t: '+', text, no: i + 1 }));
  }
  return [];
}

/** 行级 diff（最长公共子序列）。太大时不细算，整段删、整段加。 */
export function lineDiff(a, b) {
  const x = String(a).split('\n');
  const y = String(b).split('\n');
  if (x.length * y.length > 250_000) return [...x.map((text) => ({ t: '-', text })), ...y.map((text) => ({ t: '+', text }))];
  const n = x.length;
  const m = y.length;
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) dp[i][j] = x[i] === y[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
  const out = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (x[i] === y[j]) {
      out.push({ t: ' ', text: x[i] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) out.push({ t: '-', text: x[i++] });
    else out.push({ t: '+', text: y[j++] });
  }
  while (i < n) out.push({ t: '-', text: x[i++] });
  while (j < m) out.push({ t: '+', text: y[j++] });
  return out;
}

/** 增删行数 */
export function diffStat(lines) {
  let add = 0;
  let del = 0;
  for (const l of lines) {
    if (l.t === '+') add++;
    else if (l.t === '-') del++;
  }
  return { add, del };
}

/** 当前这一轮最新的一份待办（TodoWrite），这一轮已结束或没有时为 null */
export function latestTodos(items) {
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.k === 'turn' || it.k === 'interrupt') return null;
    if (it.k === 'user' && !it.mid) return null;
    if (it.k !== 'assistant') continue;
    for (let j = (it.blocks ?? []).length - 1; j >= 0; j--) {
      const b = it.blocks[j];
      if (b.t === 'tool_use' && b.name === 'TodoWrite' && Array.isArray(b.input?.todos)) return b.input.todos;
    }
  }
  return null;
}

/**
 * 输入 / 时列出的内置命令。`action`：界面自己处理、不送进 Claude Code 的——
 * `model` 打开模型菜单，`history` 打开“以前的对话”页，`usage` / `tasks` / `config` 打开右侧面板的那一栏。
 * 其余照原样送进去；会打开选择框的（/rewind 之类）由界面显示成弹窗。
 */
export const COMMANDS = [
  ['/compact'],
  ['/clear'],
  ['/new'],
  ['/model', 'model'],
  ['/resume', 'history'],
  ['/rewind'],
  ['/context', 'usage'],
  ['/cost', 'usage'],
  ['/usage', 'usage'],
  ['/status', 'status'],
  ['/tasks', 'tasks'],
  ['/permissions', 'config'],
  ['/mcp', 'config'],
  ['/hooks', 'config'],
  ['/memory', 'config'],
  ['/add-dir', 'config'],
  ['/sandbox', 'config'],
  ['/experimental', 'config'],
  ['/agents', 'subagents'],
  ['/plugin', 'plugins'],
  ['/plugins', 'plugins'],
  ['/skills', 'skills'],
  ['/review'],
  ['/init'],
  ['/doctor'],
  ['/btw', 'btw'],
  ['/side', 'btw'],
  ['/goal'],
  ['/fast'],
  ['/fork'],
  ['/branch'],
  ['/rename', 'rename'],
  ['/diff', 'git'],
  ['/login', 'login'],
  ['/logout', 'login'],
  ['/feedback', 'feedback'],
  ['/bug', 'feedback'],
  ['/archive'],
  ['/delete'],
  ['/stop'],
  ['/release-notes', 'release_notes'],
  ['/upgrade', 'upgrade'],
  ['/privacy-settings', 'privacy'],
  ['/worktree', 'worktree'],
  ['/share', 'share'],
  ['/export', 'outline'],
  ['/planning'],
  ['/grill-me'],
  ['/schedule'],
];

/** Codex（走 app-server）认的内置命令：/compact、/clear 由看看换成对应的请求，其余是界面自己的动作 */
export const CODEX_COMMANDS = [
  '/compact', '/clear', '/new', '/model', '/permissions', '/resume', '/context', '/usage', '/status', '/worktree', '/share', '/review', '/init', '/goal', '/fork', '/fast',
  '/mcp', '/export', '/hooks', '/experimental', '/plugins', '/skills', '/agents', '/rename', '/diff', '/login', '/logout', '/feedback', '/archive', '/delete', '/stop', '/btw', '/side',
];

/** Codex 里意思不一样的命令：/permissions 是换权限（打开权限菜单），不是 Claude 的权限规则 */
export const CODEX_ACTIONS = { '/permissions': 'mode', '/mcp': 'connections', '/hooks': 'advanced', '/experimental': 'advanced' };

/** Codex 里交给看看后端做的（不是界面动作）：/logout 退出账号 */
export const CODEX_PASS = ['/logout'];

/** Antigravity（agy acp）：看看界面处理的命令 + agy 原生斜杠命令（菜单里还会合并 agy 报的命令和技能） */
export const AGY_COMMANDS = [
  '/clear', '/new', '/model', '/resume', '/usage', '/context', '/status', '/mcp', '/plugins', '/agents', '/skills', '/hooks', '/permissions',
  '/diff', '/rename', '/login', '/logout', '/share', '/export', '/compact', '/fast', '/goal', '/planning', '/grill-me', '/schedule', '/tasks', '/add-dir', '/btw', '/side',
];

/** Antigravity 里意思不一样的命令：/permissions 换权限模式，/tasks 打开子代理面板 */
export const AGY_ACTIONS = { '/permissions': 'mode', '/tasks': 'agents' };

/** 只有 Antigravity 有的原生工作流命令：不列给 Claude */
export const AGY_ONLY = ['/planning', '/grill-me', '/schedule'];

/** stream-json 的 Claude Code 里用不了的（`claude -p` 回“isn't available in this environment”）：不列。
 *  要回到前面用编辑重发（铅笔）或检查点 */
export const SDK_UNAVAILABLE = ['/rewind'];

/** 只有 Codex 有的（看看在界面里做）：别的工具不列、不拦 */
export const CODEX_ONLY = ['/worktree', '/archive', '/delete', '/stop', '/experimental', '/side'];

/** 只有 Claude 有的：Codex 不列 */
export const CLAUDE_ONLY = ['/branch', '/sandbox', '/release-notes', '/upgrade', '/privacy-settings', '/bug', '/plugin'];

/** 只和终端外观有关的命令：不在菜单里列出（自己打出来照样送进去） */
export const TERMINAL_ONLY = ['/theme', '/vim', '/terminal-setup', '/statusline', '/ide'];

/** 送出的文字是不是界面自己处理的命令：返回 action，否则 null */
export function slashAction(text, agent) {
  const s = String(text ?? '').trim();
  const cmd = s.split(/\s/)[0].toLowerCase();
  if (agent === 'agy' && cmd === '/swarm') {
    if (/^\/swarm\s+board(?:\s+--channel\s+\S+)?$/i.test(s)) return 'swarm_board';
  }
  // 带参数的照常送（例如 /model sonnet）
  if (s !== cmd) return null;
  if (agent !== 'codex' && CODEX_ONLY.includes(cmd)) return null;
  if (agent !== 'agy' && AGY_ONLY.includes(cmd)) return null;
  if (agent === 'codex' && CODEX_ACTIONS[cmd]) return CODEX_ACTIONS[cmd];
  if (agent === 'codex' && CODEX_PASS.includes(cmd)) return null;
  if (agent === 'agy') {
    if (!AGY_COMMANDS.includes(cmd)) return null;
    if (AGY_ACTIONS[cmd]) return AGY_ACTIONS[cmd];
  }
  return COMMANDS.find(([c]) => c === cmd)?.[1] ?? null;
}

/** Claude Code 启动时的两个确认框（2.1.310）：信任目录、Bypass Permissions 警告，按“是”那一项的文字认 */
export const KNOWN_DIALOGS = { trust: 'Yes, I trust this folder', bypass: 'Yes, I accept' };

/** 是认识的确认框时返回 `{ kind, path }`：`path` 是信任框说明的第一段（目录，窄屏时折成几行） */
export function knownDialog(d) {
  const kind = Object.keys(KNOWN_DIALOGS).find((k) => d?.options?.some((o) => o.label === KNOWN_DIALOGS[k]));
  if (!kind) return null;
  const end = d.body.indexOf('');
  return { kind, path: kind === 'trust' ? d.body.slice(0, end < 0 ? 1 : end).join('') : '' };
}

// Codex 的异步提问没有待审批的请求。将上次用户消息之后的提问放到末尾，
// 即使 Codex 继续跑工具也能回答。用户回复后，历史里的原文照常显示。
export function asyncQuestionCard(items) {
  const messages = [];
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i];
    if (item.k === 'user' || item.k === 'interrupt') break;
    if (item.k === 'assistant' && item.blocks?.length === 1 && item.blocks[0].questions?.length) messages.push(item);
  }
  if (!messages.length) return null;
  messages.reverse();
  const questions = messages.flatMap((m) => m.blocks[0].questions).map((q, i) => ({ ...q, answerKey: String(i) }));
  const hidden = new Set(messages);
  return {
    items: items.filter((item) => !hidden.has(item)),
    pending: { kind: 'question', asyncInput: true, id: messages.map((m) => m.key).join(','), input: { questions } },
  };
}

export function asyncQuestionText(questions, answers) {
  return questions.map((q, i) => `${i + 1}. ${q.question}\n${answers[q.answerKey].join('、')}`).join('\n\n');
}

// Claude 仍收拼好的字符串。额外记录原选项，避免从逗号猜测自由输入的起点。
export function questionReply(questions, picked, { arrays = false } = {}) {
  const answers = [];
  const selected = [];
  (questions ?? []).forEach((q, n) => {
    const p = picked[n] ?? {};
    const labels = [...(p.labels ?? [])];
    // otherOn === false：单选时又点了别的选项，填的字不算
    if (p.other?.trim() && p.otherOn !== false) labels.push(p.other.trim());
    // Claude Code 要逗号连起来的一句；Codex、agy 收数组（选项里带逗号也不会被拆开）
    if (!labels.length) return;
    const key = arrays ? q.answerKey ?? q.question : q.question;
    answers.push([key, arrays ? labels : labels.join(', ')]);
    if (!arrays) selected.push([key, p.labels ?? []]);
  });
  return { answers: Object.fromEntries(answers), ...(!arrays && { answer_labels: Object.fromEntries(selected) }) };
}

export function questionAnswers(questions, picked, options) {
  return questionReply(questions, picked, options).answers;
}

/** 去掉路径末尾的行号（`a.rs:12`、`a.rs:12:3`、`a.rs#L12-L20`）和 `?query`/`#hash`，返回 `{ path, from, to }` */
function splitLocalPathMeta(raw) {
  let s = raw;
  let from = 0;
  let to = 0;
  const hashLine = s.match(/#L(\d+)(?:C\d+)?(?:-L?(\d+)(?:C\d+)?)?$/i);
  if (hashLine) {
    from = Number(hashLine[1]) || 0;
    to = Math.max(from, Number(hashLine[2]) || from);
    s = s.slice(0, hashLine.index);
  }
  s = s.replace(/#.*$/, '').replace(/\?.*$/, '');
  if (!from) {
    // 跳过 Windows 盘符 `C:` 里的冒号
    const colonLine = s.match(/:(\d+)(?::\d+)?(?:-(\d+))?$/);
    if (colonLine && colonLine.index > 1) {
      from = Number(colonLine[1]) || 0;
      to = Math.max(from, Number(colonLine[2]) || from);
      s = s.slice(0, colonLine.index);
    }
  }
  return { path: s, from, to };
}

/** 规范化绝对路径里的 `.` 和 `..`，保留原风格分隔符（Windows 反斜杠 / Unix 正斜杠） */
function normalizeAbsPath(p, sep) {
  const drive = p.match(/^[A-Za-z]:[\\/]/)?.[0] ?? '';
  const prefix = drive ? `${drive[0]}:${sep}` : sep;
  const rest = drive ? p.slice(drive.length) : p.replace(/^\/+/, '');
  const parts = [];
  for (const seg of rest.split(/[\\/]+/)) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (parts.length) parts.pop();
    } else {
      parts.push(seg);
    }
  }
  return prefix + parts.join(sep);
}

/**
 * 回复里指向这台电脑上文件的链接（`[查看会话记录](/Users/a/.codex/sessions/x.jsonl)`、`F:/out/a.pdf`、`file:///…`、`sandbox:/…`，
 * 以及给出 `cwd` 时的相对路径 `./patches/a.patch`、`screenshots/login.png`）：
 * 返回 `{ path, from, to }`（`from`/`to` 为行号，没有时为 0）。不是本地路径（或无 `cwd` 时的相对路径、`~/…`）返回 null。
 */
export function localFileRef(href, cwd = null) {
  let s = String(href ?? '').trim();
  if (!s || s.startsWith('#') || s.startsWith('//')) return null;
  try {
    s = decodeURI(s);
  } catch {
    /* 不是合法的转义，按原样用 */
  }
  s = s.replace(/^file:\/\/(localhost)?/i, '').replace(/^sandbox:(?:\/\/)?/i, '');
  if (/^\/[A-Za-z]:[\\/]/.test(s)) s = s.slice(1);
  const { path, from, to } = splitLocalPathMeta(s);
  if (!path) return null;
  if (/^(\/(?!\/)|[A-Za-z]:[\\/])/.test(path)) {
    const sep = path.includes('\\') && !path.includes('/') ? '\\' : '/';
    return { path: normalizeAbsPath(path, sep), from, to };
  }
  if (/^~([\\/]|$)/.test(path) || /^[a-z][a-z0-9+.-]*:/i.test(path)) return null;
  const base = String(cwd ?? '').trim();
  if (!base || !/^(\/(?!\/)|[A-Za-z]:[\\/])/.test(base)) return null;
  const sep = base.includes('\\') && !base.includes('/') ? '\\' : '/';
  const joined = `${base.replace(/[\\/]+$/, '')}${sep}${path}`;
  return { path: normalizeAbsPath(joined, sep), from, to };
}

/**
 * 回复里指向这台电脑上文件的链接：返回文件的绝对路径（去掉行号和查询串）。不是可同步解析的本地路径时返回 null。
 */
export function localFilePath(href, cwd = null) {
  return localFileRef(href, cwd)?.path ?? null;
}

/**
 * 需要问后端 `/fs/exists` 才能展开的本地路径（`~/…`、`~\…`，或尚无 `cwd` 时的相对路径）：
 * 返回 `{ path, from, to }`；外部网址、纯锚点、绝对路径返回 null。
 */
export function pendingLocalPath(href) {
  let s = String(href ?? '').trim();
  if (!s || s.startsWith('#') || s.startsWith('//')) return null;
  try {
    s = decodeURI(s);
  } catch {
    /* 不是合法的转义，按原样用 */
  }
  const { path, from, to } = splitLocalPathMeta(s);
  if (!path) return null;
  if (/^(\/(?!\/)|[A-Za-z]:[\\/])/.test(path)) return null;
  if (/^[a-z][a-z0-9+.-]*:/i.test(path)) return null;
  return { path, from, to };
}

/** 内容里的文字（工具结果的完整原始记录里取） */
export function contentText(content) {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) return content.filter((b) => b?.type === 'text').map((b) => b.text).join('\n');
  return '';
}

// ---------------- 连续的工具调用合成一组 ----------------

// 两段文字之间连续的工具调用（看文件、搜索、命令、改动、MCP……）合成一组，默认收起，点开看每一次。
// 子代理（有自己的步骤）、待办、提问、计划、生成的图片不合并：它们各自有专门的显示。
const NO_GROUP = new Set(['TodoWrite', 'AskUserQuestion', 'ExitPlanMode', 'ImageGen', 'Task', 'Agent']);
/** 改文件的工具：组的标题上合计增删行数 */
export const EDIT_TOOLS = new Set(['Edit', 'MultiEdit', 'Write', 'NotebookEdit']);

/**
 * 助理写记忆（两种引擎都翻成这个名字）：不进工具组、不收进处理过程，画成一行“记住了：…”。
 * `memory` 工具的 view 只是看，照普通工具算；`memory_save` / `memory_forget` 是旧版的（以前的对话里还有）
 */
export function isMemoryWrite(b) {
  if (/^mcp__looklook_assistant__memory_(save|forget)$/.test(b.name)) return true;
  if (b.name === 'mcp__looklook__team_memory_propose' || b.name === 'team_memory_propose') return true;
  return b.name === 'mcp__looklook_assistant__memory' && b.input?.command !== 'view';
}

/** 工具的类别（合并用）；不合并的返回 null */
export function toolClass(name) {
  return NO_GROUP.has(name) ? null : 'work';
}

/**
 * 把条目展开成要显示的行：assistant 回复拆成文字、思考、工具调用，连续的工具调用合成一组。
 * 结果已经画在工具卡片里的 tool_result（`used` 里有它的调用）不单独成行，也不打断分组。
 * 行：{ k: 'item', item } | { k: 'text' | 'thinking' | 'unknown', block } | { k: 'tool' | 'memory', block } | { k: 'group', cls, calls: [block] }
 */
export function chatRows(items, used = toolUseIds(items)) {
  const rows = [];
  let group = null;
  const flush = () => {
    if (!group) return;
    rows.push(group.calls.length > 1 ? group : { k: 'tool', key: group.calls[0].id, block: group.calls[0] });
    group = null;
  };
  for (const [source, item] of items.entries()) {
    if (item.k === 'tool_result' && used.has(item.tool_use_id)) continue;
    if (item.k !== 'assistant') {
      flush();
      rows.push({ k: 'item', key: item.key, item, source });
      continue;
    }
    (item.blocks ?? []).forEach((b, n) => {
      const key = b.id ?? `${item.key}:${n}`;
      if (b.t === 'tool_use') {
        // 参数被截断的：记下所在的条目，卡片上可以按它取完整参数
        if (b.truncated && !b.item) b.item = item.key;
        if (isMemoryWrite(b)) {
          flush();
          rows.push({ k: 'memory', key, block: b });
          return;
        }
        const cls = toolClass(b.name);
        if (cls && group?.cls === cls) {
          group.calls.push(b);
          return;
        }
        flush();
        if (cls) group = { k: 'group', key: `g:${b.id}`, cls, calls: [b] };
        else rows.push({ k: 'tool', key, block: b });
        return;
      }
      // 空白的思考不打断分组
      if (b.t === 'thinking' && !String(b.text ?? '').trim()) return;
      flush();
      rows.push({ k: b.t === 'text' || b.t === 'thinking' ? b.t : 'unknown', key, block: b, source, ts: item.ts ?? null, ...(item.model && { model: item.model }) });
    });
  }
  flush();
  return rows;
}

/**
 * 每一段回复拆成“处理过程”和“回复”（参照 LiveAgent 的 AssistantWorkTrace）：两条记录之间连续的思考、工具、文字是一段，
 * 结尾连着的文字是回复，前面的都是处理过程。还在跑的那一段（最后一段且 live）全算处理过程，免得中间的说明一会儿进回复一会儿出来。
 * 返回 [{ k: 'row', n } | { k: 'work', key, rows: [n], running, answer, turn }]，n 是 rows 里的下标；没有处理过程的段原样一行一行。
 */
export function workParts(rows, live) {
  const out = [];
  for (let n = 0; n < rows.length; ) {
    // 没配上调用的工具结果也算处理过程
    if (rows[n].k === 'item' && rows[n].item.k !== 'tool_result') {
      out.push({ k: 'row', n: n++ });
      continue;
    }
    const from = n;
    while (n < rows.length && !(rows[n].k === 'item' && rows[n].item.k !== 'tool_result')) n++;
    const running = live && n === rows.length;
    let cut = n;
    if (!running) while (cut > from && rows[cut - 1].k === 'text') cut--;
    if (cut === from) {
      for (let i = from; i < n; i++) out.push({ k: 'row', n: i });
      continue;
    }
    const turn = rows[n]?.item?.k === 'turn' ? rows[n].item : null;
    // 记忆那一行不收进处理过程：放在处理过程后面，收起了也看得到
    const idx = Array.from({ length: cut - from }, (_, i) => from + i);
    const work = idx.filter((i) => rows[i].k !== 'memory');
    if (work.length) out.push({ k: 'work', key: `w:${rows[work[0]].key}`, rows: work, running, answer: cut < n, turn });
    for (const i of idx) if (rows[i].k === 'memory') out.push({ k: 'row', n: i });
    for (let i = cut; i < n; i++) out.push({ k: 'row', n: i });
  }
  return out;
}

/** 一组里每种工具各调用了几次：[[名字, 次数]]，按第一次出现的顺序 */
export function toolCounts(calls) {
  const m = new Map();
  for (const c of calls) m.set(c.name, (m.get(c.name) ?? 0) + 1);
  return [...m];
}

// ---------------- 模型、思考强度、权限模式 ----------------

const cap = (s) => s.charAt(0).toUpperCase() + s.slice(1).toLowerCase();

/** 模型的显示名：`claude-opus-5-5` → `Opus 5.5`，`sonnet[1m]` → `Sonnet 1M`；认不出的原样返回 */
export function modelLabel(model) {
  if (!model) return '';
  const s = String(model).replace(/^claude-/i, '');
  const full = s.match(/^(opus|sonnet|haiku|fable)-(\d+)(?:-(\d{1,2}))?(?:-\d{8})?(\[1m\])?$/i);
  if (full) return `${cap(full[1])} ${full[2]}${full[3] ? `.${full[3]}` : ''}${full[4] ? ' 1M' : ''}`;
  const alias = s.match(/^(opus|sonnet|haiku|fable)(\[1m\])?$/i);
  if (alias) return `${cap(alias[1])}${alias[2] ? ' 1M' : ''}`;
  return s;
}

/** 模型的系列（opus / sonnet / haiku / fable），判断快捷选项里哪个是当前的 */
export function modelFamily(model) {
  return String(model ?? '').match(/opus|sonnet|haiku|fable/i)?.[0].toLowerCase() ?? '';
}

/** 模型 ID 去掉日期和上下文后缀，用来比较：`claude-haiku-4-5-20251001[1m]` → `claude-haiku-4-5` */
export function baseModel(id) {
  const s = String(id ?? '').trim().toLowerCase().split('[')[0];
  return s.replace(/-\d{8}$/, '');
}

const ALIASES = ['opus', 'sonnet', 'haiku', 'fable'];

/** 选项是否就是这个模型（选项值、对应的模型 ID、模型组成员、或者别名对上家族） */
function optionIs(o, model) {
  const m = String(model ?? '').toLowerCase();
  if (!m) return false;
  if (String(o.value ?? '').toLowerCase() === m) return true;
  const members = o.models ?? o.group_models;
  if (Array.isArray(members) && members.some((x) => String(x).toLowerCase() === m || baseModel(x) === baseModel(m))) return true;
  if (ALIASES.includes(m)) return o.value === m || (!o.model && modelFamily(o.value) === m);
  return Boolean(o.model) && baseModel(o.model) === baseModel(m) && o.value !== 'default';
}

/**
 * 把模型选项按 `group` / `group_name` 分组（保持原有先后顺序）。
 * 没有任何项带分组信息时只返回一个未分组的 `{ group: null, groupName: null, options }`。
 */
export function groupModelOptions(options = []) {
  if (!options.some((o) => o?.group_name || o?.group)) return [{ group: null, groupName: null, options }];
  const groups = [];
  const byKey = new Map();
  for (const o of options) {
    const key = o?.group || o?.group_name || '';
    let g = byKey.get(key);
    if (!g) {
      g = { group: o?.group ?? null, groupName: o?.group_name ?? o?.group ?? null, options: [] };
      byKey.set(key, g);
      groups.push(g);
    } else if (!g.groupName && (o?.group_name || o?.group)) {
      g.groupName = o.group_name ?? o.group;
    }
    g.options.push(o);
  }
  return groups;
}

/**
 * 模型按钮和菜单要显示的：
 * - checked：菜单里勾选哪一项的 value；
 * - label：按钮上的名字（最近一条回复实际用的模型；刚在界面上选了、还没有新回复时显示选的）；
 * - pending：选了还没生效；
 * - mismatch：在界面上选的模型和回复实际用的对不上（例如服务商把请求转给了别的模型），值是实际模型的名字。
 * status：对话状态（model、actual_model、model_pending、model_chosen）；options：/chat/models 的选项。
 */
export function modelView(status, options = []) {
  const sel = status?.model ?? null;
  const act = status?.actual_model ?? null;
  const pending = Boolean(status?.model_pending);
  const name = (m) => options.find((o) => o.value !== 'default' && optionIs(o, m))?.label ?? modelLabel(m);
  // 选的那项指向的就是回复用的模型（或者还没有回复）：勾选的那项；否则（在终端里切过）按回复用的模型找
  const selOpt = sel ? options.find((o) => o.value === sel) ?? options.find((o) => optionIs(o, sel)) : null;
  const selIsAct = Boolean(
    selOpt &&
      act &&
      (selOpt.is_group || optionIs(selOpt, act) || (selOpt.model ? baseModel(selOpt.model) === baseModel(act) : modelFamily(selOpt.value) === modelFamily(act))),
  );
  let checked = null;
  if (selOpt && (pending || !act || selIsAct)) checked = selOpt.value;
  else if (act) checked = options.find((o) => optionIs(o, act))?.value ?? null;
  const label =
    selOpt?.is_group && checked === selOpt.value
      ? selOpt.label
      : pending || !act
        ? sel === 'default'
          ? options.find((o) => o.value === 'default')?.description || 'Default'
          : sel
            ? name(sel)
            : ''
        : name(act);
  let mismatch = null;
  if (status?.model_chosen && !pending && sel && act && sel !== 'default') {
    const o = options.find((x) => x.value === sel);
    // 选的是模型组（实际由服务端在组内路由）：不算模型不匹配
    if (!o?.is_group) {
      const want = o?.model || sel;
      const inGroup = Boolean(o && optionIs(o, act));
      const same = inGroup || (ALIASES.includes(want.toLowerCase()) ? modelFamily(act) === want.toLowerCase() : baseModel(want) === baseModel(act));
      if (!same) mismatch = name(act);
    }
  }
  return { checked, label, pending, mismatch };
}

/** token 数的简短写法：`950`、`12.3k`、`1.2M` */
export function tokens(n) {
  const v = Number(n) || 0;
  if (v < 1000) return String(v);
  if (v < 1e6) return `${(v / 1000).toFixed(v < 1e4 ? 1 : 0)}k`;
  return `${(v / 1e6).toFixed(1)}M`;
}

export const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];
// 切换后状态可能先于模型菜单到达。agy 只用选中项自己的强度，避免借用旧模型。
export function effortOption(agent, options, checked, selected) {
  if (agent === 'agy' && selected) return options.find((o) => o.value === selected);
  return options.find((o) => o.value === checked) ?? options.find((o) => o.default || o.value === 'default');
}

/** Codex 模型目录里没写强度时的几档 */
export const CODEX_EFFORTS = ['low', 'medium', 'high', 'xhigh'];
/**
 * 这个模型能选的思考强度（没有就返回 []，界面就不显示强度）。
 * 目录里写了就用它；没写时：第三方接口的模型不知道就不给选，Haiku 没有强度档，
 * Claude 主力模型用通用五档（目录常缺这一项），Codex 用它常见的四档。
 */
export function effortsFor(agent, option) {
  if (option?.efforts?.length) return option.efforts;
  if (option?.section === 'provider') return [];
  if (/haiku/i.test(option?.model || option?.value || '')) return [];
  if (agent === 'codex') return CODEX_EFFORTS;
  if (agent === 'claude') return EFFORTS;
  return [];
}

/**
 * 要显示的思考强度：会话里设过（或 Codex 报了）就是它；没有时用当前模型的默认强度，标成默认。
 * 返回 `{ value, isDefault }`，都不知道时 value 为 null。
 */
export function effortShown(status, option, setting = null) {
  if (status?.effort) return { value: status.effort, isDefault: false };
  // Claude Code：settings 里存的 effortLevel 盖过模型自带的默认
  const d = setting ?? option?.default_effort ?? null;
  return { value: d, isDefault: Boolean(d) };
}
/** Shift+Tab 能轮换到的权限模式（自动模式、全部权限要启动时开启才有） */
export const MODE_CHOICES = ['default', 'acceptEdits', 'plan', 'auto', 'bypassPermissions'];
/** Codex 的权限（和 TUI 的 `/permissions` 一样三档），Shift+Tab 在这三个里轮换 */
export const CODEX_MODE_CHOICES = ['readOnly', 'workspaceWrite', 'fullAccess'];
// 助理派出去的 Codex 会话用的两档（codex_chat.rs 的 ASK_COMMANDS、FULL_GUARDED）：在菜单里列在三档后面，Shift+Tab 不轮换到
export const CODEX_DISPATCH_MODES = ['askCommands', 'fullGuarded'];

/** 光标前面正在打的 `@…`：{ start, q }，start 是 `@` 的位置；不在打就是 null。`@` 要在开头或空白后面（邮箱里的 @ 不算） */
export function mentionAt(text, caret) {
  const m = /(^|\s)@(?:"([^"\r\n]*)|([^\s@"]*))$/.exec(text.slice(0, caret));
  return m ? { start: m.index + m[1].length, q: m[2] ?? m[3] } : null;
}

// 只有明确指定主目录或绝对路径时才离开项目搜索。保留 ~/，由目标电脑解析。
export function mentionPath(q) {
  if (!q || !/^(?:~(?:$|[\\/])|\/|[a-z]:[\\/])/i.test(q)) return null;
  const path = q === '~' ? '~/' : q.replaceAll('\\', '/');
  const split = path.lastIndexOf('/') + 1;
  return { dir: path.slice(0, split), term: path.slice(split).toLowerCase() };
}

export function directoryMentions(list, { dir, term }) {
  // /fs/list 对不存在的目录会返回上级内容，不能用它拼接路径。
  if (!list || list.denied || list.exists === false) return [];
  const hits = [];
  for (const { name, is_dir } of list.entries ?? []) {
    const index = name.toLowerCase().indexOf(term);
    if (index < 0 || /["\r\n]/.test(name)) continue;
    hits.push({ path: dir + name + (is_dir ? '/' : ''), dir: is_dir, prefix: index === 0 });
  }
  // 接口已按目录优先、名称升序排列，同一组内保留原顺序。
  return hits.sort((a, b) => b.prefix - a.prefix).slice(0, 30);
}

/**
 * 选中一项：把 `@q` 换成 `@路径`（Claude Code 和 Codex 都按这个认文件；有空格时加引号）。
 * 选的是目录时不加空格，可以接着往下找。返回 { text, caret }
 */
export function insertMention(text, start, caret, path) {
  const quoted = /[\s@]/.test(path);
  const dir = path.endsWith('/');
  const ref = `@${quoted ? `"${path}"` : path}${dir ? '' : ' '}`;
  const before = text.slice(0, start) + ref;
  const closing = text.startsWith('@"', start) && text[caret] === '"';
  return { text: before + text.slice(caret + (closing ? 1 : 0)), caret: before.length - (dir && quoted ? 1 : 0) };
}

/**
 * 中文可以紧接触发符。英文标识符、路径、环境变量和价格不自动弹出。
 * 兼容非 Codex 工具的句中 / 搜索。选中后只移除搜索片段。
 */
export function skillAt(text, caret, agent = 'codex') {
  const m = /(?:^|[\s\p{Script=Han}，。！？、：（“「])([$\/])([\p{L}\p{N}_.:-]*)$/u.exec(text.slice(0, caret));
  if (!m || (m[1] === '$' && /^(?:\d|[A-Z_][A-Z_0-9]+$)/.test(m[2]))) return null;
  const start = caret - m[2].length - 1;
  if (m[1] === '/' && (!start || agent === 'codex')) return null;
  return { start, q: m[2] };
}

export function consumeSkillQuery(text, start, caret) {
  return { text: text.slice(0, start) + text.slice(caret), caret: start };
}

export function skillRefs(text, catalog) {
  if (!catalog?.size) return [];
  const refs = [];
  for (const m of text.matchAll(/(?:^|\s)(\$[\p{L}\p{N}_.:-]+)|^(\/[\p{L}\p{N}_.:-]+)/gu)) {
    const name = (m[1] ?? m[2]).replace(/\.+$/, '');
    if (!catalog.has(name)) continue;
    const start = m.index + m[0].length - (m[1] ?? m[2]).length;
    refs.push({ name, start, end: start + name.length, description: catalog.get(name) });
  }
  return refs;
}

export function removeSkill(text, { start, end }, caret) {
  if (text[end] === ' ') end++;
  return { text: text.slice(0, start) + text.slice(end), caret: caret - Math.max(0, Math.min(end, caret) - start) };
}

/**
 * 在开头的 `/命令`：光标在第一个词里（`/` 开头、后面到光标没有空白，光标后面是结尾或空白）时返回这个词，否则 null。
 * 后面已经有字也能补全（和 TUI 一样），选中后只换掉这个词。
 */
export function slashAt(text, caret) {
  const head = text.slice(0, caret);
  if (!/^\/\S*$/.test(head) || (caret < text.length && !/\s/.test(text[caret]))) return null;
  return head;
}

/** 状态栏上的后台任务个数：{ shell: 1, subagent: 2 } */
export function backgroundCounts(status) {
  const out = {};
  for (const b of status?.background ?? []) out[b.kind] = (out[b.kind] ?? 0) + b.n;
  // 子代理：hooks 记的个数（前台的也算）和状态栏上的（只算后台的）取大的
  const agents = Math.max(out.subagent ?? 0, out.agent ?? 0, status?.agents ?? 0);
  delete out.agent;
  if (agents) out.subagent = agents;
  else delete out.subagent;
  return out;
}

/** 时长的简短写法：`45s`、`3m12s`、`1h05m` */
export function duration(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m${String(s % 60).padStart(2, '0')}s`;
  return `${Math.floor(m / 60)}h${String(m % 60).padStart(2, '0')}m`;
}

const URL_RE = /https?:\/\/[^\s<>"'`()[\]{}，。、；：！？（）【】「」『』《》〈〉〔〕〖〗［］｛｝＜＞“”‘’〝〞＂＇…]+/g;
const IMAGE_RE = /\.(png|jpe?g|gif|webp|bmp|svg)$/i;

/**
 * 对话里用到的资源（Codex 的“资源”栏）：网页链接、联网搜索、看过的图片。最近的在前，同一个只列一次。
 * `turn`：出现在最近一轮（最后一条用户消息之后）时为 true。
 */
export function conversationResources(items) {
  const lastUser = items.map((i) => i.k).lastIndexOf('user');
  const out = [];
  const seen = new Set();
  const add = (kind, value, n, title) => {
    const v = String(value ?? '').trim().replace(/[.,;:!?。，；：！？]+$/, '');
    if (!v || seen.has(`${kind}:${v}`)) return;
    seen.add(`${kind}:${v}`);
    out.push({ kind, value: v, title: title || '', turn: n > lastUser });
  };
  const links = (text, n) => {
    for (const m of String(text ?? '').match(URL_RE) ?? []) add('link', m, n);
  };
  for (let n = items.length - 1; n >= 0; n -= 1) {
    const it = items[n];
    if (it.k === 'tool_result') {
      // 搜索结果是“标题 网址”一行一条
      for (const line of String(it.content ?? '').split('\n')) {
        const m = line.match(URL_RE);
        if (m) add('link', m[0], n, line.replace(m[0], '').trim());
      }
    } else if (it.k === 'assistant') {
      for (const b of [...(it.blocks ?? [])].reverse()) {
        if (b.t === 'text') links(b.text, n);
        else if (b.t === 'tool_use' && b.name === 'WebSearch') add('search', b.input?.query, n);
        else if (b.t === 'tool_use' && b.name === 'Read' && IMAGE_RE.test(b.input?.file_path ?? '')) add('image', b.input.file_path, n);
        else if (b.t === 'tool_use') links(JSON.stringify(b.input ?? {}), n);
      }
    }
  }
  return out;
}

/** 邮箱打码：`jo***@ex***.com`，名字留前两个字、域名留第一段的前两个字和后缀（短的少留一个） */
export function maskEmail(email) {
  const keep = (x) => x.slice(0, Math.min(2, Math.max(1, x.length - 1)));
  const at = email.lastIndexOf('@');
  if (at < 0) return `${keep(email)}***`;
  const domain = email.slice(at + 1);
  const dot = domain.indexOf('.');
  return `${keep(email.slice(0, at))}***@${keep(dot < 0 ? domain : domain.slice(0, dot))}***${dot < 0 ? '' : domain.slice(dot)}`;
}

/** 文本里出现的邮箱都打码（组织名常是 `xx@xx.com's Organization`） */
export function maskEmails(text) {
  return String(text).replace(/[^\s@'"<>()]+@[^\s@'"<>()]+/g, (m) => maskEmail(m));
}

// agy 的 invoke_subagent 只确认后台启动。回执正文、主会话结束都不能证明子任务完成。
export function toolState(block, result, live, agentId) {
  if (!result) return live ? 'run' : 'idle';
  if (result.is_error) return 'err';
  return agentId === 'agy' && block.name === 'Agent' ? 'launched' : 'ok';
}

// A rejected read is not proof that the worker is still starting.
export function agentReadDelay(error, attempt, live) {
  if (attempt > 4 || error?.status === 401 || error?.status === 403) return null;
  if ((live && error?.status === 404) || error?.status >= 500 || ['CLIENT_UNREACHABLE', 'NETWORK', 'TIMEOUT'].includes(error?.code)) {
    return 1500 * 2 ** (attempt - 1);
  }
  return null;
}

const agentStates = { run: 'running', idle: 'ended', err: 'failed', launched: 'launched', ok: 'done' };

/**
 * 对话里派出的子代理（Agent / Task 工具调用），从已经载入的条目里找，先派的在前。
 * 同一个子代理（Codex 的子会话 id）再次交回答复会另起一张卡片：合成一个，状态按最后一张。
 * state：running（还没交回结果、这一轮还在跑）、launched（仅确认启动）、done、failed、ended（没结果、已经不跑了）。
 * Claude 后台运行的子代理一启动就有结果，这里看不出是不是还在跑，以服务端的任务列表为准（/chat/tasks）。
 */
export function conversationAgents(items, live, agentId) {
  const results = resultsById(items);
  const out = new Map();
  for (const it of items) {
    if (it.k !== 'assistant') continue;
    for (const b of it.blocks ?? []) {
      if (b.t !== 'tool_use' || (b.name !== 'Agent' && b.name !== 'Task')) continue;
      const input = b.input ?? {};
      const r = results.get(b.id);
      const id = r?.extra?.agentId ?? input.agent_thread_id ?? null;
      const key = id ?? b.id;
      const prev = out.get(key);
      out.delete(key);
      out.set(key, {
        id,
        tool_use_id: prev?.tool_use_id ?? b.id,
        description: input.description ?? prev?.description ?? '',
        type: input.subagent_type ?? prev?.type ?? null,
        model: input.model ?? prev?.model ?? null,
        effort: input.effort ?? input.reasoning_effort ?? input.thought_level ?? prev?.effort ?? null,
        prompt: input.prompt ?? prev?.prompt ?? null,
        background: input.run_in_background === true || Boolean(r?.extra?.backgroundTaskId),
        started: prev?.started ?? it.ts ?? null,
        receipt: r?.content ?? null,
        runs: (prev?.runs ?? 0) + 1,
        state: agentStates[toolState(b, r, live, agentId)],
      });
    }
  }
  return [...out.values()];
}

// ---------------- 划词评论、文件附件（docs/CHAT_UX_2026-11-06.md §1 §2） ----------------

/** 一次最多带几个附件、单个文件多大 */
export const ATTACH_MAX = 10;
export const ATTACH_FILE_MAX = 100 * 1024 * 1024;
/** 引用的一段最多这么多字（多了截断） */
export const QUOTE_MAX = 2000;
const ATTACH_LINE = /^\[Attached file: (.+)\]$/;

/** 引用 + 评论 → `> 引用` 若干行，下面一行评论；多段之间空一行 */
export function quoteText(quotes, sourceQuotes) {
  let line = 0;
  return (quotes ?? [])
    .map(({ quote, note, alignment }) => {
      const source = sourceQuotes && alignment?.source;
      let q = String(source || quote || '').trim();
      if (q.length > QUOTE_MAX) q = `${q.slice(0, QUOTE_MAX)}…`;
      const lines = q.split('\n').map((l) => (l.trim() ? `> ${l}` : '>'));
      const n = String(note ?? '').trim();
      if (source) sourceQuotes.push([line, lines.length]);
      line += lines.length + (n ? n.split('\n').length : 0) + 1;
      return n ? `${lines.join('\n')}\n${n}` : lines.join('\n');
    })
    .join('\n\n');
}

/** 发出去的正文：引用在前，用户写的在中间，附件（非图片文件）一行一个在最后 */
export function composeMessage(text, quotes = [], files = [], sourceQuotes) {
  const parts = [quoteText(quotes, sourceQuotes), String(text ?? '').trim()].filter(Boolean);
  const att = files.map((p) => `[Attached file: ${p}]`).join('\n');
  if (att) parts.push(att);
  return parts.join('\n\n');
}

/** 附件目录里的文件名去掉上传时加的时间前缀（`20261106-101530-a.pdf` → `a.pdf`） */
export function attachName(path) {
  const name = String(path ?? '').split(/[\\/]/).pop();
  return name.replace(/^\d{8}-\d{6}-/, '') || name;
}

/**
 * 用户消息拆开显示：末尾的附件行收成文件列表，`> ` 开头的连续几行是引用。
 * 返回 `{ parts: [{ k: 'quote' | 'text', text }], files: [路径] }`。
 */
export function parseUserText(text) {
  const lines = String(text ?? '').split('\n');
  const files = [];
  let end = lines.length;
  while (end > 0) {
    const l = lines[end - 1].trim();
    const m = ATTACH_LINE.exec(l);
    if (m) files.unshift(m[1]);
    else if (l) break;
    end -= 1;
  }
  // 没有附件行时，末尾的空行照原样留着
  const body = files.length ? lines.slice(0, end) : lines;
  const parts = [];
  for (const l of body) {
    const quote = l === '>' || l.startsWith('> ');
    const k = quote ? 'quote' : 'text';
    const s = quote ? l.replace(/^> ?/, '') : l;
    const last = parts[parts.length - 1];
    if (last && last.k === k) last.text += `\n${s}`;
    else parts.push({ k, text: s });
  }
  // 引用和后面的评论之间不留空行；文字段去掉首尾空行
  return { parts: parts.map((p) => (p.k === 'text' ? { ...p, text: p.text.replace(/^\n+|\n+$/g, '') } : p)).filter((p) => p.k === 'quote' || p.text), files };
}

/**
 * 上下文用了多少：对话框的小圆环和用量面板共用这一个算法。自己设了自动压缩点（Claude：settings.json 的 autoCompactWindow、
 * /autocompact、模型设置；Codex：model_auto_compact_token_limit）且开着压缩时，按离压缩还有多远算（和 Claude Code 终端里的
 * “离自动压缩还剩”一致）；没设就按整个窗口。`total` 为 0 = 窗口还不知道（Codex 第一轮之前、第三方模型目录里没有），不瞎按 20 万算。
 */
export function contextGauge(used, win, compact) {
  const window = win || 0;
  const at = compact?.enabled && compact.at ? Math.min(compact.at, window || compact.at) : null;
  const total = at || window;
  const p = total ? Math.min(1, (used || 0) / total) : 0;
  return { used: used || 0, window, at, total, p, pct: Math.round(p * 100), level: p > 0.85 ? 'high' : p > 0.6 ? 'mid' : 'low' };
}

/**
 * 额度用完提示框里要显示的重置时间（ISO 字符串或 Unix 毫秒）：
 * 1. 对话模式后端已经拿到确切的重置时间（`resetAt`，来自 rate_limit_event / 报错原文 / 用量接口）直接用它；
 * 2. 没有 `resetAt` 但有 `resumeAt`（旧版客户端或重启恢复的旧记录）：若某个窗口的重置时间与 `resumeAt` 接近（5 分钟内）就用该窗口，否则直接用 `resumeAt`；
 * 3. TUI 模式只有用量缓存（`limits = { five_hour, seven_day }`）：
 *    - 有用满（>= 100%）的窗口时取最晚的那个（5 小时和 7 天都满时必须按 7 天算）；
 *    - 缓存略旧、都没到 100% 但 7 天已接近用满（>= 95% 且高于 5 小时）时取 7 天；
 *    - 其余回退到 5 小时（不拿没满的 7 天兜底：5 小时刚重置完时接口里没有它的时间，避免显示成几天后）。
 */
export function limitResetAt({ limits, resetAt, resumeAt } = {}) {
  if (resetAt > 0) return resetAt;
  const { five_hour: five, seven_day: week } = limits ?? {};
  const wins = [five, week].filter((w) => w?.resets_at && Number.isFinite(parseInstant(w.resets_at)));
  if (resumeAt > 0) {
    const near = wins.find((w) => Math.abs(parseInstant(w.resets_at) - resumeAt) <= 5 * 60_000);
    return near ? near.resets_at : resumeAt;
  }
  const full = wins.filter((w) => w.used >= 100);
  if (full.length > 0) {
    return full.reduce((a, b) => (parseInstant(b.resets_at) > parseInstant(a.resets_at) ? b : a)).resets_at;
  }
  if (week?.resets_at && week.used >= 95 && week.used > (five?.used ?? -1)) {
    return week.resets_at;
  }
  return five?.resets_at ?? null;
}

// ---------------- 上下文视图（反应堆，docs/CHAT_REACTOR_2026-12-08.md） ----------------

const CJK_RE = /[⺀-鿿가-힯豈-﫿＀-￯]/g;
/** 粗估一段文字的 token 数：中日韩字符按一个算，其余四个字符算一个 */
export function estTokens(text) {
  const s = typeof text === 'string' ? text : text == null ? '' : JSON.stringify(text);
  if (!s) return 0;
  const cjk = s.match(CJK_RE)?.length ?? 0;
  return Math.ceil(cjk + (s.length - cjk) / 4);
}

/** 工具 → 上下文里的类别（和对话里工具的种类色一致） */
const CTX_TOOL_CATS = { Bash: 'run', BashOutput: 'run', KillShell: 'run', Read: 'read', Edit: 'edit', MultiEdit: 'edit', Write: 'edit', NotebookEdit: 'edit', Grep: 'search', Glob: 'search', WebFetch: 'web', WebSearch: 'web', Task: 'agent', Agent: 'agent', TodoWrite: 'todo', ImageGen: 'image' };
export const ctxToolCat = (name) => CTX_TOOL_CATS[name] ?? (String(name ?? '').startsWith('mcp__') ? 'mcp' : 'other');
/** 一张图片大约占多少 token（各家都在 1~2k 左右，不细算） */
const IMAGE_TOKENS = 1500;

/**
 * 当前上下文里的各段：只算最后一次压缩之后的（压缩分隔线之后，摘要算一段）。
 * 每段 { key, id, cat, tok, name?, run? }：key 是 chatRows 的行 key（对话里定位、展开用），id 在环上唯一；
 * 一组工具调用每次调用一段、共用组的 key。tok 是按文字长度估的，界面上要按真实总数缩放（fitSegments）。
 */
export function contextSegments(items) {
  let from = 0;
  items.forEach((it, i) => {
    if (it.k === 'divider') from = i + 1;
  });
  const tail = from ? items.slice(from) : items;
  const results = resultsById(tail);
  const segs = [];
  const call = (key, b) => {
    const r = results.get(b.id);
    segs.push({ key, id: b.id, cat: ctxToolCat(b.name), tok: 20 + estTokens(b.input ?? {}) + estTokens(r?.content) + (r?.images ?? 0) * IMAGE_TOKENS, name: b.name, input: b.input, run: !r });
  };
  for (const r of chatRows(tail, toolUseIds(tail))) {
    if (r.k === 'text' || r.k === 'thinking') {
      const tok = estTokens(r.block.text);
      if (tok) segs.push({ key: r.key, id: r.key, cat: r.k === 'text' ? 'text' : 'think', tok });
    } else if (r.k === 'tool' || r.k === 'memory') call(r.key, r.block);
    else if (r.k === 'group') for (const b of r.calls) call(r.key, b);
    else if (r.k === 'item') {
      const it = r.item;
      const [cat, tok] =
        it.k === 'user' ? ['user', estTokens(it.text) + (it.images ?? 0) * IMAGE_TOKENS]
        : it.k === 'summary' ? ['compact', estTokens(it.text)]
        : it.k === 'tool_result' ? ['other', estTokens(it.content)]
        : it.k === 'command' ? ['cmd', estTokens(it.text)]
        : [null, 0];
      if (tok) segs.push({ key: r.key, id: r.key, cat, tok });
    }
  }
  return { segs, compacted: from > 0 };
}

/**
 * 按真实的上下文用量（`used`，工具自己报的）缩放各段：估的比真实少，差额算“系统提示、工具定义、记忆等”（base）；
 * 估多了（参数、输出被截断前后不一致）就按比例缩到真实用量的 92%，留一点给 base。不知道真实用量时原样返回。
 */
export function fitSegments(segs, used) {
  const sum = segs.reduce((n, s) => n + s.tok, 0);
  if (!used) return { segs, base: 0, total: sum };
  if (sum <= used) return { segs, base: used - sum, total: used };
  const k = (used * 0.92) / sum;
  return { segs: segs.map((s) => ({ ...s, tok: Math.round(s.tok * k) })), base: Math.round(used * 0.08), total: used };
}

/** 各类别合计，从大到小：[[cat, tok]]；base 算作 'base' */
export function segmentCats(segs, base = 0) {
  const m = new Map();
  if (base) m.set('base', base);
  for (const s of segs) m.set(s.cat, (m.get(s.cat) ?? 0) + s.tok);
  return [...m].sort((a, b) => b[1] - a[1]);
}

/**
 * 计算输入框上方弹出层（模型、权限、历史等）的定位和最大高度，避免长文本把输入框撑高后弹出层顶出 `.chat-view` 或视口被裁掉。
 * - 默认贴着 `.chat-composer` 上沿（`bottom: undefined`，走 CSS 的 `calc(100% + 6px)`），高度不超过上沿到可见顶部之间的空间；
 * - 若输入框被长文本撑得很高、上沿空间不足 `minAbove`（默认 220px），且底部工具栏上方空间更大，则改贴工具栏上沿（盖住多行文本区），
 *   同样把高度限制在可见顶部以内。
 */
export function popoverLayout({
  viewTop = 0,
  viewportTop = 0,
  viewportHeight = 700,
  composerTop,
  composerBottom,
  toolsTop = null,
  gap = 6,
  margin = 8,
  maxCap = 560,
  minAbove = 220,
}) {
  const topEdge = Math.max(viewTop, viewportTop) + margin;
  const baseMax = Math.min(Math.floor(viewportHeight * 0.7), maxCap);
  const roomAboveComposer = Math.floor(composerTop - gap - topEdge);
  const hasTools = typeof toolsTop === 'number' && Number.isFinite(toolsTop);
  const roomAboveTools = hasTools ? Math.floor(toolsTop - gap - topEdge) : roomAboveComposer;

  if (roomAboveComposer >= minAbove || roomAboveTools <= roomAboveComposer) {
    return {
      bottom: undefined,
      maxHeight: Math.max(0, Math.min(baseMax, roomAboveComposer)),
    };
  }
  return {
    bottom: Math.max(0, Math.round(composerBottom - toolsTop + gap)),
    maxHeight: Math.max(0, Math.min(baseMax, roomAboveTools)),
  };
}


export function agyMedia(agent, name) {
  return agent === 'agy' && /\.(?:mp3|wav|ogg|opus|flac|m4a|aac|mp4|m4v|webm|mov|avi|pdf)$/i.test(name || '');
}

export function attachmentLimit(agent, file) {
  return agent === 'agy' && (file.type?.startsWith('image/') || agyMedia(agent, file.name)) ? 20 * 1024 * 1024 : ATTACH_FILE_MAX;
}

export function newSubmitId() {
  return globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

/** A local click and a matching engine receipt are both required. Neither
 * historical interrupt items nor /interrupt's 204 are sufficient alone. */
export function continueState(stop, { scope, status, connected, lastUser, lastInterrupt, draft }) {
  if (!stop || !connected || stop.scope !== scope || !stop.turn || !status?.session_id ||
      status.error || status.pending || status.dialog || status.limit || status.loading || status.retry ||
      status.codex_quota || status.agy_quota || status.queued?.length || status.later?.length ||
      lastUser !== stop.user) return 'clear';
  if (status.phase === 'running' && status.stop_turn === stop.turn) return 'stopping';
  if (status.phase !== 'idle' || status.stopped_turn !== stop.turn) return 'clear';
  if (!stop.ack) return 'stopping';
  // Claude can return a generic execution error while being interrupted.
  // Only its newly appended explicit interruption confirms the cancellation.
  if (status.agent === 'claude' && (!status.caps?.sdk || !lastInterrupt || lastInterrupt === stop.interrupt)) return 'wait';
  return draft ? 'draft' : 'ready';
}

// Codex 命令审批可能只允许本次放行。缺省时沿用旧协议，不把策略修改当成普通允许。
export function commandChoices(agentId, pending) {
  const choices = agentId === 'codex' && pending.tool === 'Bash' ? pending.input?.availableDecisions : null;
  const offered = (choice) => !Array.isArray(choices) || choices.includes(choice);
  return {
    allow: offered('accept'),
    session: offered('acceptForSession'),
    deny: offered('decline'),
    stop: Array.isArray(choices) && choices.includes('cancel'),
  };
}

// 同名保留服务端排在前面的来源。先按名字，再按说明，最后才截断。
export function commandMatches(items, word, preferSkills = false) {
  const q = word.slice(1).toLowerCase();
  const seen = new Set();
  const groups = [[], [], [], [], []];
  for (const item of items ?? []) {
    if (!item.name?.startsWith(word[0]) || seen.has(item.name)) continue;
    seen.add(item.name);
    const name = item.name.slice(1).toLowerCase();
    if (!q && preferSkills && item.source?.endsWith('_skill')) groups[0].push(item);
    else if (name === q) groups[0].push(item);
    else if (name.startsWith(q)) groups[1].push(item);
    else if (name.includes(q)) groups[2].push(item);
    else if (name.replace(/[-_.:]/g, '').includes(q)) groups[3].push(item);
    else if (item.source && item.description?.toLowerCase().includes(q)) groups[4].push(item);
  }
  return groups.flat().slice(0, 40);
}

export function assistTrigger(text, at, ch) {
  if (ch === '/') {
    const rest = text.trimStart();
    const existing = /^\/\S*/.exec(rest)?.[0];
    if (existing) return { text: rest, caret: existing.length };
    return { text: rest ? '/ ' + rest : '/', caret: 1 };
  }
  const current = ch === '$' ? skillAt(text, at) : mentionAt(text, at);
  if (current) return { text, caret: at };
  const pad = at && !/\s/.test(text[at - 1]) ? ' ' : '';
  const gap = at < text.length && !/\s/.test(text[at]) ? ' ' : '';
  return { text: text.slice(0, at) + pad + ch + gap + text.slice(at), caret: at + pad.length + 1 };
}

// 只有非 Git 目录才在原地新建。工作树创建失败时保留错误，避免切到意外的目录。
export async function sendCodexNew(api, id, clientId, options) {
  const base = `/instances/${id}/chat`;
  try {
    return await api.post(`${base}/worktree`, { mode: 'new' }, options);
  } catch (e) {
    if (e?.code !== 'CODEX_WORKTREE_NO_REPO') throw e;
    return api.post(`${base}/input`, { text: '/new', images: [], client_id: clientId }, options);
  }
}

// Only resume a turn that stopped for this provider's quota. The server
// rechecks the Codex quota marker under its switch lock before sending.
export function quotaInterrupted(agent, status) {
  if (status?.phase !== 'idle') return false;
  if (agent === 'codex') return Boolean(status.codex_quota);
  if (agent === 'agy') return Boolean(status.agy_quota);
  return agent === 'claude' && Boolean(status.limit?.resume_at || status.limit?.waiting ||
    ['rate_limit', 'quota_expired'].includes(status.error));
}
