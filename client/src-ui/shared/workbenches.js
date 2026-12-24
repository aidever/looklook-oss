// 工作台 API 与 SEP-1865 双模式沙箱安全原语（纯函数可单测）。

const SANDBOX_CSP =
  "default-src 'none'; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; style-src 'unsafe-inline'; img-src data: blob:; script-src 'unsafe-inline'";

/**
 * 判定 SEP-1865 沙箱模式：
 * - Mode A（cross_origin_proxy）：仅当显式配置了与宿主严格不同源的 sandboxOrigin 时启用；
 * - Mode B（opaque_srcdoc）：单端口/局域网/单域名场景，强制降级为无 allow-same-origin 的 srcdoc 沙箱。
 */
export function resolveSandboxMode({ hostOrigin, sandboxOrigin }) {
  if (sandboxOrigin) {
    try {
      const s = new URL(sandboxOrigin);
      const h = new URL(hostOrigin);
      if (s.origin !== h.origin && s.origin !== 'null') {
        return {
          mode: 'cross_origin_proxy',
          sandboxAttr: 'allow-scripts allow-same-origin',
          origin: s.origin,
        };
      }
    } catch {
      // 非法 URL 一律回落到安全 opaque_srcdoc
    }
  }
  return {
    mode: 'opaque_srcdoc',
    sandboxAttr: 'allow-scripts',
    origin: 'null',
  };
}

/**
 * 为单层 srcdoc 沙箱在 <head> 首位前置不可覆盖 CSP，并剥离原有危险 meta refresh/csp、<base> 与注释绕过。
 * 浏览器环境优先使用 DOMParser 做真 DOM 净化（免疫正则与 <script> 内伪标签绕过）；Node 单测环境使用加固回退。
 */
export function buildHardenedSrcdoc(rawHtml) {
  const input = String(rawHtml ?? '');
  if (typeof DOMParser !== 'undefined') {
    try {
      const parser = new DOMParser();
      const doc = parser.parseFromString(input, 'text/html');
      doc.querySelectorAll('base').forEach((el) => el.remove());
      doc.querySelectorAll('meta[http-equiv]').forEach((el) => {
        const eq = (el.getAttribute('http-equiv') || '').trim().toLowerCase();
        if (
          eq === 'refresh' ||
          eq === 'content-security-policy' ||
          eq === 'content-security-policy-report-only'
        ) {
          el.remove();
        }
      });
      const head = doc.head || doc.createElement('head');
      if (!doc.head && doc.documentElement) {
        doc.documentElement.insertBefore(head, doc.documentElement.firstChild);
      }
      const meta = doc.createElement('meta');
      meta.setAttribute('http-equiv', 'Content-Security-Policy');
      meta.setAttribute('content', SANDBOX_CSP);
      head.insertBefore(meta, head.firstChild);
      return `<!doctype html>${doc.documentElement.outerHTML}`;
    } catch {
      // 解析失败时走下方加固回退
    }
  }

  const withoutComments = input.replace(/<!--[\s\S]*?-->/g, '');
  const withoutBase = withoutComments.replace(/<base\b[^>]*>/gi, '');
  const stripped = withoutBase.replace(
    /<meta\b[^>]*http-equiv\s*=\s*(?:"\s*(?:refresh|content-security-policy(?:-report-only)?)\s*"|'\s*(?:refresh|content-security-policy(?:-report-only)?)\s*'|(?:refresh|content-security-policy(?:-report-only)?)\b)[^>]*>/gi,
    ''
  );
  const metaTag = `<meta http-equiv="Content-Security-Policy" content="${SANDBOX_CSP}">`;
  const headMatch = /<head(?:\s[^>]*)?>/i.exec(stripped);
  const scriptOrBodyMatch = /<(?:script|style|textarea|title|body)\b/i.exec(stripped);
  if (headMatch && (!scriptOrBodyMatch || headMatch.index < scriptOrBodyMatch.index)) {
    const idx = headMatch.index + headMatch[0].length;
    return `${stripped.slice(0, idx)}\n${metaTag}${stripped.slice(idx)}`;
  }
  return `<!doctype html><html><head><meta charset="utf-8">${metaTag}</head><body>${stripped}</body></html>`;
}

/**
 * 校验沙箱 postMessage 来源：严禁仅凭 event.origin === 'null' 或空 nonce 放行，
 * 必须同时匹配 iframe.contentWindow、严格 origin 与非空握手 nonce。
 */
export function isValidSandboxMessage({ event, expectedWindow, expectedNonce, expectedOrigin }) {
  if (!event || !expectedWindow || event.source !== expectedWindow) return false;
  if (!expectedNonce || typeof expectedNonce !== 'string') return false;
  if (expectedOrigin === 'null') {
    if (event.origin !== 'null') return false;
  } else if (expectedOrigin) {
    if (event.origin !== expectedOrigin) return false;
  } else {
    return false;
  }
  if (!event.data || typeof event.data !== 'object') return false;
  if (event.data.nonce !== expectedNonce) return false;
  return true;
}

/**
 * 构造 SEP-1865 hostContext（注入 LookLook 设计系统 Token 与移动端安全区）。
 */
export function buildHostContext({ width = 1280, height = 800, locale = 'zh-CN', theme } = {}) {
  const isMobile = width < 900;
  const resolvedTheme =
    theme ||
    (typeof document !== 'undefined' && document.documentElement?.dataset?.theme === 'dark'
      ? 'dark'
      : 'light');
  const isDark = resolvedTheme === 'dark';
  return {
    platform: isMobile ? 'mobile' : 'desktop',
    viewport: { width, height },
    safeAreaInsets: isMobile ? { top: 44, bottom: 34, left: 0, right: 0 } : { top: 0, bottom: 0, left: 0, right: 0 },
    theme: resolvedTheme,
    locale,
    cssVars: isDark
      ? {
          '--bg': '#0f1117',
          '--panel': '#171a23',
          '--panel-2': '#1f2330',
          '--text': '#eef0f6',
          '--muted': '#9aa2b4',
          '--line': '#2a2f3d',
          '--brand': '#7c74ff',
          '--brand-soft': 'rgba(124, 116, 255, 0.16)',
          '--ok': '#27c46b',
          '--warn': '#e0a23b',
          '--danger': '#f0546b',
        }
      : {
          '--bg': '#f7f8fc',
          '--panel': '#ffffff',
          '--panel-2': '#f0f2f7',
          '--text': '#12141c',
          '--muted': '#5e6678',
          '--line': '#e2e5ee',
          '--brand': '#4f46e5',
          '--brand-soft': '#eef0ff',
          '--ok': '#12a150',
          '--warn': '#b7791f',
          '--danger': '#d9364f',
        },
  };
}

async function reqJson(url, opts = {}) {
  const { headers, ...rest } = opts;
  const res = await fetch(url, {
    ...rest,
    headers: {
      'Content-Type': 'application/json',
      'X-Looklook-Client': '1',
      ...(headers || {}),
    },
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(data.message || `HTTP ${res.status}`);
    err.status = res.status;
    err.code = data.code;
    err.data = data;
    throw err;
  }
  return data;
}

export const workbenchApi = {
  list: () => reqJson('/api/workbenches'),
  caps: () => reqJson('/api/workbenches/caps'),
  listRuns: (limit = 30) => reqJson(`/api/workflows/runs?limit=${limit}`),
  getRun: (id) => reqJson(`/api/workflows/runs/${encodeURIComponent(id)}`),
  createRun: ({ package_id, project_dir, inputs }) =>
    reqJson('/api/workflows/runs', {
      method: 'POST',
      body: JSON.stringify({ package_id, project_dir, inputs }),
    }),
  approve: (runId, { approval_id, decision }) =>
    reqJson(`/api/workflows/runs/${encodeURIComponent(runId)}/approve`, {
      method: 'POST',
      body: JSON.stringify({ approval_id, decision }),
    }),
  cancel: (runId) =>
    reqJson(`/api/workflows/runs/${encodeURIComponent(runId)}/cancel`, { method: 'POST' }),
  reconcileNode: (runId, nodeId, action) =>
    reqJson(`/api/workflows/runs/${encodeURIComponent(runId)}/nodes/${encodeURIComponent(nodeId)}/reconcile`, {
      method: 'POST',
      body: JSON.stringify({ action }),
    }),
  completeNode: (runId, nodeId, { ok = true, output = null, error_message = null } = {}) =>
    reqJson(`/api/workflows/runs/${encodeURIComponent(runId)}/nodes/${encodeURIComponent(nodeId)}/complete`, {
      method: 'POST',
      body: JSON.stringify({ ok, output, error_message }),
    }),
  snapshotStaging: (id) =>
    reqJson(`/api/workbenches/staging/${encodeURIComponent(id)}/snapshot`, { method: 'POST' }),
  activateStaging: (id, expected_sha256) =>
    reqJson(`/api/workbenches/staging/${encodeURIComponent(id)}/activate`, {
      method: 'POST',
      body: JSON.stringify({ expected_sha256 }),
    }),
  mcpAppRpc: (packageId, method, params = {}) =>
    reqJson(`/api/mcp-apps/${encodeURIComponent(packageId)}/rpc`, {
      method: 'POST',
      headers: { 'X-Workbench-Pkg': packageId },
      body: JSON.stringify({ method, params }),
    }),
  getPublicRun: (token) => reqJson(`/s/run/${encodeURIComponent(token)}`),
};
