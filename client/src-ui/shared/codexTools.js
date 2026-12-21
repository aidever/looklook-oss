// Suggestions only open a search. An assistant message must never supply a URL
// to authorize, a plugin to install without review, or a command to send.
export function toolSuggestion(items) {
  let reply = '';
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.k === 'user' || it.k === 'interrupt') return null;
    if (it.k !== 'assistant') continue;
    for (const b of (it.blocks ?? []).slice().reverse()) {
      if (b.t === 'text' && !reply) reply = b.text ?? '';
      if (b.t === 'tool_use' && /(?:^|__)request_plugin_install$/.test(b.name)) {
        const id = b.input?.tool_id;
        return { tab: 'market', query: typeof id === 'string' ? id.split('@')[0].slice(0, 80) : '' };
      }
    }
    if (!reply) continue;
    if (/(?:需要|请|尚未|未能|无法|先).{0,20}(?:登录|授权|连接).{0,25}(?:MCP|服务)|(?:MCP|服务).{0,25}(?:未连接|授权过期|需要登录)|MCP.{0,30}(?:sign in|authenticat|disconnected)/i.test(reply)) {
      return { tab: 'connections', query: '' };
    }
    const plugin = reply.match(/(?:安装|启用)\s*[`*「“]*([a-z][\w.-]{1,55})[`*」”]*\s*(?:插件|plugin)|(?:install|enable)\s+(?:the\s+)?[`*]*([a-z][\w.-]{1,55})[`*]*\s+plugin/i);
    if (plugin) return { tab: /启用|enable/i.test(plugin[0]) ? 'plugins' : 'market', query: plugin[1] || plugin[2] };
    if (/(?:需要|请|先|未|没有|无法).{0,15}(?:安装插件|插件市场)|plugin (?:is not installed|installation required)/i.test(reply)) return { tab: 'market', query: '' };
    return null;
  }
  return null;
}

export function withInstructions(body, rules, heading) {
  if (!rules?.trim() || /^[!/]/.test(body.trimStart())) return body;
  return [body, heading + '\n' + rules.trim()].filter(Boolean).join('\n\n');
}

export function authLink(raw) {
  try {
    const url = new URL(raw);
    if (url.protocol === 'https:' && !url.username && !url.password) return url.href;
  } catch { /* No navigable install URL. */ }
  return null;
}

export function needsLogin(m) {
  return m.auth === 'notLoggedIn' || m.status === 'authenticationRequired';
}

export function filteredTools(items, query) {
  const q = query.trim().toLowerCase();
  return q ? items.filter(x => [x.name, x.id, x.description, x.market, ...(x.tool_names ?? [])]
    .some(v => v?.toLowerCase().includes(q))) : items;
}
