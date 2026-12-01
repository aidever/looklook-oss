// 助理独立的电脑选择：在本地记住上次打开助理的电脑（ll.asst.device），
// 不随全局“当前电脑”（设置、文件等页的切换）变化；多台电脑时优先用记住的那台，没有记住或那台已不在列表里时再退回当前选中的电脑。
import { createContext, useCallback, useContext, useMemo, useState } from 'react';

import { useDevices } from './devices.jsx';

const KEY = 'll.asst.device';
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
  const [want, setWant] = useState(readStored);

  const selected = useMemo(() => {
    if (!devices.multi) return devices.pinned ?? devices.selected ?? null;
    if (want && devices.items.some((d) => d.id === want)) return want;
    const online = devices.items.filter((d) => d.online);
    return devices.selected ?? devices.def ?? online[0]?.id ?? devices.items[0]?.id ?? null;
  }, [devices.multi, devices.pinned, devices.selected, devices.def, devices.items, want]);

  const select = useCallback((id) => {
    writeStored(id);
    setWant(id);
  }, []);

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
