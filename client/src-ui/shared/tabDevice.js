// 解析会话标签与草稿标签所属的真实电脑。
// 归属未知时留空，绝不回退到 devices.items[0]（第一台电脑）。

function defaultDeviceName(t, d) {
  return d?.name || t('devices.unnamed');
}

function normalizeDeviceId(raw, devices, rtc) {
  if (!raw) return null;
  if (raw === 'self') return !rtc ? devices?.def ?? null : null;
  return raw;
}

function localStatusName(status, t, allowThisComputer) {
  return status?.settings?.device_name || status?.device?.name || (allowThisComputer ? t('devices.this_computer') : '');
}

export function resolveTabDevice({
  devices,
  status,
  t,
  terminalDev = null,
  ownerDev = null,
  cachedDev = null,
  rtc = false,
  formatName = defaultDeviceName,
}) {
  const empty = { devId: null, dev: null, name: '' };
  const multi = Boolean(devices?.multi);
  const ready = devices?.ready !== false;
  const knownId = [terminalDev, ownerDev, cachedDev]
    .map((x) => normalizeDeviceId(x, devices, rtc))
    .find(Boolean) ?? null;

  if (knownId) {
    const dev = devices?.byId?.(knownId) ?? null;
    if (dev) {
      return { devId: multi ? dev.id : null, dev, name: formatName(t, dev) };
    }
    if (!ready || multi) return empty;
    if (devices?.localOnly && !devices?.pinned && (!devices.def || knownId === devices.def)) {
      return { devId: null, dev: null, name: localStatusName(status, t, true) };
    }
    if (!rtc && (!devices?.items || devices.items.length === 0) && (!devices?.def || knownId === devices.def)) {
      return { devId: null, dev: null, name: localStatusName(status, t, true) };
    }
    return empty;
  }

  if (multi || !ready) return empty;

  if (devices?.localOnly) {
    if (devices.pinned) {
      const pinned = devices.byId?.(devices.pinned) ?? null;
      return pinned ? { devId: null, dev: pinned, name: formatName(t, pinned) } : empty;
    }
    return { devId: null, dev: null, name: localStatusName(status, t, true) };
  }

  if (devices?.items?.length === 1) {
    const only = devices.items[0];
    return { devId: null, dev: only, name: formatName(t, only) };
  }

  return { devId: null, dev: null, name: localStatusName(status, t, !rtc) };
}
