// Both the egress summary and the manual check use the same evidence labels.
export function aiProbeInfo(item, t) {
  const { status, reason, domain, provider, kind } = item;
  if (reason === 'cf_ip_ban' || status === 'ip_ban') return { cls: 'danger', text: t('ai_net.status_ip_ban') };
  if (status === 'challenge' || reason === 'cf_challenge' || reason === 'cf-mitigated: challenge')
    return { cls: 'muted', text: t('ai_net.status_challenge') };
  if (status === 'ok') {
    const homepage = domain === 'gemini.google.com' || (provider === 'gemini' && kind === 'web');
    return { cls: 'ok', text: homepage ? t('ai_net.status_home') : t('ai_net.status_ok') };
  }
  if (status === 'unknown' || reason === 'http_403') return { cls: 'muted', text: t('ai_net.status_unknown') };
  if (status === 'rate_limited' || reason === 'ip_rate_limit' || reason === 'cf_rate_limit')
    return { cls: 'warn', text: t('ai_net.status_rate') };
  if (status === 'blocked_cf') return { cls: 'danger', text: t('ai_net.status_cf') };
  if (status === 'blocked_region') return { cls: 'danger', text: t('ai_net.status_region') };
  if (status === 'blocked_risk') return { cls: 'warn', text: t('ai_net.status_risk') };
  if (status === 'unreachable') return { cls: 'danger', text: t('ai_net.status_unreachable') };
  return { cls: 'muted', text: '–' };
}
