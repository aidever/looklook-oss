import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import { api } from './api.js';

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

/** 统一短语言标识（如 zh-CN -> ZH，en -> EN） */
export function shortLangTag(code, fallback = 'EN') {
  const raw = String(code || '').trim();
  if (!raw) return fallback;
  if (raw.toLowerCase().startsWith('zh')) return 'ZH';
  return raw.toUpperCase();
}

export const MAX_BLOCK_ITEM_BYTES = 32 * 1024;
export const MAX_BLOCK_BATCH_BYTES = 256 * 1024;

/** 计算字符串的 UTF-8 字节长度 */
export function utf8Bytes(s) {
  return new TextEncoder().encode(String(s || '')).length;
}

/** 剥离共享大脑 [Speaker: ...] 头或超级会话尾注，还原纯用户发送文本 */
export function stripInputWrappers(text) {
  return String(text || '')
    .replace(/\r\n/g, '\n')
    .trim()
    .replace(/^\[Speaker:[^\]]*\]\n/, '')
    .replace(/\n\nThe following prior context is reference material only;[\s\S]*$/, '')
    .replace(/\n\nYou are the Super Session orchestrator\.[\s\S]*$/, '')
    .trim();
}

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
  getSession: (sessionId) => api.get(`/translator/session/${encodeURIComponent(sessionId)}`),
  setSessionLang: (sessionId, lang) =>
    api.put(`/translator/session/${encodeURIComponent(sessionId)}/lang`, { lang }),
  translateBlocks: (sessionId, items, dstLang) =>
    api.post('/translator/blocks', {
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
 * - 提供 `displayMode`（translated / bilingual / original）会话内即时切换，并正确继承服务端默认模式
 */
export function useSessionTranslator(sessionId, isClaude) {
  const [state, setState] = useState(null);
  const [blocks, setBlocks] = useState({});
  const [inputsBySentText, setInputsBySentText] = useState({});
  const [displayMode, setDisplayModeState] = useState('translated');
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
  const displayModeDirtyRef = useRef(false);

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
    };
  }, []);

  const refresh = useCallback(async () => {
    const gen = sessionGenRef.current;
    if (!sessionId || !isClaude) {
      setState(null);
      return;
    }
    try {
      const s = await translatorApi.getSession(sessionId);
      if (!mountedRef.current || gen !== sessionGenRef.current) return;
      setState(s);
      if (s?.display_mode && !displayModeDirtyRef.current) {
        setDisplayModeState(s.display_mode);
      }
      if (s?.blocks) {
        blocksRef.current = s.blocks;
        setBlocks(s.blocks);
      }
      if (s?.inputs) {
        const byText = {};
        for (const v of Object.values(s.inputs)) {
          if (v?.sent_text) {
            byText[v.sent_text] = v;
            const norm = String(v.sent_text).replace(/\r\n/g, '\n').trim();
            if (norm) byText[norm] = v;
          }
        }
        setInputsBySentText(byText);
      }
    } catch {
      // Non-fatal: translator panel degrades silently if offline
    }
  }, [sessionId, isClaude]);

  useEffect(() => {
    sessionGenRef.current += 1;
    displayModeDirtyRef.current = false;
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    requestedRef.current.clear();
    queueRef.current.clear();
    blocksRef.current = {};
    setState(null);
    setBlocks({});
    setInputsBySentText({});
    setPendingKeys(new Set());
    setFailedKeys({});
    try {
      setDismissedDrift(sessionId ? sessionStorage.getItem(`ll:tr:drift:${sessionId}`) || null : null);
    } catch {
      setDismissedDrift(null);
    }
    refresh();
  }, [sessionId, isClaude, refresh]);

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
      if (!force && state.user_lang?.startsWith('zh') && isMostlyChinese(trimmed)) return;
      const dedupeKey = `${key}::${field}::${textSig(trimmed)}`;
      if (!force && requestedRef.current.has(dedupeKey)) return;
      if (!force && blocksRef.current[key]?.[field]?.text) {
        requestedRef.current.add(dedupeKey);
        return;
      }
      requestedRef.current.add(dedupeKey);
      queueRef.current.set(`${key}::${field}`, { key, field, text: trimmed, domain });
      if (!timerRef.current) {
        timerRef.current = setTimeout(flush, 250);
      }
    },
    [state?.enabled, state?.user_lang, isClaude, sessionId, flush],
  );

  const registerSentInput = useCallback((tr) => {
    if (!tr?.sent_text || !tr?.orig_text) return;
    const norm = String(tr.sent_text).replace(/\r\n/g, '\n').trim();
    const fp = tr.full_prompt ? String(tr.full_prompt) : '';
    const fpNorm = fp ? fp.replace(/\r\n/g, '\n').trim() : '';
    setInputsBySentText((prev) => ({
      ...prev,
      [tr.sent_text]: tr,
      ...(norm ? { [norm]: tr } : {}),
      ...(fp ? { [fp]: tr } : {}),
      ...(fpNorm ? { [fpNorm]: tr } : {}),
    }));
  }, []);

  const lookupInputOriginal = useCallback(
    (sentText) => {
      if (!sentText) return null;
      const raw = String(sentText);
      const norm = raw.replace(/\r\n/g, '\n').trim();
      if (inputsBySentText[raw]) return inputsBySentText[raw];
      if (norm && inputsBySentText[norm]) return inputsBySentText[norm];
      const stripped = stripInputWrappers(norm);
      if (stripped && inputsBySentText[stripped]) return inputsBySentText[stripped];
      return null;
    },
    [inputsBySentText],
  );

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

  const setDisplayMode = useCallback((mode) => {
    displayModeDirtyRef.current = true;
    setDisplayModeState(mode);
  }, []);

  const cycleDisplayMode = useCallback(() => {
    displayModeDirtyRef.current = true;
    setDisplayModeState((m) => (m === 'translated' ? 'bilingual' : m === 'bilingual' ? 'original' : 'translated'));
  }, []);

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
