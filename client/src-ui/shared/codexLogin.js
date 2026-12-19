// A missing HTTP response is retryable. A successful response without the
// expected attempt means this dialog was cancelled or replaced elsewhere.
export function loginProgress(expected, login) {
  if (!expected || (login?.login_id ?? login?.id) !== expected) {
    return { state: 'failed', error: 'CODEX_LOGIN_EXPIRED' };
  }
  return login;
}
