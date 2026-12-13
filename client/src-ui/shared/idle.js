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
