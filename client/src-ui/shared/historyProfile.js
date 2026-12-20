// 同一台设备的不同工具都可能叫 official，筛选时不能只用配置 ID。
export function profileKey(c) {
  const external = c.provider && c.provider !== 'openai' && !c.provider.startsWith('looklook-');
  return JSON.stringify([c.dev ?? '', c.agent, c.profile_id ?? '', external ? c.provider : '']);
}

export function profileLabel(c, t) {
  if (c.profile_name) return c.profile_name;
  if (c.provider && c.provider !== 'openai' && !c.provider.startsWith('looklook-')) return c.provider;
  return c.profile_id === 'official' ? t('hist.local_profile') : c.profile_id || '';
}

export const historyState = (c) => (c.instance_id && c.running !== false ? 'open' : c.live ? 'live' : 'ended');
