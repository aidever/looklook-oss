import { consoleHost } from './consoleHost.js';
// A missing HTTP response is retryable. A successful response without the
// expected attempt means this dialog was cancelled or replaced elsewhere.
// When `prev` is provided, keep its auth URL on expiry/failure so the dialog
// stays stable across Alt+Tab / transient errors instead of dropping the form.
export function loginProgress(expected, login, prev = null) {
  if (!expected || (login?.login_id ?? login?.id) !== expected) {
    return prev?.url
      ? { ...prev, state: 'failed', error: 'CODEX_LOGIN_EXPIRED', callback_sent: false }
      : { state: 'failed', error: 'CODEX_LOGIN_EXPIRED' };
  }
  return prev?.url && !login.url ? { ...login, url: prev.url } : login;
}

/** Whether this browser likely cannot reach the client's 127.0.0.1 OAuth callback port directly. */
export function isRemoteLogin(rtcMode, loc = typeof window !== 'undefined' ? window.location : null, desktop = typeof window !== 'undefined' && Boolean(window.__LOOKLOOK_DESKTOP__)) {
  if (rtcMode || consoleHost.remoteLogin) return true;
  if (desktop) return false;
  if (!loc?.hostname) return false;
  return !['localhost', '127.0.0.1', '[::1]', '::1'].includes(loc.hostname);
}
