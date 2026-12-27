import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import { visibleUserText, indexInputs, translatedText, streamParts, renderStream, joinPreview } from './translationView.js';
import { api, deviceApi, terminalDevice } from './api.js';

const modeKey = 'll:translator:view';
const displayModes = ['translated', 'bilingual'];

export function publishMode(mode) {
  try { localStorage.setItem(modeKey, mode); } catch {}
  window.dispatchEvent(new CustomEvent(modeKey, { detail: mode }));
}

export function useDisplayMode(fallback) {
  const [override, setOverride] = useState(() => {
    try {
      const mode = localStorage.getItem(modeKey);
      return displayModes.includes(mode) ? mode : null;
    } catch { return null; }
  });
  useEffect(() => {
    const sync = e => {
      if (e.type === 'storage' && e.key !== modeKey) return;
      const mode = e.type === 'storage' ? e.newValue : e.detail;
      setOverride(displayModes.includes(mode) ? mode : null);
    };
    window.addEventListener(modeKey, sync);
    window.addEventListener('storage', sync);
    return () => {
      window.removeEventListener(modeKey, sync);
      window.removeEventListener('storage', sync);
    };
  }, []);
  return override || (fallback === 'bilingual' ? fallback : 'translated');
}

export const TranslatorCtx = createContext(null);

export function useTranslator() {
  return useContext(TranslatorCtx);
}

/** 简单稳定的 FNV-1a 内容签名，用于前端去重（后端以 SHA-256 落盘） */
export function textSig(s) {
  let h = 2166136261;
  const str = String(s || '');
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return `${str.length}:${(h >>> 0).toString(36)}`;
}

// A pending ID is only unique until the client restarts. Separate requests
// by content and verify the exact input before rendering even on a hash hit.
export function translationKey(key, text) {
  return String(key).startsWith('pending:') ? key + ':' + textSig(String(text ?? '').trim()) : key;
}

export function matchingTranslation(blocks, key, field, text) {
  const entry = blocks?.[key]?.[field];
  if (String(key).startsWith('pending:') && entry?.source !== String(text ?? '').trim()) return null;
  return entry;
}

/** 判断字符串是否包含大量中文（若已是中文则无需再向中文翻译） */
export function isMostlyChinese(s) {
  const str = String(s || '').trim();
  if (!str) return true;
  let han = 0;
  let latin = 0;
  for (let i = 0; i < str.length; i++) {
    const code = str.charCodeAt(i);
    if (code >= 0x4e00 && code <= 0x9fff) han++;
    else if ((code >= 0x41 && code <= 0x5a) || (code >= 0x61 && code <= 0x7a)) latin++;
  }
  return han >= 4 && han >= latin;
}

/** 统一短语言标识（如 zh-CN -> ZH-CN，en -> EN） */
export function shortLangTag(code, fallback = 'EN') {
  const raw = String(code || '').trim();
  if (!raw) return fallback;
  return raw.toUpperCase();
}

export const MAX_BLOCK_ITEM_BYTES = 32 * 1024;
export const MAX_BLOCK_BATCH_BYTES = 256 * 1024;

/** 计算字符串的 UTF-8 字节长度 */
export function utf8Bytes(s) {
  return new TextEncoder().encode(String(s || '')).length;
}

/** 剥离共享大脑 [Speaker: ...] 头或超级会话尾注，还原纯用户发送文本 */
export const stripInputWrappers = visibleUserText;

/** 按单条 32 KiB、单批 256 KiB 且最多 16 条拆批，避免单条超长拖垮整批 */
export function splitTranslatorBatches(
  entries,
  maxItems = 16,
  maxItemBytes = MAX_BLOCK_ITEM_BYTES,
  maxBatchBytes = MAX_BLOCK_BATCH_BYTES,
) {
  const batches = [];
  const oversized = [];
  let cur = [];
  let curBytes = 0;
  for (const item of entries) {
    const bytes = utf8Bytes(item?.text);
    if (bytes > maxItemBytes) {
      oversized.push(item);
      continue;
    }
    if (cur.length > 0 && (cur.length >= maxItems || curBytes + bytes > maxBatchBytes)) {
      batches.push(cur);
      cur = [];
      curBytes = 0;
    }
    cur.push(item);
    curBytes += bytes;
  }
  if (cur.length > 0) batches.push(cur);
  return { batches, oversized };
}

export const translatorApi = {
  getConfig: () => api.get('/translator/config'),
  saveConfig: (config, apiKey) =>
    api.put('/translator/config', apiKey === undefined ? { config } : { config, api_key: apiKey }),
  testConnection: (config, apiKey) =>
    api.post('/translator/test', {
      ...(config ? { config } : {}),
      ...(apiKey !== undefined ? { api_key: apiKey } : {}),
    }),
  oauthStart: () => api.post('/translator/oauth/start', {}),
  oauthStatus: () => api.get('/translator/oauth/status'),
  oauthCallback: (callbackUrl) => api.post('/translator/oauth/callback', { callback_url: callbackUrl }),
  oauthLogout: () => api.post('/translator/oauth/logout', {}),
  getOrigin: (sessionId, uuid) => deviceApi(terminalDevice(sessionId)).get(`/translator/session/${encodeURIComponent(sessionId)}?origin=${encodeURIComponent(uuid)}`),
  getSession: (sessionId, compact = false) => deviceApi(terminalDevice(sessionId)).get(`/translator/session/${encodeURIComponent(sessionId)}${compact ? "?compact=true" : ""}`),
  setSessionLang: (sessionId, lang) =>
    deviceApi(terminalDevice(sessionId)).put(`/translator/session/${encodeURIComponent(sessionId)}/lang`, { lang }),
  translateBlocks: (sessionId, items, dstLang) =>
    deviceApi(terminalDevice(sessionId)).post('/translator/blocks', {
      session_id: sessionId,
      items,
      ...(dstLang ? { dst_lang: dstLang } : {}),
    }),
};

/**
 * 会话级翻译官 Hook（仅在 Claude 会话激活）：
 * - 加载服务端已缓存的输出块译文与出站用户输入原文
 * - 使用 sessionGenRef 隔离跨会话并发请求，防止切会话时脏数据串台
 * - 提供 `requestBlock(key, field, text, domain, force)`：250ms 批量防抖 + 幂等去重（不依赖 blocks state）
 * - 提供 `lookupInputOriginal(sentText)`：还原用户气泡与编辑框中的中文原文
 * - 提供 `displayMode`（translated / bilingual）会话内即时切换，并正确继承服务端默认模式
 */
export function useSessionTranslator(sessionId, isClaude, compact = false, { active = true, online = true } = {}) {
  const [state, setState] = useState(null);
  const [blocks, setBlocks] = useState({});
  const [inputs, setInputs] = useState(() => indexInputs([]));
  const displayMode = useDisplayMode(state?.display_mode);
  const [pendingKeys, setPendingKeys] = useState(() => new Set());
  const [failedKeys, setFailedKeys] = useState({});
  const [dismissedDrift, setDismissedDrift] = useState(() => {
    try {
      return sessionId ? sessionStorage.getItem(`ll:tr:drift:${sessionId}`) || null : null;
    } catch {
      return null;
    }
  });

  const queueRef = useRef(new Map());
  const requestedRef = useRef(new Set());
  const blocksRef = useRef({});
  const timerRef = useRef(null);
  const mountedRef = useRef(true);
  const sessionGenRef = useRef(0);
  const refreshId = useRef(0);
  const retryTimerRef = useRef(null);
  const retryAttemptRef = useRef(0);
  const loadedRef = useRef(false);

  blocksRef.current = blocks;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      sessionGenRef.current += 1;
      if (timerRef.current) {
        clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      if (retryTimerRef.current) {
        clearTimeout(retryTimerRef.current);
        retryTimerRef.current = null;
      }
    };
  }, []);

  const refresh = useCallback(async (uuid = null) => {
    const requestId = uuid ? refreshId.current : ++refreshId.current;
    const gen = sessionGenRef.current;
    if (!sessionId || !isClaude) {
      setState(null);
      loadedRef.current = false;
      return;
    }
    try {
      const s = uuid ? await translatorApi.getOrigin(sessionId, uuid) : await translatorApi.getSession(sessionId, compact);
      if (!mountedRef.current || gen !== sessionGenRef.current) return;
      if (requestId !== refreshId.current) return;
      if (s?.inputs) setInputs(prev => indexInputs(Object.values(s.inputs), prev));
      if (uuid) return;
      loadedRef.current = true;
      retryAttemptRef.current = 0;
      if (retryTimerRef.current) {
        clearTimeout(retryTimerRef.current);
        retryTimerRef.current = null;
      }
      setState(s);
      blocksRef.current = s?.blocks ?? {};
      setBlocks(blocksRef.current);
    } catch {
      if (uuid || !mountedRef.current || gen !== sessionGenRef.current || requestId !== refreshId.current) return;
      if (!retryTimerRef.current) {
        const delay = Math.min(15000, 1000 * (2 ** Math.min(retryAttemptRef.current, 4)));
        retryAttemptRef.current += 1;
        retryTimerRef.current = setTimeout(() => {
          retryTimerRef.current = null;
          if (mountedRef.current && gen === sessionGenRef.current && !loadedRef.current) {
            refresh();
          }
        }, delay);
      }
    }
  }, [sessionId, isClaude, compact]);

  useEffect(() => {
    sessionGenRef.current += 1;
    loadedRef.current = false;
    retryAttemptRef.current = 0;
    if (retryTimerRef.current) {
      clearTimeout(retryTimerRef.current);
      retryTimerRef.current = null;
    }
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    requestedRef.current.clear();
    queueRef.current.clear();
    blocksRef.current = {};
    setState(null);
    setBlocks({});
    setInputs(indexInputs([]));
    setPendingKeys(new Set());
    setFailedKeys({});
    try {
      setDismissedDrift(sessionId ? sessionStorage.getItem(`ll:tr:drift:${sessionId}`) || null : null);
    } catch {
      setDismissedDrift(null);
    }
    refresh();
  }, [sessionId, isClaude, refresh]);

  const prevWakeRef = useRef({ active, online });
  useEffect(() => {
    const prev = prevWakeRef.current;
    prevWakeRef.current = { active, online };
    if (!sessionId || !isClaude) return undefined;
    const woke = (!prev.active && active) || (!prev.online && online);
    if (woke && active && online && !loadedRef.current) {
      retryAttemptRef.current = 0;
      if (retryTimerRef.current) {
        clearTimeout(retryTimerRef.current);
        retryTimerRef.current = null;
      }
      refresh();
    }
    const onOnline = () => {
      if (!loadedRef.current) {
        retryAttemptRef.current = 0;
        if (retryTimerRef.current) {
          clearTimeout(retryTimerRef.current);
          retryTimerRef.current = null;
        }
        refresh();
      }
    };
    if (typeof window !== 'undefined') {
      window.addEventListener('online', onOnline);
      return () => window.removeEventListener('online', onOnline);
    }
    return undefined;
  }, [sessionId, isClaude, active, online, refresh]);

  const flush = useCallback(async () => {
    timerRef.current = null;
    const gen = sessionGenRef.current;
    if (!sessionId || !isClaude) return;
    const entries = Array.from(queueRef.current.values());
    queueRef.current.clear();
    if (!entries.length) return;

    const { batches, oversized } = splitTranslatorBatches(entries);
    if (oversized.length > 0) {
      setFailedKeys((prev) => {
        const next = { ...prev };
        for (const item of oversized) next[`${item.key}::${item.field}`] = 'item_too_long';
        return next;
      });
    }

    // Split into bounded chunks (<=16 items, <=256 KiB) for fast parallel turnaround
    for (const batch of batches) {
      if (!mountedRef.current || gen !== sessionGenRef.current) return;
      const batchIds = batch.map((b) => `${b.key}::${b.field}`);
      setPendingKeys((prev) => {
        const next = new Set(prev);
        batchIds.forEach((id) => next.add(id));
        return next;
      });
      try {
        const res = await translatorApi.translateBlocks(sessionId, batch);
        if (!mountedRef.current || gen !== sessionGenRef.current) return;
        const list = res?.results ?? [];
        setBlocks((prev) => {
          const next = { ...prev };
          for (const r of list) {
            if (r.text) {
              next[r.key] = {
                ...(next[r.key] || {}),
                [r.field]: {
                  text: r.text,
                  ...(r.key.startsWith('pending:') && {
                    source: batch.find(b => b.key === r.key && b.field === r.field)?.text,
                  }),
                  src_lang: r.src_lang,
                  dst_lang: r.dst_lang,
                  src_hash: r.src_hash,
                },
              };
            }
          }
          blocksRef.current = next;
          return next;
        });
        setFailedKeys((prev) => {
          const next = { ...prev };
          for (const r of list) {
            const fid = `${r.key}::${r.field}`;
            if (r.error) next[fid] = r.error;
            else delete next[fid];
          }
          return next;
        });
      } catch (e) {
        if (!mountedRef.current || gen !== sessionGenRef.current) return;
        setFailedKeys((prev) => {
          const next = { ...prev };
          for (const b of batch) next[`${b.key}::${b.field}`] = e?.message || 'failed';
          return next;
        });
      } finally {
        if (mountedRef.current && gen === sessionGenRef.current) {
          setPendingKeys((prev) => {
            const next = new Set(prev);
            batchIds.forEach((id) => next.delete(id));
            return next;
          });
        }
      }
    }
  }, [sessionId, isClaude]);

  const requestBlock = useCallback(
    (key, field, text, domain, force = false) => {
      if (!state?.enabled || !isClaude || !sessionId) return;
      const trimmed = String(text || '').trim();
      if (!trimmed) return;
      if (!force && !String(key).startsWith('preview:') && state.user_lang?.startsWith('zh') && state.user_lang === (state.pinned_lang || state.current_egress_lang) && isMostlyChinese(trimmed)) return;
      const dedupeKey = `${key}::${field}::${textSig(trimmed)}`;
      if (!force && requestedRef.current.has(dedupeKey)) return;
      if (!force && matchingTranslation(blocksRef.current, key, field, trimmed)?.text) {
        requestedRef.current.add(dedupeKey);
        return;
      }
      requestedRef.current.add(dedupeKey);
      queueRef.current.set(`${key}::${field}`, { key, field, text: trimmed, domain });
      if (!timerRef.current) {
        timerRef.current = setTimeout(flush, 250);
      }
    },
    [state?.enabled, state?.user_lang, state?.pinned_lang, state?.current_egress_lang, isClaude, sessionId, flush],
  );

  const registerSentInput = useCallback((tr) => {
    if (!tr?.sent_text || !tr?.orig_text) return;
    setInputs(prev => indexInputs([tr], prev));
  }, []);

  const lookupInputOriginal = useCallback((sentText, key) => {
    const uuid = key?.split(':')[0];
    if (uuid && inputs.uuids.has(uuid)) return inputs.uuids.get(uuid);
    if (!sentText) return null;
    const norm = sentText.replace(/\r\n/g, '\n').trim();
    return inputs.texts.has(norm) ? inputs.texts.get(norm) : inputs.texts.get(stripInputWrappers(norm));
  }, [inputs]);

  const dismissDrift = useCallback(
    (lang) => {
      setDismissedDrift(lang || null);
      try {
        if (sessionId && lang) sessionStorage.setItem(`ll:tr:drift:${sessionId}`, lang);
      } catch {}
    },
    [sessionId],
  );

  const switchSessionLang = useCallback(
    async (lang) => {
      if (!sessionId) return;
      requestedRef.current.clear();
      setDismissedDrift(null);
      try {
        sessionStorage.removeItem(`ll:tr:drift:${sessionId}`);
      } catch {}
      await translatorApi.setSessionLang(sessionId, lang);
      await refresh();
    },
    [sessionId, refresh],
  );

  const setDisplayMode = publishMode;
  const cycleDisplayMode = useCallback(() => {
    publishMode(displayModes[(displayModes.indexOf(displayMode) + 1) % displayModes.length]);
  }, [displayMode]);

  const blockEnabled = useCallback(
    (blockType) => {
      if (!state?.enabled || !isClaude) return false;
      if (!blockType) return true;
      const cfgBlocks = state?.blocks_config;
      if (!cfgBlocks || typeof cfgBlocks !== 'object') return true;
      return cfgBlocks[blockType] !== false;
    },
    [state?.enabled, state?.blocks_config, isClaude],
  );

  return useMemo(
    () => ({
      enabled: Boolean(isClaude && state?.enabled),
      state,
      blocks,
      displayMode,
      setDisplayMode,
      cycleDisplayMode,
      blockEnabled,
      pendingKeys,
      failedKeys,
      requestBlock,
      registerSentInput,
      lookupInputOriginal,
      switchSessionLang,
      dismissedDrift,
      dismissDrift,
      refresh,
    }),
    [
      isClaude,
      state,
      blocks,
      displayMode,
      setDisplayMode,
      cycleDisplayMode,
      blockEnabled,
      pendingKeys,
      failedKeys,
      requestBlock,
      registerSentInput,
      lookupInputOriginal,
      switchSessionLang,
      dismissedDrift,
      dismissDrift,
      refresh,
    ],
  );
}

// TUI 标签和建议只改显示文字，提交时仍使用原始 label 和 index。
export function useLocalizedText(tr, text, category, domain, single = false) {
  const key = domain + ':' + textSig(text);
  const enabled = !!text && tr?.blockEnabled(category);
  const request = tr?.requestBlock;
  useEffect(() => {
    if (enabled) request(key, 'text', text, domain);
  }, [enabled, request, key, text, domain]);
  if (!enabled) return text;
  const mode = single && tr.displayMode === 'bilingual' ? 'translated' : tr.displayMode;
  return translatedText(text, tr.blocks[key]?.text?.text, mode);
}

// A growing preview can be replaced (new turn, rewind or truncated window).
// Never apply a previous prefix to a different message.
export function useTranslatedPreview(windowText, offset = 0) {
  const tr = useTranslator();
  const previous = useRef('');
  const preview = joinPreview(previous.current, windowText, offset);
  useEffect(() => { previous.current = preview; }, [preview]);
  const active = !!preview && tr?.blockEnabled('assistant_text') && tr.displayMode !== 'original';
  const [stable, setStable] = useState({ prefix: '', parts: [] });
  const prefix = active && preview.startsWith(stable.prefix) ? stable.prefix : '';
  const [elapsed, setElapsed] = useState(false);
  useEffect(() => {
    if (!active) return;
    const timer = setTimeout(() => setElapsed(true), 1200);
    return () => clearTimeout(timer);
  }, [active, prefix]);
  const request = tr?.requestBlock;
  useEffect(() => {
    if (!active) return;
    const { parts, tail } = streamParts(preview, prefix, elapsed);
    if (!parts.length) return;
    for (const part of parts) {
      if (part.kind !== 'prose' || !part.raw.trim()) continue;
      part.key = 'preview:' + textSig(part.raw);
      request(part.key, 'text', part.raw, 'Claude assistant output');
    }
    setElapsed(false);
    setStable(prev => ({
      prefix: preview.slice(0, preview.length - tail.length),
      parts: prefix ? prev.parts.concat(parts) : parts,
    }));
  }, [active, request, preview, prefix, elapsed]);
  const pending = !!prefix && stable.parts.some(part => part.key && tr.pendingKeys.has(part.key + "::text"));
  const text = prefix ? renderStream(stable.parts, preview.slice(prefix.length), tr.blocks, tr.failedKeys, tr.displayMode) : windowText;
  return { text, pending };
}
