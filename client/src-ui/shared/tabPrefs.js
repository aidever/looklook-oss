import { consoleKey } from './consoleHost.js';
// 电脑端顶部会话标签的偏好（只记在这个浏览器里）：
// - preview：预览标签（照 VS Code）。在会话栏里单击打开的会话先占一个“预览”位（标题斜体），再单击别的会话就替换它；
//   在里面发消息/打字、双击标签、拖动它，才变成正式标签。默认开。
// - autoHours：多久没看、AI 也停下了的标签自动收进“最近收起”（照 Arc 的自动归档）。0 = 不自动收，默认 0。
import { useEffect, useState } from 'react';

const KEY = consoleKey('looklook.tabprefs');
const EVENT = 'll-tabprefs';
export const AUTO_HOURS = [0, 2, 4, 8, 12, 24, 72];
const DEFAULTS = { preview: true, autoHours: 0 };

export function readTabPrefs() {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null');
    if (!v || typeof v !== 'object') return { ...DEFAULTS };
    return {
      preview: typeof v.preview === 'boolean' ? v.preview : DEFAULTS.preview,
      autoHours: AUTO_HOURS.includes(v.autoHours) ? v.autoHours : DEFAULTS.autoHours,
    };
  } catch {
    return { ...DEFAULTS };
  }
}

export function writeTabPrefs(patch) {
  const next = { ...readTabPrefs(), ...patch };
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    /* 无痕模式等：只在这次页面里生效 */
  }
  window.dispatchEvent(new CustomEvent(EVENT, { detail: next }));
  return next;
}

/** [偏好, 改一项]；别处改了（设置页、别的标签页）跟着变。 */
export function useTabPrefs() {
  const [prefs, setPrefs] = useState(readTabPrefs);
  useEffect(() => {
    const on = (e) => setPrefs(e.detail ?? readTabPrefs());
    const onStorage = (e) => e.key === KEY && setPrefs(readTabPrefs());
    window.addEventListener(EVENT, on);
    window.addEventListener('storage', onStorage);
    return () => {
      window.removeEventListener(EVENT, on);
      window.removeEventListener('storage', onStorage);
    };
  }, []);
  return [prefs, (patch) => setPrefs(writeTabPrefs(patch))];
}
