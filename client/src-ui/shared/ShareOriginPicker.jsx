// 统一对外分享基址 Hook 与选择器组件（供 ChatShare、DocsView 共用）
import Select from './Select.jsx';
import { AlertTriangle, Globe, Settings } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceApi, rtcMode, selectedDevice } from './api.js';
import { useDevices } from './devices.jsx';
import { useRouter } from './router.jsx';
import { mergeShareOrigins, readSavedOrigin, saveOriginChoice } from './shareOrigin.js';

/**
 * 解析指定电脑（缺省为当前选中电脑）对外可达的分享基址列表。
 * 请求会自动经由 `deviceApi(targetDevice)` 路由到对应电脑（包括共享电脑）。
 */
export function useShareOrigins(device = null) {
  const devices = useDevices();
  const targetDevice = device ?? (rtcMode ? selectedDevice() : devices.selected);
  const devInfo = targetDevice ? devices.byId?.(targetDevice) : null;
  const sharedUrl = devInfo?.shared ? devInfo.url || null : null;
  const deviceKey = targetDevice || 'self';

  const [state, setState] = useState({
    loading: true,
    origins: [],
    feishuEnabled: false,
    deviceName: devInfo?.remark || devInfo?.name || '',
  });
  const [selected, setSelectedState] = useState('');

  useEffect(() => {
    let alive = true;
    const client = deviceApi(targetDevice);
    setState((s) => ({ ...s, loading: true }));
    client
      .get('/share/origins')
      .then((res) => {
        if (!alive) return;
        const browserOrigin = typeof window !== 'undefined' ? window.location.origin : '';
        const platformHost = rtcMode && typeof window !== 'undefined' ? window.location.hostname : '';
        const merged = mergeShareOrigins(res?.origins || [], {
          sharedUrl,
          browserOrigin,
          rtcMode,
          platformHost,
        });
        setState({
          loading: false,
          origins: merged,
          feishuEnabled: Boolean(res?.feishu_enabled),
          deviceName: devInfo?.remark || res?.device_name || devInfo?.name || '',
        });
        const saved = readSavedOrigin(deviceKey);
        const initial = merged.find((x) => x.origin === saved)?.origin || merged[0]?.origin || '';
        setSelectedState(initial);
      })
      .catch(() => {
        if (!alive) return;
        const browserOrigin = typeof window !== 'undefined' ? window.location.origin : '';
        const platformHost = rtcMode && typeof window !== 'undefined' ? window.location.hostname : '';
        const merged = mergeShareOrigins([], { sharedUrl, browserOrigin, rtcMode, platformHost });
        setState({
          loading: false,
          origins: merged,
          feishuEnabled: false,
          deviceName: devInfo?.remark || devInfo?.name || '',
        });
        setSelectedState(merged[0]?.origin || '');
      });
    return () => {
      alive = false;
    };
  }, [targetDevice, sharedUrl, deviceKey, devInfo?.remark, devInfo?.name]);

  const setSelected = (val) => {
    setSelectedState(val);
    if (val) saveOriginChoice(deviceKey, val);
  };

  const current = useMemo(() => state.origins.find((x) => x.origin === selected) || state.origins[0] || null, [state.origins, selected]);

  return {
    loading: state.loading,
    origins: state.origins,
    origin: current?.origin || '',
    current,
    setOrigin: setSelected,
    feishuEnabled: state.feishuEnabled,
    deviceName: state.deviceName,
    isSharedPc: Boolean(devInfo?.shared),
    noOrigin: !state.loading && state.origins.length === 0,
  };
}

export function originKindLabel(t, kind) {
  switch (kind) {
    case 'custom_https':
      return t('share.origin_custom_https');
    case 'direct_https':
      return t('share.origin_direct_https');
    case 'custom':
      return t('share.origin_custom');
    case 'shared_url':
      return t('share.origin_shared_url');
    case 'lan':
      return t('share.origin_lan');
    default:
      return kind;
  }
}

export default function ShareOriginPicker({ state, onCloseModal }) {
  const { t } = useTranslation();
  const { go } = useRouter();

  if (state.loading) {
    return <div className="share-origin-box small muted">{t('share.origin_loading')}</div>;
  }

  if (state.noOrigin) {
    return (
      <div className="share-origin-warn">
        <div className="share-origin-warn-head">
          <AlertTriangle size={15} aria-hidden="true" />
          <span>{t('share.origin_missing_title')}</span>
        </div>
        <p className="small muted" style={{ margin: '4px 0 8px' }}>
          {t('share.origin_missing_body')}
        </p>
        {!state.isSharedPc && (
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => {
              onCloseModal?.();
              go('/settings/connection');
            }}
          >
            <Settings size={13} aria-hidden="true" />
            {t('share.origin_go_settings')}
          </button>
        )}
      </div>
    );
  }

  return (
    <div className="share-origin-box">
      <div className="share-origin-head small">
        <span className="inline" style={{ gap: 6 }}>
          <Globe size={14} aria-hidden="true" />
          <strong>{t('share.origin_label')}</strong>
          {state.deviceName && (
            <span className="muted">
              · {state.deviceName}
              {state.isSharedPc ? ` (${t('share.origin_shared_badge')})` : ''}
            </span>
          )}
        </span>
        {state.current && (
          <span className={`share-origin-tag ${state.current.public ? 'is-public' : 'is-lan'}`}>
            {originKindLabel(t, state.current.kind)}
          </span>
        )}
      </div>
      {state.origins.length > 1 ? (
        <Select
          className="input share-origin-select"
          value={state.origin}
          onChange={(e) => state.setOrigin(e.target.value)}
          aria-label={t('share.origin_label')}
        >
          {state.origins.map((item) => (
            <option key={item.origin} value={item.origin}>
              {item.origin} ({originKindLabel(t, item.kind)})
            </option>
          ))}
        </Select>
      ) : (
        <div className="share-origin-single mono small">{state.origin}</div>
      )}
      {state.current && !state.current.public && (
        <p className="small muted" style={{ margin: '6px 0 0' }}>
          {t('share.origin_lan_tip')}
        </p>
      )}
    </div>
  );
}
