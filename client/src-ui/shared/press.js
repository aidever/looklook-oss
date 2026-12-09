import { useRef } from 'react';

/**
 * 鼠标按下就切换，不等 click：macOS App（WKWebView）里触控板“轻点”时按下和松开几乎同时到达，焦点正从终端 iframe
 * 回到管理台，click 有时被吞掉（要点两下或用力按）。按下时已切过的，随后的 click 不再切；键盘回车只有 click，照常切换。
 * 按下时不让按钮拿走焦点，好把焦点交给会话的输入框。
 */
export function usePressActivate(fn, disabled) {
  const downAt = useRef(0);
  return {
    onPointerDown: (e) => {
      if (e.pointerType !== 'mouse' || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || disabled) return;
      downAt.current = Date.now();
      fn();
    },
    onMouseDown: (e) => e.button === 0 && e.preventDefault(),
    onClick: () => {
      if (Date.now() - downAt.current < 1500) return;
      fn();
    },
  };
}

// 吞掉按下生效之后那一下真的 click（别再点一次，也别落到菜单关掉后露出来的东西上）；按得久也算同一下。
// 只吞这一次按下带出来的 click：菜单在按下时就关掉了，按下的按钮已不在页面上，浏览器常常干脆不发这个 click——
// 这时不能一直等着，否则接着弹出的确认框里第一下点击会被吞掉（“停止 / 删除要点好几次”）。所以松开后就撤，
// 再按下一次（新的一下）也立刻撤。
let unswallow = null;
function swallowNextClick() {
  unswallow?.();
  const kill = (e) => {
    if (!e.isTrusted) return;
    e.stopPropagation();
    e.preventDefault();
    unswallow?.();
  };
  // click 紧跟在 mouseup 后面同步派发；留一点余量给 WKWebView
  let upTimer = 0;
  const up = () => {
    clearTimeout(upTimer);
    upTimer = setTimeout(() => unswallow?.(), 50);
  };
  const down = () => unswallow?.();
  const timer = setTimeout(() => unswallow?.(), 1500);
  document.addEventListener('click', kill, true);
  window.addEventListener('pointerup', up, true);
  window.addEventListener('pointercancel', up, true);
  // 这次按下正在派发中，此时加的捕获监听收不到它，只会收到下一次按下
  window.addEventListener('pointerdown', down, true);
  unswallow = () => {
    clearTimeout(timer);
    clearTimeout(upTimer);
    document.removeEventListener('click', kill, true);
    window.removeEventListener('pointerup', up, true);
    window.removeEventListener('pointercancel', up, true);
    window.removeEventListener('pointerdown', down, true);
    unswallow = null;
  };
}

const pressable = (e) => {
  if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return null;
  const b = e.target.closest?.('button');
  return b && !b.disabled && e.currentTarget.contains(b) ? b : null;
};

/**
 * 菜单（对话页的弹出层、PopMenu）整块用：里面的按钮鼠标按下就生效，道理同 usePressActivate——macOS App 里触控板轻点，
 * 焦点正在输入框 / 终端里时 click 常被吞掉，只有真按下去才行。按下时不抢焦点（输入框里的光标留着）；键盘、触屏照常走 click。
 * 只管按钮：菜单里的输入框、下拉框照常拿焦点。
 */
export const pressMenu = {
  onPointerDownCapture: (e) => {
    if (e.pointerType !== 'mouse') return;
    const b = pressable(e);
    if (!b) return;
    // 已经由菜单按钮吃掉的按下不再冒到 document，免得 b.click() 同步切出新 Popover 时被它的 document pointerdown 立刻关掉
    e.nativeEvent?.stopPropagation?.();
    b.click();
    swallowNextClick();
  },
  onMouseDownCapture: (e) => pressable(e) && e.preventDefault(),
};
