/**
 * Pure formatting, hot-patch detection, and release-notes parsing helpers for the Software Update UI.
 */

export const ACTIVE_STATES = ['checking', 'downloading', 'verifying', 'patching', 'extracting', 'installing', 'rolling_back', 'restarting'];

export function isActiveJob(state) {
  return ACTIVE_STATES.includes(state);
}

/** Whether the active job is a zero-restart hot patch rather than a full core release. */
export function isPatchJob(job) {
  if (!job) return false;
  return job.state === 'patching' || job.kind === 'patch';
}

/** Map core release job state to the 4-step visual pipeline: 0=download, 1=verify, 2=install, 3=restart */
export function stageIndex(state) {
  switch (state) {
    case 'checking':
    case 'downloading':
      return 0;
    case 'verifying':
      return 1;
    case 'extracting':
    case 'installing':
    case 'rolling_back':
      return 2;
    case 'restarting':
      return 3;
    default:
      return -1;
  }
}

/** Map hot-patch job state to the 3-step zero-restart pipeline: 0=download, 1=verify, 2=hot-swap */
export function patchStageIndex(state) {
  switch (state) {
    case 'checking':
    case 'downloading':
      return 0;
    case 'verifying':
      return 1;
    case 'patching':
      return 2;
    default:
      return -1;
  }
}

/** Short human-friendly patch tag: `1.107.0-p2` on core `1.107.0` -> `p2`. */
export function shortPatchTag(patchId, coreVersion = '') {
  if (!patchId) return '';
  if (coreVersion && patchId.startsWith(`${coreVersion}-`)) {
    return patchId.slice(coreVersion.length + 1);
  }
  const m = patchId.match(/-(p\.?\d+)$/i);
  return m ? m[1] : patchId;
}

/** Combined display version for copy/about, e.g. `1.107.0+p2`. */
export function formatDisplayVersion(coreVersion, patchId) {
  if (!coreVersion) return '';
  const tag = shortPatchTag(patchId, coreVersion);
  return tag ? `${coreVersion}+${tag}` : coreVersion;
}

/**
 * Whether the backend has hot-swapped to a different patch (or rolled back to built-in)
 * than the HTML/JS bundle currently loaded in this browser tab.
 */
export function needsPatchReload(loadedPatchId, serverActivePatchId) {
  const loaded = loadedPatchId || '';
  const active = serverActivePatchId || '';
  return loaded !== active;
}

export function fmtBytes(n) {
  if (!n || n <= 0) return '';
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${Math.round(n / 1024)} KB`;
  return `${n} B`;
}

export function fmtSpeed(bps) {
  if (!bps || bps <= 0) return '';
  if (bps >= 1024 * 1024) return `${(bps / 1024 / 1024).toFixed(1)} MB/s`;
  if (bps >= 1024) return `${Math.round(bps / 1024)} KB/s`;
  return `${bps} B/s`;
}

export function fmtEta(seconds, isEn = false) {
  if (seconds == null || seconds <= 0) return '';
  if (seconds < 60) return isEn ? `${seconds}s left` : `剩余约 ${seconds} 秒`;
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  if (isEn) return s > 0 ? `${m}m ${s}s left` : `${m}m left`;
  return s > 0 ? `剩余约 ${m} 分 ${s} 秒` : `剩余约 ${m} 分钟`;
}

export function fmtDuration(ms, isEn = false) {
  if (!ms || ms < 1000) return isEn ? '<1s' : '<1 秒';
  const sec = Math.round(ms / 1000);
  if (sec < 60) return isEn ? `${sec}s` : `${sec} 秒`;
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return isEn ? (s ? `${m}m ${s}s` : `${m}m`) : s ? `${m} 分 ${s} 秒` : `${m} 分钟`;
}

/**
 * Parse inline markdown tokens: **bold** and `code`.
 * Returns array of { type: 'text' | 'bold' | 'code', value: string }.
 */
export function parseInline(text) {
  if (!text) return [];
  const out = [];
  const re = /(\*\*([^*]+)\*\*|`([^`]+)`)/g;
  let last = 0;
  let m;
  while ((m = re.exec(text)) !== null) {
    if (m.index > last) out.push({ type: 'text', value: text.slice(last, m.index) });
    if (m[2] !== undefined) out.push({ type: 'bold', value: m[2] });
    else if (m[3] !== undefined) out.push({ type: 'code', value: m[3] });
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push({ type: 'text', value: text.slice(last) });
  return out;
}

/**
 * Parse simple Markdown release notes into structured blocks for safe React rendering.
 * Blocks: { type: 'heading', level, text } | { type: 'list', items: string[] } | { type: 'paragraph', text }
 */
export function parseReleaseNotes(raw) {
  if (!raw || !raw.trim()) return [];
  const lines = raw.replace(/\r\n/g, '\n').split('\n');
  const blocks = [];
  let list = null;

  const flushList = () => {
    if (list && list.length) {
      blocks.push({ type: 'list', items: list });
    }
    list = null;
  };

  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed) {
      flushList();
      continue;
    }
    const h = trimmed.match(/^(#{1,4})\s+(.+)$/);
    if (h) {
      flushList();
      blocks.push({ type: 'heading', level: h[1].length, text: h[2].trim() });
      continue;
    }
    const li = trimmed.match(/^[-*•]\s+(.+)$/);
    if (li) {
      if (!list) list = [];
      list.push(li[1].trim());
      continue;
    }
    flushList();
    blocks.push({ type: 'paragraph', text: trimmed });
  }
  flushList();
  return blocks;
}
