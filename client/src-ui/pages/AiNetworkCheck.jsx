// OpenAI / Claude / Gemini 域名连通性与 Cloudflare / 风控 / 地区封锁检测卡片。
// 后端见 src/ai_net_check.rs（POST /api/ai/network-check）：401 未认证算连通正常，区分 CF 验证、地区封锁、风控限流与网络不通。
import { CircleCheck, Globe, RefreshCw, ShieldAlert, TriangleAlert, WifiOff } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { Button, Card, Note, Time, useToast } from '../shared/ui.jsx';

const PROVIDER_LABELS = {
  openai: 'OpenAI / Codex',
  claude: 'Anthropic / Claude',
  gemini: 'Google / Gemini',
};

function StatusBadge({ item, t }) {
  switch (item.status) {
    case 'ok':
      return (
        <span className="badge badge-ok" title={item.http_status ? `HTTP ${item.http_status}` : ''}>
          <CircleCheck size={12} aria-hidden="true" /> {t('ai_net.status_ok')}
        </span>
      );
    case 'blocked_cf':
      return (
        <span className="badge badge-danger">
          <ShieldAlert size={12} aria-hidden="true" /> {t('ai_net.status_cf')}
        </span>
      );
    case 'blocked_region':
      return (
        <span className="badge badge-danger">
          <ShieldAlert size={12} aria-hidden="true" /> {t('ai_net.status_region')}
        </span>
      );
    case 'blocked_risk':
      return (
        <span className="badge badge-warn">
          <TriangleAlert size={12} aria-hidden="true" /> {t('ai_net.status_risk')}
        </span>
      );
    default:
      return (
        <span className="badge badge-danger">
          <WifiOff size={12} aria-hidden="true" /> {t('ai_net.status_unreachable')}
        </span>
      );
  }
}

export default function AiNetworkCheck({ id = 'ai-network-check' }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const [data, setData] = useState(null);

  const run = async () => {
    setBusy(true);
    try {
      setData(await api.post('/ai/network-check'));
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };

  const groups = data?.items
    ? ['openai', 'claude', 'gemini'].map((p) => ({
        provider: p,
        label: PROVIDER_LABELS[p],
        items: data.items.filter((x) => x.provider === p),
      }))
    : [];

  const hasBlocked = data?.items?.some((x) => x.status !== 'ok');

  return (
    <Card
      id={id}
      title={t('ai_net.title')}
      desc={t('ai_net.intro')}
      action={
        <Button className="btn-sm" icon={busy ? undefined : data ? RefreshCw : Globe} busy={busy} onClick={run}>
          {busy ? t('ai_net.checking') : data ? t('ai_net.recheck') : t('ai_net.check')}
        </Button>
      }
    >
      {!data && !busy && <p className="small muted">{t('ai_net.empty_hint')}</p>}
      {data && (
        <div className="stack-sm">
          {hasBlocked && <Note kind="warn">{t('ai_net.blocked_tip')}</Note>}
          {groups.map((g) => (
            <div key={g.provider} className="stack-xs">
              <div className="small muted" style={{ fontWeight: 600 }}>{g.label}</div>
              {g.items.map((item) => (
                <div
                  key={item.domain}
                  className="between"
                  style={{
                    gap: '8px',
                    padding: '6px 10px',
                    borderRadius: '8px',
                    background: 'var(--bg-subtle, rgba(128,128,128,0.06))',
                    flexWrap: 'wrap',
                  }}
                >
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 }}>
                    <code className="mono small">{item.domain}</code>
                    {item.http_status && <span className="mono small muted">HTTP {item.http_status}</span>}
                    {item.cf_colo && (
                      <span className="mono small muted" title={item.cf_ray ? `CF-Ray: ${item.cf_ray}` : undefined}>
                        CF:{item.cf_colo}
                      </span>
                    )}
                    {item.reason && item.status !== 'ok' && (
                      <span className="small muted">({t(`ai_net.reason.${item.reason}`, { defaultValue: item.reason })})</span>
                    )}
                  </div>
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                    <span className="mono small muted">{item.latency_ms}ms</span>
                    <StatusBadge item={item} t={t} />
                  </div>
                </div>
              ))}
            </div>
          ))}
          {data.checked_at && (
            <p className="small muted">
              {t('ai_net.checked_at')} <Time value={new Date(data.checked_at).toISOString()} only="relative" />
            </p>
          )}
        </div>
      )}
    </Card>
  );
}
