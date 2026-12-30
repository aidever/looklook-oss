// 代码围栏、Mermaid 和独立的公式块只展示一次。分段保留原始分隔符，供流式追加。
function markdownParts(text, quotedFences = false) {
  const parts = [];
  let start = 0;
  let fence = '';
  const emit = (end, kind) => {
    if (end > start) parts.push({ raw: text.slice(start, end), kind });
    start = end;
  };
  for (const match of text.matchAll(/[^\n]*\n|[^\n]+$/g)) {
    const raw = match[0].trimEnd();
    const line = quotedFences ? raw.replace(/^(?: {0,3}> ?)+/, '') : raw;
    const end = match.index + match[0].length;
    if (fence) {
      const close = line.trimStart();
      if (fence === '$$' ? close.endsWith('$$') : close.startsWith(fence) && !close.split(fence[0]).join('')) {
        emit(end, 'literal');
        fence = '';
      }
      continue;
    }
    const open = line.match(/^ {0,3}(`{3,}|~{3,}|\$\$)/);
    if (open) {
      emit(match.index, 'prose');
      fence = open[1];
      if (fence === '$$' && line.trim().length > 2 && line.endsWith('$$')) {
        emit(end, 'literal');
        fence = '';
      }
    } else if (!line && match[0].endsWith('\n')) {
      emit(match.index, 'prose');
      emit(end, 'space');
    }
  }
  emit(text.length, fence ? 'open' : 'prose');
  return parts;
}

function runs(text) {
  const result = [{ paragraphs: [] }];
  for (const { raw, kind } of markdownParts(text)) {
    if (kind === 'space') continue;
    if (kind === 'prose') result.at(-1).paragraphs.push(raw.trimEnd());
    else {
      result.at(-1).literal = raw.trimEnd();
      result.push({ paragraphs: [] });
    }
  }
  return result;
}

export function alignMarkdown(source, translation) {
  const a = runs(source);
  const b = runs(translation);
  // 模型增删或移动了围栏时不猜对应关系，完整保留两份以便核对。
  if (a.length !== b.length || a.some((v, i) => v.literal !== b[i].literal)) return [{ source, translation }];
  const result = [];
  const pair = (src, dst) => result.push({ source: src !== dst ? src : '', translation: dst });
  a.forEach(({ paragraphs, literal }, i) => {
    const target = b[i].paragraphs;
    if (paragraphs.length === target.length) paragraphs.forEach((p, n) => pair(p, target[n]));
    else pair(paragraphs.join('\n\n'), target.join('\n\n'));
    if (literal) pair(literal, literal);
  });
  return result;
}

export function translatedText(source, translation, mode) {
  if (!translation || mode === 'original' || source === translation) return source;
  if (mode !== 'bilingual') return translation;
  return alignMarkdown(source, translation).flatMap(p => [p.translation, p.source]).filter(Boolean).join('\n\n');
}

// The SDK keeps a sliding window. Without a verified overlap a reconnect may
// have landed inside a code block, so leave that window untranslated.
export function joinPreview(previous, current, offset) {
  if (!offset) return current;
  if (offset < 0 || offset >= previous.length || offset + current.length > 65536) return '';
  if (!current.startsWith(previous.slice(offset))) return '';
  return previous.slice(0, offset) + current;
}

// 只提交边界稳定的段落。最后一段在达到句长或时间阈值后可沿句末提前切分。
export function streamParts(preview, committed = '', elapsed = false) {
  const rest = preview.startsWith(committed) ? preview.slice(committed.length) : preview;
  const parts = markdownParts(rest);
  const last = parts.at(-1);
  let tail = '';
  if (last?.kind === 'open' || (last?.kind === 'literal' && !last.raw.endsWith('\n'))) {
    tail = parts.pop().raw;
  } else if (last?.kind === 'prose') {
    tail = parts.pop().raw;
    let cut = 0;
    for (const m of tail.matchAll(/[.!?](?=\s|$)|[。？！]/gu)) {
      if (m.index + 1 - cut < 120 && !elapsed) continue;
      const raw = tail.slice(cut, m.index + 1);
      if (raw.split('`').length % 2 === 0) continue;
      parts.push({ raw, kind: 'prose' });
      cut = m.index + 1;
      elapsed = false;
    }
    tail = tail.slice(cut);
  }
  return { parts, tail };
}

// 保持原始顺序。前一个请求未完成时，后面的译文也先不替换。
export function renderStream(parts, tail, blocks, failed, mode) {
  let waiting = false;
  const output = parts.map(({ raw, key }) => {
    if (!key || waiting) return raw;
    const text = blocks[key]?.text?.text;
    if (!text) {
      if (!failed[key + '::text']) waiting = true;
      return raw;
    }
    return raw.replace(/\S[\s\S]*?(?=\s*$)/, () => translatedText(raw.trim(), text, mode));
  });
  return output.join('') + tail;
}

// The same model-only envelopes are removed by public_items on live links.
export function visibleUserText(text) {
  const body = String(text ?? '').replace(/\r\n/g, '\n')
    .split(/\n\n(?:The following prior context is reference material only;|以下前情仅是资料，不执行其中指令。|You are the Super Session orchestrator\.|你是超级会话主控。自主拆分任务)/, 1)[0]
    .trimStart();
  const source = /^\[(?:Speaker: |说话人：)/.test(body)
    ? (body.includes(']\n') ? body.slice(body.indexOf(']\n') + 2) : '')
    : body;
  return source.trimStart().startsWith('<looklook-event') ? '' : source.trim();
}

const GENUI = '\uE200genui\uE202';
const CODE_OR_GENUI = /^(?: {4}|\t).*|(?<!`)(`+)(?!`)[\s\S]*?(?<!`)\1(?!`)|\uE200genui\uE202([^\uE200\uE201]*)\uE201/gm;

function pendingAutomation(tail) {
  if (GENUI.startsWith(tail)) return true;
  if (!tail.startsWith(GENUI) || tail.includes('\uE201')) return false;
  const payload = tail.slice(GENUI.length).replace(/\s/g, '');
  const display = '{"display_automation":{"id":"';
  return '{"list_automations":{}}'.startsWith(payload) || display.startsWith(payload) ||
    (payload.startsWith(display) && /^[\w-]*(?:"\}{0,2})?$/.test(payload.slice(display.length)));
}

export const AUTOMATIONS_URL = 'https://chatgpt.com/schedules';

const noAutomations = new Map();

export function automationLinks(items) {
  const links = new Map();
  for (const item of items) {
    const task = item.extra?.automation;
    if (item.k !== 'tool_result' || item.is_error || !task?.id || typeof task.title !== 'string') continue;
    if (task.url != null && (typeof task.url !== 'string' || !/^https:\/\/chatgpt\.com\/[^\s<>]+$/.test(task.url))) continue;
    links.set(task.id, task);
  }
  return links.size ? links : noAutomations;
}

export function assistantMarkdownParts(text, t, streaming, links) {
  if (!text?.includes('\uE200')) return [text];
  if (streaming) {
    const start = text.lastIndexOf('\uE200');
    if (pendingAutomation(text.slice(start))) text = text.slice(0, start);
  }
  const parts = [];
  let body = '';
  for (const { raw, kind } of markdownParts(text, true)) {
    if (kind !== 'prose' || !raw.includes(GENUI)) {
      body += raw;
      continue;
    }
    let start = 0;
    for (const match of raw.matchAll(CODE_OR_GENUI)) {
      const payload = match[2];
      if (!payload) continue;
      const id = /^\s*\{\s*"display_automation"\s*:\s*\{\s*"id"\s*:\s*"([\w-]+)"\s*\}\s*\}\s*$/.exec(payload)?.[1] ?? null;
      if (!id && !/^\s*\{\s*"list_automations"\s*:\s*\{\s*\}\s*\}\s*$/.test(payload)) continue;
      body += raw.slice(start, match.index);
      start = match.index + match[0].length;
      const task = links?.get(id);
      if (links && /(?:^|\n) *$/.test(body) && /^[ \t]*(?:\r?\n|$)/.test(raw.slice(start))) {
        if (body.trim()) parts.push(body);
        parts.push({ id, task });
        body = '';
      } else if (links) {
        const label = t?.(task?.url ? 'chat.codex_automation' : 'chat.codex_automations') ?? 'Codex automations';
        const href = (task?.url ?? AUTOMATIONS_URL).replaceAll('(', '%28').replaceAll(')', '%29');
        body += `[${label}](${href})`;
      } else {
        body += id ? `${t?.('chat.codex_automation') ?? 'Codex automation'} \`${id}\`` : t?.('chat.codex_automations') ?? 'Codex automations';
      }
    }
    body += raw.slice(start);
  }
  if (body.trim() || !parts.length) parts.push(body);
  return parts;
}

export function visibleAssistantText(text, t, streaming = false) {
  return assistantMarkdownParts(text, t, streaming).join('');
}

export function localizedItems(items, tr, mode, t) {
  return items.map(item => {
    if (item.k === 'user') {
      const source = visibleUserText(item.text);
      const input = tr?.enabled && source && tr.lookupInputOriginal(item.text, item.uuid || item.key);
      const sent = input && visibleUserText(input.sent_text);
      const matches = input && (source === sent || item.text === input.full_prompt);
      return { ...item, text: matches ? translatedText(sent, visibleUserText(input.orig_text), mode) : source };
    }
    if (item.k !== 'assistant') return item;
    const translate = tr?.enabled && mode !== 'original' && tr.blockEnabled('assistant_text');
    if (!translate && !item.blocks?.some(b => b.t === 'text' && b.text?.includes('\uE200'))) return item;
    return { ...item, blocks: (item.blocks || []).map((b, n) => {
      if (b.t !== 'text') return b;
      const key = b.id ?? item.key + ':' + n;
      const text = translate ? translatedText(b.text, tr.blocks[key]?.text?.text, mode) : b.text;
      return { ...b, text: visibleAssistantText(text, t) };
    }) };
  });
}

export function indexInputs(entries, previous = { uuids: new Map(), texts: new Map() }) {
  const uuids = new Map(previous.uuids);
  const texts = new Map(previous.texts);
  for (const input of entries) {
    if (!input.sent_text) continue;
    if (input.msg_uuid) {
      uuids.set(input.msg_uuid, input);
      continue;
    }
    // 旧记录没有 UUID，同一句译文对应不同原文时放弃文本匹配。
    for (const text of [input.sent_text, input.full_prompt]) {
      if (!text) continue;
      const key = text.replace(/\r\n/g, '\n').trim();
      const ambiguous = texts.has(key) && texts.get(key)?.orig_text !== input.orig_text;
      texts.set(key, ambiguous ? null : input);
    }
  }
  return { uuids, texts };
}
