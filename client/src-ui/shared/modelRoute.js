export function routeHost(url) {
  try {
    const value = new URL(url);
    return ['http:', 'https:', 'socks5:', 'socks5h:'].includes(value.protocol) ? value.host : '';
  } catch {
    return '';
  }
}

export function routeSummary(t, profile, agent) {
  const endpoint = routeHost(profile.base_url);
  const host = endpoint || t(profile.id === 'official' ? 'model.route_device_config' : profile.kind === 'official' ? 'model.route_official' : 'model.route_hidden', { agent });
  const outbound = profile.proxy?.enabled && routeHost(profile.proxy.outbound);
  const check = profile.route_check?.revision === profile.route_revision ? profile.route_check : null;
  return [
    host,
    profile.proxy?.enabled && t('model.local_proxy'),
    outbound && t('model.route_via', { host: outbound }),
    profile.kind === 'api' && (check?.at
      ? t(check.reached ? 'model.route_reached' : 'model.route_unreachable', { time: new Date(check.at).toLocaleString() })
      : t('model.route_unchecked')),
  ].filter(Boolean).join(' · ');
}
