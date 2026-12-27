import { consoleKey } from './consoleHost.js';
// 单设备范围下跟随范围，全部电脑下优先使用上次选择的助理电脑（ll.asst.device）。
import { createContext, useCallback, useContext, useMemo, useState } from 'react';

import { resolveAssistantDevice } from './deviceScope.js';
import { useDevices } from './devices.jsx';
import { useRouter } from './router.jsx';

const KEY = consoleKey('ll.asst.device');
const Ctx = createContext({ selected: null, select: () => {}, remember: () => {} });

function readStored() {
  try {
    return localStorage.getItem(KEY) || null;
  } catch {
    return null;
  }
}

function writeStored(id) {
  try {
    if (id) localStorage.setItem(KEY, id);
    else localStorage.removeItem(KEY);
  } catch {
    /* 无痕模式等：只是不记住 */
  }
}

export function AssistantDeviceProvider({ children }) {
  const devices = useDevices();
  const {path, search} = useRouter();
  const [want, setWant] = useState(() => {
    const requested = path === '/assistant' && new URLSearchParams(search).get('d');
    return requested && devices.items.some(d => d.id === requested) ? requested : readStored();
  });

  const selected = useMemo(
    () =>
      resolveAssistantDevice({
        multi: devices.multi,
        pinned: devices.pinned,
        selected: devices.selected,
        def: devices.def,
        scope: devices.scope,
        items: devices.items,
        want,
      }),
    [devices.multi, devices.pinned, devices.selected, devices.def, devices.scope, devices.items, want],
  );

  const select = useCallback(
    (id) => {
      writeStored(id);
      setWant(id);
      if (devices.multi && id && devices.scope && devices.scope !== 'all' && devices.scope !== id) {
        devices.setScope?.(id);
      }
    },
    [devices.multi, devices.scope, devices.setScope],
  );

  // 打开助理页时，如果本地还没记住有效的电脑，把这次打开的电脑记下来
  const remember = useCallback(
    (id) => {
      if (!devices.multi || !id) return;
      if (want && devices.items.some((d) => d.id === want)) return;
      writeStored(id);
      setWant(id);
    },
    [devices.multi, devices.items, want],
  );

  const value = useMemo(() => ({ selected, select, remember }), [selected, select, remember]);
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useAssistantDevice() {
  return useContext(Ctx);
}
