export const idlePresets = [0, 60, 360, 720, 1440, 4320, 10080];

export function idleDuration(t, minutes) {
  if (!minutes) return t('idle.never');
  if (minutes % 1440 === 0) return t('idle.n_days', { count: minutes / 1440 });
  if (minutes % 60 === 0) return t('idle.n_hours', { count: minutes / 60 });
  return t('idle.n_minutes', { count: minutes });
}

export function idleSelection(items, keep) {
  return new Set(items.filter((i) => !i.busy && !i.keep_running && !keep.includes(i.id)).map((i) => i.id));
}


/** 老电脑只读写天数；不要发送它会忽略的分钟字段。 */
export function idleSetting(settings) {
  if (Number.isInteger(settings?.idle_stop_minutes)) {
    const value = settings.idle_stop_minutes;
    return { key: 'idle_stop_minutes', value, step: 1, presets: idlePresets, custom: true };
  }
  if (Number.isInteger(settings?.idle_stop_days)) {
    return { key: 'idle_stop_days', value: settings.idle_stop_days, step: 1440, presets: [0, 1, 3, 7, 14, 30], custom: false };
  }
  return null;
}

export function idleSettingWasSaved(patch, response) {
  return ['idle_stop_minutes', 'idle_stop_days'].every((key) => !(key in patch) || response?.[key] === patch[key]);
}
