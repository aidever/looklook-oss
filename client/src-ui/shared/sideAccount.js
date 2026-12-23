import { maskEmail, maskEmails } from './chat.js';

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const nonEmpty = (v) => (typeof v === 'string' && v.trim() ? v.trim() : null);

/**
 * 统一整理会话侧栏和“用量”页展示的账号信息（Claude / Codex / Antigravity）。
 * 优先使用会话当前绑定的配置（`/${agent}-profiles` + `inst`），再用同账号的
 * `/chat/usage` 响应补充邮箱、组织和套餐，避免切号后短暂串号或无额度时丢失账号。
 */
export function resolveSessionAccount({
  profile = null,
  usageProfileId = null,
  usageAccount = null,
  limitsAccount = null,
  limitsPlan = null,
  builtinLabel = '',
  unnamedLabel = '',
  apiLabel = '',
} = {}) {
  const activeUsagePid = nonEmpty(usageProfileId) ?? nonEmpty(usageAccount?.id) ?? null;
  const usageMatches = !profile?.id || !activeUsagePid || profile.id === activeUsagePid;
  const uAcct = usageMatches ? usageAccount : null;
  const lAcct = usageMatches ? limitsAccount : null;
  const lPlan = usageMatches ? limitsPlan : null;

  const id = nonEmpty(profile?.id) ?? nonEmpty(uAcct?.id) ?? null;
  const kind = profile?.kind === 'api' || uAcct?.kind === 'api' ? 'api' : 'official';
  const rawName = nonEmpty(profile?.name) ?? nonEmpty(uAcct?.name) ?? null;
  const rawEmail =
    nonEmpty(uAcct?.email) ??
    nonEmpty(lAcct?.email) ??
    nonEmpty(profile?.email) ??
    (rawName && EMAIL_RE.test(rawName) ? rawName : null);
  const org = nonEmpty(uAcct?.org) ?? null;
  const plan = nonEmpty(uAcct?.plan) ?? nonEmpty(lAcct?.plan) ?? nonEmpty(lPlan) ?? null;

  const nameIsCustom = Boolean(rawName && !EMAIL_RE.test(rawName));
  const maskedName = rawName ? (EMAIL_RE.test(rawName) ? maskEmail(rawName) : maskEmails(rawName)) : null;
  const maskedEmail = rawEmail ? maskEmail(rawEmail) : null;

  let label;
  let fullLabel;
  if (kind === 'api') {
    label = rawName || apiLabel || '—';
    fullLabel = label;
  } else if (nameIsCustom) {
    label = maskedName;
    fullLabel = rawName;
  } else if (maskedEmail) {
    label = maskedEmail;
    fullLabel = rawEmail;
  } else if (id === 'official') {
    label = builtinLabel || '—';
    fullLabel = label;
  } else if (maskedName) {
    label = maskedName;
    fullLabel = rawName;
  } else if (profile || uAcct || lAcct) {
    label = unnamedLabel || nonEmpty(lAcct?.type) || '—';
    fullLabel = label;
  } else {
    label = '—';
    fullLabel = '—';
  }

  return {
    id,
    kind,
    label,
    fullLabel,
    rawEmail,
    maskedEmail,
    showSeparateEmail: Boolean(kind === 'official' && rawEmail && nameIsCustom),
    org,
    plan,
    hasAccount: Boolean(profile || uAcct || lAcct),
    isDefault: id === 'official',
  };
}

/** 格式化套餐标签，仅在首字母为小写英文字母时大写（如 plus -> Plus）。 */
export function formatPlanLabel(plan) {
  const s = nonEmpty(plan);
  if (!s) return null;
  return s.replace(/^[a-z]/, (c) => c.toUpperCase());
}
