// 统一对外分享基址（Origin）纯逻辑：供会话分享与文档分享共用。
// 严格过滤回环（127.0.0.1 / localhost）与个人平台中转域名，并支持共享电脑接入地址兜底。

const STORAGE_KEY = 'll.share.origin.v1';

/**
 * 判断一个 origin 是否不可用于对外分享：
 * - 回环 / localhost / .local / 链路本地
 * - 平台远程控制台域名（绑定个人看看账户，他人打不开）
 */
export function isUnusableShareOrigin(raw, { platformHost = '' } = {}) {
  try {
    const u = new URL(String(raw || '').trim());
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return true;
    const host = u.hostname.replace(/^\[|\]$/g, '').toLowerCase();
    if (!host || host === 'localhost' || host.endsWith('.localhost') || host.endsWith('.local')) return true;
    if (host === '::1' || host === '0.0.0.0' || host === '::') return true;
    if (/^127\./.test(host) || /^169\.254\./.test(host) || /^fe80:/i.test(host)) return true;
    // 平台远程域名（例如 u.r1.looklook.dev 或当前 rtcMode 的平台域名）
    if (platformHost && host === platformHost.toLowerCase()) return true;
    if (/\.r\d+\.looklook\.dev$/i.test(host) || host === 'looklook.dev' || host === 'app.looklook.dev') return true;
    return false;
  } catch {
    return true;
  }
}

export function normalizeShareOrigin(raw) {
  try {
    const u = new URL(String(raw || '').trim());
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return null;
    return u.origin;
  } catch {
    return null;
  }
}

/**
 * 合并目标机返回的候选基址与共享电脑接入地址（兜底），去重并过滤不可用地址。
 * @param {Array<{origin: string, kind: string, public?: boolean}>} serverOrigins 目标机 `/api/share/origins` 返回列表
 * @param {{ sharedUrl?: string|null, browserOrigin?: string|null, rtcMode?: boolean, platformHost?: string }} opts
 */
export function mergeShareOrigins(serverOrigins = [], opts = {}) {
  const { sharedUrl = null, browserOrigin = null, rtcMode = false, platformHost = '' } = opts;
  const seen = new Set();
  const out = [];

  const push = (raw, kind, isPublic) => {
    const origin = normalizeShareOrigin(raw);
    if (!origin || isUnusableShareOrigin(origin, { platformHost })) return;
    if (seen.has(origin)) return;
    seen.add(origin);
    out.push({ origin, kind, public: Boolean(isPublic) });
  };

  for (const item of Array.isArray(serverOrigins) ? serverOrigins : []) {
    if (!item?.origin) continue;
    push(item.origin, item.kind || 'custom', item.public);
  }

  // 共享电脑：若目标机未返回该接入地址，则补充作为兜底候选（至少宿主机已验证该地址可达）
  if (sharedUrl) {
    const isHttps = /^https:\/\//i.test(sharedUrl.trim());
    push(sharedUrl, 'shared_url', isHttps);
  }

  // 非远程中转模式且非共享电脑时，若当前浏览器本身就是通过公网/局域网有效地址打开且列表未含它，补充到末尾
  if (!rtcMode && !sharedUrl && browserOrigin) {
    const isHttps = /^https:\/\//i.test(browserOrigin.trim());
    push(browserOrigin, isHttps ? 'custom_https' : 'lan', isHttps);
  }

  return out;
}

export function readSavedOrigin(deviceKey) {
  try {
    const map = JSON.parse(localStorage.getItem(STORAGE_KEY) || '{}');
    return typeof map?.[deviceKey] === 'string' ? map[deviceKey] : '';
  } catch {
    return '';
  }
}

export function saveOriginChoice(deviceKey, origin) {
  try {
    const map = JSON.parse(localStorage.getItem(STORAGE_KEY) || '{}');
    map[deviceKey] = origin;
    localStorage.setItem(STORAGE_KEY, JSON.stringify(map));
  } catch {
    // 无痕模式等忽略
  }
}

export function buildShareUrl(origin, path) {
  if (!origin) return '';
  const base = String(origin).replace(/\/+$/, '');
  const p = String(path || '').startsWith('/') ? path : `/${path}`;
  return `${base}${p}`;
}
