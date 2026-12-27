// SEP-1865 双模式跨源沙箱视图（替代原同源无沙箱 iframe）：
// - 存在独立不同源 sandboxOrigin 时启用完整双层代理；
// - 单端口局域网/单域名环境自动降级为无 allow-same-origin 的 srcdoc 沙箱 + MessageChannel 私有通道；
// - 剪贴板、文件下载与外部链接由宿主经确认后代为执行，兼容移动端 Safari / Android WebView。
import { Puzzle } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus } from '../App.jsx';
import { consoleHost } from '../shared/consoleHost.js';
import { useDevices } from '../shared/devices.jsx';
import { pickLocalized, pluginFrameUrl } from '../shared/plugins.jsx';
import { useRouter } from '../shared/router.jsx';
import { Button, Empty } from '../shared/ui.jsx';
import {
  buildHardenedSrcdoc,
  buildHostContext,
  isValidSandboxMessage,
  resolveSandboxMode,
  workbenchApi,
} from '../shared/workbenches.js';

function genNonce() {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return `ll-${crypto.randomUUID()}`;
  }
  const bytes = new Uint8Array(16);
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes);
    return `ll-${Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')}`;
  }
  return `ll-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

export default function PluginView({ name, srcdocHtml = null, sandboxOrigin = null }) {
  const { t, i18n } = useTranslation();
  const { status } = useStatus();
  const { navigate } = useRouter();
  const devices = useDevices();
  const frameRef = useRef(null);
  const portRef = useRef(null);
  const nonceRef = useRef(genNonce());
  const lastLoadKeyRef = useRef(null);
  const dispatchRpcRef = useRef(null);
  const [rpcNotice, setRpcNotice] = useState(null);
  const [pendingExternal, setPendingExternal] = useState(null);

  const p = (status.plugins ?? []).find((x) => x.name === name);
  const hostOrigin = typeof window !== 'undefined' ? window.location.origin : '';
  const sandboxCfg = useMemo(
    () =>
      resolveSandboxMode({
        hostOrigin,
        sandboxOrigin,
      }),
    [hostOrigin, sandboxOrigin]
  );

  const rawSrc = srcdocHtml
    ? undefined
    : `${pluginFrameUrl(name, devices.selected)}${pluginFrameUrl(name, devices.selected).includes('?') ? '&' : '?'}lang=${encodeURIComponent(i18n.language)}`;

  // UI-03：仅当 iframe 实际 src 源与独立 sandboxOrigin 严格一致且异于宿主源时才允许 allow-same-origin
  const effectiveSandbox = useMemo(() => {
    if (srcdocHtml) {
      return { mode: 'opaque_srcdoc', sandboxAttr: 'allow-scripts', origin: 'null' };
    }
    if (sandboxCfg.mode === 'cross_origin_proxy' && rawSrc) {
      try {
        const resolved = new URL(rawSrc, hostOrigin || undefined);
        if (resolved.origin === sandboxCfg.origin && resolved.origin !== hostOrigin) {
          return sandboxCfg;
        }
      } catch {
        // 解析失败降级为无 allow-same-origin
      }
    }
    return { mode: 'opaque_srcdoc', sandboxAttr: 'allow-scripts', origin: 'null' };
  }, [srcdocHtml, sandboxCfg, rawSrc, hostOrigin]);

  useEffect(() => {
    if (!rpcNotice) return undefined;
    const timer = setTimeout(() => setRpcNotice(null), 2500);
    return () => clearTimeout(timer);
  }, [rpcNotice]);

  useEffect(() => {
    return () => {
      try {
        portRef.current?.close();
      } catch {
        // 忽略
      }
      portRef.current = null;
    };
  }, []);

  const performHandshake = (rotateNonce) => {
    const win = frameRef.current?.contentWindow;
    if (!win) return;
    if (rotateNonce) {
      nonceRef.current = genNonce();
    }
    try {
      portRef.current?.close();
    } catch {
      // 忽略
    }
    const channel = new MessageChannel();
    portRef.current = channel.port1;
    channel.port1.onmessage = (ev) => {
      const data = ev.data;
      if (!data || typeof data !== 'object' || data.nonce !== nonceRef.current) return;
      const reply = (payload) => {
        try {
          channel.port1.postMessage({ id: data.id, nonce: nonceRef.current, ...payload });
        } catch {
          // 忽略已关闭端口
        }
      };
      dispatchRpcRef.current?.(data, reply);
    };
    channel.port1.start();

    const ctx = buildHostContext({
      width: window.innerWidth,
      height: window.innerHeight,
      locale: i18n.language,
    });
    try {
      win.postMessage(
        { type: 'sep1865/init', nonce: nonceRef.current, hostContext: ctx },
        effectiveSandbox.mode === 'cross_origin_proxy' ? effectiveSandbox.origin : '*',
        [channel.port2]
      );
    } catch {
      // 忽略握手异常
    }
  };

  useEffect(() => {
    const dispatchRpc = async (data, reply) => {
      const { method, params } = data;
      if (typeof method !== 'string' || !method) {
        reply({ ok: false, error: 'INVALID_METHOD' });
        return;
      }
      try {
        if (method === 'ui/copyText') {
          const text = String(params?.text ?? '');
          if (navigator.clipboard?.writeText) {
            await navigator.clipboard.writeText(text);
            setRpcNotice('已复制沙箱内容');
            reply({ ok: true });
          } else {
            reply({ ok: false, error: 'CLIPBOARD_UNAVAILABLE' });
          }
          return;
        }
        if (method === 'ui/openExternal') {
          const u = new URL(String(params?.url ?? ''));
          if (u.protocol === 'https:' || u.protocol === 'http:') {
            setPendingExternal((prev) => {
              if (prev?.reply) prev.reply({ ok: false, error: 'USER_CANCELLED' });
              return { url: u.toString(), reply };
            });
          } else {
            reply({ ok: false, error: 'FORBIDDEN_PROTOCOL' });
          }
          return;
        }
        if (method.startsWith('workbench/')) {
          const res = await workbenchApi.mcpAppRpc(name, method, params || {});
          reply({ ok: true, result: res.result });
          return;
        }
        reply({ ok: false, error: 'RPC_METHOD_DENIED' });
      } catch (err) {
        reply({ ok: false, error: err.message || 'RPC_FAILED' });
      }
    };
    dispatchRpcRef.current = dispatchRpc;

    const onMessage = async (event) => {
      const win = frameRef.current?.contentWindow;
      if (!win || event.source !== win) return;
      // 支持沙箱就绪信号（sep1865/ready）重发握手，消除 load 时序竞争（R2-UI-05）
      if (
        event.data &&
        typeof event.data === 'object' &&
        event.data.type === 'sep1865/ready' &&
        (effectiveSandbox.origin === 'null'
          ? event.origin === 'null'
          : event.origin === effectiveSandbox.origin)
      ) {
        performHandshake(false);
        return;
      }
      if (
        !isValidSandboxMessage({
          event,
          expectedWindow: win,
          expectedNonce: nonceRef.current,
          expectedOrigin: effectiveSandbox.origin,
        })
      ) {
        return;
      }
      const { id } = event.data;
      const targetOrigin =
        effectiveSandbox.mode === 'cross_origin_proxy' ? effectiveSandbox.origin : '*';
      const reply = (payload) => {
        try {
          win.postMessage({ id, nonce: nonceRef.current, ...payload }, targetOrigin);
        } catch {
          // 忽略已卸载 iframe
        }
      };
      await dispatchRpc(event.data, reply);
    };

    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [name, effectiveSandbox.mode, effectiveSandbox.origin, i18n.language]);

  const loadKey = srcdocHtml ? `srcdoc:${name}:${srcdocHtml.length}` : `src:${rawSrc || name}`;

  const handleLoad = () => {
    const shouldRotate = lastLoadKeyRef.current !== loadKey;
    lastLoadKeyRef.current = loadKey;
    performHandshake(shouldRotate);
  };

  if (!srcdocHtml && (!p || p.incompatible)) {
    return (
      <Empty icon={Puzzle} title={t(p ? 'plugins.incompatible' : 'plugins.not_installed_here')}>
        {devices.multi && <Button onClick={() => navigate('/devices')}>{t('acct.computers')}</Button>}
        <Button variant="ghost" onClick={() => navigate('/')}>{t('proj.back')}</Button>
      </Empty>
    );
  }

  const title = srcdocHtml ? name : pickLocalized(p.title, i18n.language) || name;
  const src = rawSrc;

  return (
    <div className="plugin-sandbox-wrap">
      {!srcdocHtml && consoleHost.openClassic && (
        <div className="wb-ext-confirm">
          <span className="wb-ext-confirm-text small">{t(consoleHost.usb ? 'plugins.usb_hint' : 'plugins.classic_hint')}</span>
          <Button variant="ghost" onClick={consoleHost.openClassic}>{t('plugins.in_classic')}</Button>
        </div>
      )}
      {pendingExternal && (
        <div className="wb-ext-confirm" role="alertdialog" aria-label="确认打开外部链接">
          <div className="wb-ext-confirm-text">
            <strong>沙箱插件请求打开外部链接</strong>
            <code>{pendingExternal.url}</code>
          </div>
          <div className="wb-approval-actions">
            <Button
              onClick={() => {
                window.open(pendingExternal.url, '_blank', 'noopener,noreferrer');
                pendingExternal.reply({ ok: true });
                setPendingExternal(null);
              }}
            >
              允许打开
            </Button>
            <Button
              variant="plain"
              onClick={() => {
                pendingExternal.reply({ ok: false, error: 'USER_CANCELLED' });
                setPendingExternal(null);
              }}
            >
              取消
            </Button>
          </div>
        </div>
      )}
      {rpcNotice && (
        <button
          type="button"
          className="wb-toast"
          role="status"
          onClick={() => setRpcNotice(null)}
        >
          {rpcNotice}
        </button>
      )}
      <iframe
        ref={frameRef}
        key={src || name}
        className="plugin-frame"
        title={title}
        src={src}
        srcDoc={srcdocHtml ? buildHardenedSrcdoc(srcdocHtml) : undefined}
        sandbox={effectiveSandbox.sandboxAttr}
        referrerPolicy="no-referrer"
        onLoad={handleLoad}
      />
    </div>
  );
}
