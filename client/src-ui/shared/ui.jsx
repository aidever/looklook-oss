// 基础组件：按钮、输入、开关、卡片、提示、弹窗、确认框、轻提示、骨架屏、空状态、时间。
import { AlertTriangle, Check, CheckCircle2, ChevronDown, Copy, Eye, EyeOff, Info, Languages, Loader2, X, XCircle } from 'lucide-react';
import qrcode from 'qrcode-generator';
import { createContext, useCallback, useContext, useEffect, useId, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';

import { copyText, onManualCopy, showManualCopy } from './chatCopy.js';
import { errorText, setLocale } from './i18n.js';
import { useLayer } from './layers.js';
import { formatTime, relativeTime } from './time.js';

// 品牌标志：两只眼睛（看看 / Looklook 的 oo），瞳孔拼成终端提示符 >_，右上角的点是“在线”指示灯。
// 与 assets/icon-client/icon.svg 同源（客户端用绿色，服务端网页用靛蓝，方便一眼区分标签页）；gradient id 用 useId 避免同页多个实例冲突。
export function BrandMark({ size = 32 }) {
  const id = useId();
  return (
    <svg className="brand-mark" width={size} height={size} viewBox="0 0 512 512" aria-hidden="true">
      <defs>
        <linearGradient id={`${id}bg`} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#10b981" />
          <stop offset=".6" stopColor="#047857" />
          <stop offset="1" stopColor="#064e3b" />
        </linearGradient>
        <radialGradient id={`${id}gl`} cx=".28" cy=".12" r=".75">
          <stop offset="0" stopColor="#fff" stopOpacity=".26" />
          <stop offset="1" stopColor="#fff" stopOpacity="0" />
        </radialGradient>
      </defs>
      <rect width="512" height="512" rx="116" fill={`url(#${id}bg)`} />
      <rect width="512" height="512" rx="116" fill={`url(#${id}gl)`} />
      <circle cx="160" cy="268" r="92" fill="#fff" />
      <circle cx="352" cy="268" r="92" fill="#fff" />
      <path d="M152 232 L192 268 L152 304" fill="none" stroke="#022c22" strokeWidth="30" strokeLinecap="round" strokeLinejoin="round" />
      <rect x="330" y="290" width="68" height="28" rx="14" fill="#022c22" />
      <circle cx="416" cy="118" r="22" fill="#fbbf24" />
    </svg>
  );
}

// 中英文切换：按钮上显示“另一种”语言的名字。
export function LangSwitch() {
  const { i18n } = useTranslation();
  const en = i18n.language?.startsWith('en');
  return (
    <button type="button" className="btn btn-plain lang-switch" onClick={() => setLocale(en ? 'zh-CN' : 'en-US')} lang={en ? 'zh-CN' : 'en'}>
      <Languages size={16} aria-hidden="true" />
      {en ? '中文' : 'EN'}
    </button>
  );
}

/** 二维码（SVG）。始终深色码点、白底，深色模式下手机也能扫。 */
export function QrCode({ text, size = 148, label }) {
  const { n, d } = useMemo(() => {
    const qr = qrcode(0, 'M');
    qr.addData(text);
    qr.make();
    const count = qr.getModuleCount();
    let path = '';
    for (let r = 0; r < count; r += 1) {
      for (let c = 0; c < count; c += 1) if (qr.isDark(r, c)) path += `M${c + 2} ${r + 2}h1v1h-1z`;
    }
    return { n: count + 4, d: path };
  }, [text]);
  return (
    <svg className="qr" width={size} height={size} viewBox={`0 0 ${n} ${n}`} role="img" aria-label={label} shapeRendering="crispEdges">
      <rect width={n} height={n} fill="#fff" />
      <path d={d} fill="#12141c" />
    </svg>
  );
}

export function Spinner({ size = 18 }) {
  return <Loader2 size={size} className="spin" aria-hidden="true" />;
}

export function Button({ variant = 'primary', size, block, busy, icon: Icon, className = '', children, ...rest }) {
  const cls = ['btn', `btn-${variant}`, size === 'big' && 'btn-big', block && 'btn-block', !children && 'btn-icon', className].filter(Boolean).join(' ');
  return (
    <button type="button" className={cls} {...rest} disabled={busy || rest.disabled} aria-busy={busy || undefined}>
      {busy ? <Spinner /> : Icon && <Icon size={18} aria-hidden="true" />}
      {children}
    </button>
  );
}

export function Field({ label, hint, error, children }) {
  return (
    <label className="field">
      {label && <span className="field-label">{label}</span>}
      {children}
      {error ? <span className="field-error">{error}</span> : hint && <span className="field-hint">{hint}</span>}
    </label>
  );
}

export function PasswordInput(props) {
  const { t } = useTranslation();
  const [show, setShow] = useState(false);
  return (
    <span className="input-wrap">
      <input type={show ? 'text' : 'password'} {...props} />
      <button type="button" className="input-btn" onClick={() => setShow(!show)} aria-label={show ? t('action.hide') : t('action.show')}>
        {show ? <EyeOff size={18} /> : <Eye size={18} />}
      </button>
    </span>
  );
}

export function Switch({ checked, onChange, disabled, label }) {
  return <button type="button" role="switch" className="switch" aria-checked={checked} aria-label={label} disabled={disabled} onClick={() => onChange(!checked)} />;
}

/** 卡片：标题 + 可选的一行说明（sub）+ 右上角操作。说明只写一行，多的放 More 里。 */
export function Card({ id, tabIndex, title, sub, actions, children, className = '' }) {
  return (
    <section id={id} tabIndex={tabIndex} className={`card ${className}`}>
      {(title || actions) && (
        <header className={`card-head ${sub ? 'card-head-sub' : ''}`}>
          {title && <h2>{title}</h2>}
          {actions && <div className="card-actions">{actions}</div>}
        </header>
      )}
      {sub && <p className="card-sub">{sub}</p>}
      {children}
    </section>
  );
}

const NOTE_ICON = { error: XCircle, warn: AlertTriangle, ok: CheckCircle2, info: Info };

export function Note({ kind = 'info', icon, children }) {
  const Icon = icon ?? NOTE_ICON[kind] ?? Info;
  return (
    <div className={`note note-${kind}`} role={kind === 'error' ? 'alert' : undefined}>
      <Icon className="icon" size={18} aria-hidden="true" />
      <div className="grow">{children}</div>
    </div>
  );
}

/** 一行提示，点开看全文：给次要但需要知道的提醒，不占主要内容的位置。 */
export function FoldNote({ kind = 'info', icon, summary, open, children }) {
  const Icon = icon ?? NOTE_ICON[kind] ?? Info;
  return (
    <details className={`note note-${kind} note-fold`} open={open || undefined}>
      <summary>
        <Icon className="icon" size={16} aria-hidden="true" />
        <span className="grow">{summary}</span>
        <ChevronDown className="note-fold-chev" size={16} aria-hidden="true" />
      </summary>
      <div className="note-fold-body">{children}</div>
    </details>
  );
}

export function ErrorNote({ error }) {
  const { t } = useTranslation();
  if (!error) return null;
  return <Note kind="error">{errorText(t, error)}</Note>;
}

export function Time({ value, relative = false, only }) {
  const { t } = useTranslation();
  if (!value) return <span>—</span>;
  if (only === 'relative') return <span title={formatTime(value)}>{relativeTime(t, value)}</span>;
  return (
    <span title={value}>
      {formatTime(value)}
      {relative && <span className="muted"> · {relativeTime(t, value)}</span>}
    </span>
  );
}

export function Skeleton({ height = 20, width = '100%', style }) {
  return <div className="skeleton" style={{ height, width, ...style }} aria-hidden="true" />;
}

export function Empty({ icon: Icon, title, children }) {
  return (
    <div className="empty">
      {Icon && (
        <div className="tile-icon">
          <Icon size={26} aria-hidden="true" />
        </div>
      )}
      {title && <h3>{title}</h3>}
      {children}
    </div>
  );
}

// ---------- 轻提示 ----------
const ToastCtx = createContext(() => {});
const ToastSlotCtx = createContext(() => {});
const TOAST_MIN_RESUME_MS = 1500;

export function ToastProvider({ children }) {
  const { t } = useTranslation();
  const [items, setItems] = useState([]);
  const [slot, setSlot] = useState(null);
  const regionRef = useRef(null);
  const metaRef = useRef(new Map());
  const priorFocusRef = useRef(null);

  const drop = useCallback((id) => {
    const meta = metaRef.current.get(id);
    if (meta?.timer) clearTimeout(meta.timer);
    metaRef.current.delete(id);
    setItems((xs) => xs.filter((x) => x.id !== id));
  }, []);

  const startTimer = useCallback(
    (id) => {
      const meta = metaRef.current.get(id);
      if (!meta || meta.pausedBy.size > 0 || meta.timer) return;
      meta.startedAt = Date.now();
      meta.timer = setTimeout(() => drop(id), meta.remaining);
    },
    [drop],
  );

  const setPaused = useCallback(
    (id, reason, active) => {
      const meta = metaRef.current.get(id);
      if (!meta) return;
      if (active) {
        if (meta.timer) {
          clearTimeout(meta.timer);
          meta.timer = null;
          meta.remaining = Math.max(TOAST_MIN_RESUME_MS, meta.remaining - (Date.now() - meta.startedAt));
        }
        meta.pausedBy.add(reason);
      } else {
        meta.pausedBy.delete(reason);
        if (meta.pausedBy.size === 0) startTimer(id);
      }
    },
    [startTimer],
  );

  const dismiss = useCallback(
    (id, restoreFocus = false) => {
      if (restoreFocus && regionRef.current) {
        const nodes = [...regionRef.current.querySelectorAll('.toast')];
        const idx = nodes.findIndex((el) => el.dataset.toastId === String(id));
        const next = nodes[idx + 1] ?? nodes[idx - 1];
        if (next) {
          next.querySelector('.toast-close, .toast-action')?.focus();
        } else {
          const prev = priorFocusRef.current;
          priorFocusRef.current = null;
          if (prev?.isConnected && typeof prev.focus === 'function') prev.focus();
        }
      }
      drop(id);
    },
    [drop],
  );

  // action：{ label, onClick }，例如“撤销”；带操作的提示多留一会儿
  const push = useCallback((text, kind = 'ok', action = null) => {
    const id = Math.random();
    const duration = action ? 6000 : 2400;
    // 同样的提示已经在显示（例如连不上时每个请求都报一次）：不再叠一条
    setItems((xs) => (!action && xs.some((x) => x.text === text && x.kind === kind && !x.action) ? xs : [...xs, { id, text, kind, action, duration }]));
  }, []);

  useEffect(() => {
    const live = new Set(items.map((x) => x.id));
    for (const [id, meta] of metaRef.current) {
      if (!live.has(id)) {
        if (meta.timer) clearTimeout(meta.timer);
        metaRef.current.delete(id);
      }
    }
    for (const x of items) {
      if (!metaRef.current.has(x.id)) {
        metaRef.current.set(x.id, { remaining: x.duration, startedAt: 0, timer: null, pausedBy: new Set() });
        startTimer(x.id);
      }
    }
  }, [items, startTimer]);

  useEffect(() => {
    const timers = metaRef.current;
    return () => {
      for (const meta of timers.values()) {
        if (meta.timer) clearTimeout(meta.timer);
      }
      timers.clear();
    };
  }, []);

  const region = (
    // 电脑上在右上角（与会话提醒同列，不挡底部输入框）；手机上在顶部，点一下或往上 / 往旁边划就关掉
    <div ref={regionRef} className="toasts" role="region" aria-label={t('inapp.toast_region')} aria-live="polite">
      {items.map((x) => (
        <div
          key={x.id}
          data-toast-id={x.id}
          className={`toast ${x.kind === 'error' ? 'error' : ''}`}
          onClick={(e) => dismiss(x.id, e.currentTarget.contains(document.activeElement))}
          onMouseEnter={() => setPaused(x.id, 'hover', true)}
          onMouseLeave={() => setPaused(x.id, 'hover', false)}
          onFocus={(e) => {
            if (!regionRef.current?.contains(e.relatedTarget)) priorFocusRef.current = e.relatedTarget || null;
            setPaused(x.id, 'focus', true);
          }}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget)) setPaused(x.id, 'focus', false);
          }}
          {...swipeAway(() => dismiss(x.id))}
        >
          {x.kind === 'error' ? <XCircle size={18} /> : <CheckCircle2 size={18} />}
          <span className="grow">{x.text}</span>
          {x.action && (
            <button
              type="button"
              className="toast-action"
              onClick={(e) => {
                e.stopPropagation();
                dismiss(x.id, e.detail === 0 || e.currentTarget === document.activeElement);
                x.action.onClick();
              }}
            >
              {x.action.label}
            </button>
          )}
          <button
            type="button"
            className="toast-close"
            aria-label={t('action.close')}
            onClick={(e) => {
              e.stopPropagation();
              dismiss(x.id, e.detail === 0 || Boolean(e.currentTarget.closest('.toast')?.contains(document.activeElement)));
            }}
          >
            <X size={16} />
          </button>
        </div>
      ))}
    </div>
  );

  return (
    <ToastCtx.Provider value={push}>
      <ToastSlotCtx.Provider value={setSlot}>
        {children}
        {slot ? createPortal(region, slot) : region}
      </ToastSlotCtx.Provider>
    </ToastCtx.Provider>
  );
}

/** 划走提示：往上或往左右划过 40px 就关。 */
function swipeAway(drop) {
  let start = null;
  return {
    onPointerDown: (e) => {
      start = { x: e.clientX, y: e.clientY };
    },
    onPointerUp: (e) => {
      if (start && (start.y - e.clientY > 40 || Math.abs(e.clientX - start.x) > 40)) drop();
      start = null;
    },
  };
}

export function useToast() {
  return useContext(ToastCtx);
}

export function useToastSlot() {
  return useContext(ToastSlotCtx);
}

// ---------- 弹窗与确认框 ----------
// 弹窗可以叠放（例如新建终端里再打开文件夹浏览器）：Esc 只关最上面那个。
const modalStack = [];

export const PageActive = createContext(true);

export function Modal({ open, onClose, onBackdropClose, showClose = false, title, wide, className = '', children, portalRoot }) {
  const { t } = useTranslation();
  const ref = useRef(null);
  const close = useRef(onClose);
  close.current = onClose;
  const active = useContext(PageActive);
  useEffect(() => {
    if (open && !active) close.current?.();
  }, [active, open]);
  const visible = open && active;
  // 返回键 / 浏览器后退关掉弹窗（docs/REMOTE_UX_2026-11-07.md §7）
  useLayer(visible, onClose);
  useEffect(() => {
    if (!visible) return undefined;
    const me = {};
    modalStack.push(me);
    const onKey = (e) => {
      if (e.key !== 'Escape' || modalStack[modalStack.length - 1] !== me) return;
      if (portalRoot) e.preventDefault();
      e.stopPropagation();
      close.current?.();
    };
    window.addEventListener('keydown', onKey);
    if (!ref.current?.contains(document.activeElement)) {
      ref.current?.querySelector(showClose ? 'input, .modal-actions button' : 'input, button')?.focus();
    }
    return () => {
      window.removeEventListener('keydown', onKey);
      modalStack.splice(modalStack.indexOf(me), 1);
    };
  }, [visible, portalRoot]);
  if (!visible) return null;
  // 挂到 body 上：叠放的弹窗不会被外层弹窗的滚动区域或动画（transform）困住。
  return createPortal(
    <div className="modal-backdrop" onMouseDown={(e) => {
      if (e.target !== e.currentTarget) return;
      if (onBackdropClose) onBackdropClose(e);
      else onClose?.();
    }}>
      <div className={`modal ${wide ? 'modal-wide' : ''} ${className}`} role="dialog" aria-modal="true" aria-label={title} ref={ref}>
        {title && (showClose ? (
          <div className="modal-head">
            <h2>{title}</h2>
            <Button variant="ghost" icon={X} aria-label={t('action.close')} onClick={() => onClose?.()} />
          </div>
        ) : <h2>{title}</h2>)}
        {children}
      </div>
    </div>,
    portalRoot ?? document.body,
  );
}

/**
 * 抽屉：设置、电脑、账户、会员这类页面从右边滑出来，盖在会话上面而不是换掉它（终端照常连着、关掉就回到原处）。
 * 宽屏是右侧一栏，手机上铺满整屏。Esc 关掉最上面的一层（和弹窗共用一个栈）；点左边露出来的会话也关掉。
 * `head`：标题右边的东西（例如电脑切换）。
 */
export function Drawer({ open, onClose, title, head, wide, children }) {
  const { t } = useTranslation();
  const ref = useRef(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!open) return undefined;
    const me = {};
    modalStack.push(me);
    const onKey = (e) => {
      if (e.key !== 'Escape' || modalStack[modalStack.length - 1] !== me) return;
      e.stopPropagation();
      close.current?.();
    };
    window.addEventListener('keydown', onKey);
    ref.current?.focus({ preventScroll: true });
    return () => {
      window.removeEventListener('keydown', onKey);
      modalStack.splice(modalStack.indexOf(me), 1);
    };
  }, [open]);
  if (!open) return null;
  return createPortal(
    <div className="drawer-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose?.()}>
      <aside className={`drawer ${wide === 'xl' ? 'drawer-wide drawer-xl' : wide ? 'drawer-wide' : ''}`} role="dialog" aria-modal="true" aria-label={title} ref={ref} tabIndex={-1}>
        <header className="drawer-head">
          <h2 className="ellipsis">{title}</h2>
          {head}
          <span className="grow" />
          <button type="button" className="btn btn-plain btn-icon" onClick={onClose} aria-label={t('action.close')} title={`${t('action.close')} (Esc)`}>
            <X size={20} />
          </button>
        </header>
        <div className="drawer-body">{children}</div>
      </aside>
    </div>,
    document.body,
  );
}

/**
 * 窗口：居中的一块（设置用），盖在会话上面，关掉回到原处。宽屏是居中的窗口，手机上铺满整屏。
 * Esc 关掉最上面的一层（和弹窗、抽屉共用一个栈）；点四周露出来的地方也关掉。
 */
export function Window({ open, onClose, label, className = '', children }) {
  const ref = useRef(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!open) return undefined;
    const me = {};
    modalStack.push(me);
    const onKey = (e) => {
      if (e.key !== 'Escape' || modalStack[modalStack.length - 1] !== me) return;
      // 输入框里有字时 Esc 先交给输入框（比如清空搜索）
      if (e.defaultPrevented) return;
      e.stopPropagation();
      close.current?.();
    };
    window.addEventListener('keydown', onKey);
    ref.current?.focus({ preventScroll: true });
    return () => {
      window.removeEventListener('keydown', onKey);
      modalStack.splice(modalStack.indexOf(me), 1);
    };
  }, [open]);
  if (!open) return null;
  return createPortal(
    <div className="win-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose?.()}>
      <div className={`win ${className}`} role="dialog" aria-modal="true" aria-label={label} ref={ref} tabIndex={-1}>
        {children}
      </div>
    </div>,
    document.body,
  );
}

function ManualCopyDialog() {
  const { t } = useTranslation();
  const [text, setText] = useState(null);
  useEffect(() => onManualCopy((event) => setText(event.detail)), []);
  return (
    <Modal open={text != null} onClose={() => setText(null)} title={t('select.copy_failed')} className="manual-copy">
      <textarea readOnly autoFocus aria-label={t('action.copy')} value={text ?? ''} onFocus={(event) => event.target.select()} />
      <div className="modal-actions">
        <Button onClick={() => setText(null)}>{t('action.close')}</Button>
      </div>
    </Modal>
  );
}

const ConfirmCtx = createContext(async () => false);

export function ConfirmProvider({ children }) {
  const { t } = useTranslation();
  const [state, setState] = useState(null);
  // input：{ value, placeholder, maxLength } 时带一个输入框，确定时返回填的文字（去掉首尾空白），取消返回 false
  const [value, setValue] = useState('');
  const confirm = useCallback(
    (opts) =>
      new Promise((resolve) => {
        setValue(opts.input?.value ?? '');
        setState({ ...opts, resolve });
      }),
    [],
  );
  const close = (v) => {
    state?.resolve(v);
    setState(null);
  };
  const input = state?.input;
  const ok = () => (input ? value.trim() && close(value.trim()) : close(true));
  return (
    <ConfirmCtx.Provider value={confirm}>
      {children}
      <ManualCopyDialog />
      <Modal open={Boolean(state)} onClose={() => close(false)} title={state?.title} portalRoot={state?.portalRoot}>
        {state?.body && <p className="muted">{state.body}</p>}
        {input && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              ok();
            }}
          >
            <input className="confirm-input" value={value} onChange={(e) => setValue(e.target.value)} placeholder={input.placeholder} maxLength={input.maxLength === null ? undefined : input.maxLength ?? 200} autoFocus onFocus={(e) => e.target.select()} />
          </form>
        )}
        <div className="modal-actions">
          <Button variant="ghost" onClick={() => close(false)}>
            {state?.cancel ?? t('action.cancel')}
          </Button>
          <Button variant={state?.danger ? 'danger' : 'primary'} onClick={ok} disabled={Boolean(input) && !value.trim()}>
            {state?.confirm ?? t('action.confirm')}
          </Button>
        </div>
      </Modal>
    </ConfirmCtx.Provider>
  );
}

/** `await confirm({title, body, confirm, cancel, danger})` → boolean */
export function useConfirm() {
  return useContext(ConfirmCtx);
}

export function CopyButton({ text, variant = 'ghost', label }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return undefined;
    const id = setTimeout(() => setDone(false), 1500);
    return () => clearTimeout(id);
  }, [done]);
  return (
    <Button
      variant={variant}
      icon={done ? Check : Copy}
      aria-label={label === false ? t('action.copy') : undefined}
      onClick={async () => {
        if (await copyText(text)) {
          setDone(true);
          toast(t('action.copied'));
        } else {
          showManualCopy(text);
        }
      }}
    >
      {label === false ? null : (label ?? (done ? t('action.copied') : t('action.copy')))}
    </Button>
  );
}

/** 执行异步操作并管理 busy / error。 */
export function useAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  async function run(fn) {
    setBusy(true);
    setError(null);
    try {
      return await fn();
    } catch (e) {
      setError(e);
      return undefined;
    } finally {
      setBusy(false);
    }
  }
  return { busy, error, setError, run };
}

/** 加载数据：返回 [data, error, reload, loading]。 */
export function useLoad(fn, deps = []) {
  const [state, setState] = useState({ data: null, error: null, loading: true });
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let alive = true;
    setState((s) => ({ ...s, loading: true }));
    fn()
      .then((data) => alive && setState({ data, error: null, loading: false }))
      .catch((error) => alive && setState({ data: null, error, loading: false }));
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, tick]);
  return [state.data, state.error, () => setTick((n) => n + 1), state.loading];
}

/** 分段选择（几个互斥的按钮） */
export function Seg({ value, options, onChange, label, disabled }) {
  return (
    <div className="seg" role="group" aria-label={label}>
      {options.map((opt) => {
        const [v, text] = Array.isArray(opt) ? opt : [opt.value, opt.label];
        return (
          <button key={v} type="button" disabled={disabled} aria-pressed={value === v} onClick={() => onChange(v)}>
            {text}
          </button>
        );
      })}
    </div>
  );
}

/** 一个设置项：左边名字和一行说明，右边开关 / 按钮；控件太宽时（stack）放到下面（shared/page.jsx）。 */
export function Row({ label, hint, children, stack = false, id, className = '' }) {
  return (
    <div id={id} className={`srow2 ${stack ? 'srow2-stack' : ''} ${className}`}>
      <div className="srow2-text">
        <div className="srow2-label">{label}</div>
        {hint && <div className="srow2-hint">{hint}</div>}
      </div>
      {children && <div className="srow2-ctl">{children}</div>}
    </div>
  );
}

/** 收起来的次要内容（高级选项、原理说明），默认不展开。 */
export function More({ summary, children, open = false }) {
  return (
    <details className="more" open={open || undefined}>
      <summary>
        <span className="grow">{summary}</span>
        <ChevronDown size={16} aria-hidden="true" className="more-chev" />
      </summary>
      <div className="more-body">{children}</div>
    </details>
  );
}
