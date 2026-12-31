// 本地 CLI 直连（SDK ↔ API 协议桥）：
// 默认折叠为紧凑概览卡（不占版面）；点击「新建连接」在弹窗中按步骤选择云端账号、模型策略与直连地址，
// 生成一次性启动命令。已有密钥按有效/已停用分组呈现，支持随时吊销与断开活跃会话。
import { KeyRound, PlugZap, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from '../shared/api.js';
import { More } from '../shared/page.jsx';
import Select from '../shared/Select.jsx';
import { Button, Card, CopyButton, ErrorNote, Modal, Skeleton, useAction, useConfirm, useLoad, useToast } from '../shared/ui.jsx';

const CUSTOM_MODEL = '__custom__';
const TTL_OPTIONS = [
  ['', 'bridge.ttl_none'],
  ['3600', 'bridge.ttl_1h'],
  ['86400', 'bridge.ttl_24h'],
  ['604800', 'bridge.ttl_7d'],
  ['2592000', 'bridge.ttl_30d'],
];

function profileLabel(t, p) {
  const base = p.name?.trim() || (p.kind === 'official' ? t('bridge.profile_default_official') : p.id);
  const kind = p.kind === 'api' ? t('bridge.kind_api') : t('bridge.kind_official');
  return p.is_default ? `${base} (${kind} · ${t('bridge.is_default')})` : `${base} (${kind})`;
}

function originLabel(t, o) {
  const map = {
    public_https: t('bridge.origin_public'),
    lan_https: t('bridge.origin_lan_https'),
    lan_http: t('bridge.origin_lan_http'),
    current: t('bridge.origin_current'),
    local: t('bridge.origin_local'),
  };
  return `${map[o.kind] || o.kind} · ${o.url}`;
}

function IssueBridgeModal({ agent, agentTitle, profiles, origins, onClose }) {
  const { t } = useTranslation();
  const toast = useToast();
  const { busy, error: actError, run } = useAction();

  const [profileId, setProfileId] = useState('');
  const [modelPick, setModelPick] = useState('');
  const [customModel, setCustomModel] = useState('');
  const [origin, setOrigin] = useState(() => origins[0]?.url || '');
  const [label, setLabel] = useState('');
  const [ttl, setTtl] = useState('');
  const [maxRequests, setMaxRequests] = useState('');
  const [issued, setIssued] = useState(null);
  const close = () => {
    if (!busy) onClose(Boolean(issued));
  };

  const defaultProfile = useMemo(() => profiles.find((p) => p.is_default) ?? profiles[0] ?? null, [profiles]);
  const activeProfile = useMemo(
    () => (profileId ? profiles.find((p) => p.id === profileId) : defaultProfile),
    [profiles, profileId, defaultProfile],
  );
  const modelOptions = useMemo(() => activeProfile?.models ?? [], [activeProfile]);

  useEffect(() => {
    if (modelPick && modelPick !== CUSTOM_MODEL && !modelOptions.includes(modelPick)) {
      setModelPick('');
    }
  }, [modelOptions, modelPick]);

  const effectiveModel = modelPick === CUSTOM_MODEL ? customModel.trim() : modelPick;
  const defaultName = defaultProfile?.name?.trim() || t('bridge.profile_default_official');

  const handleIssue = async (e) => {
    e.preventDefault();
    if (busy) return;
    const req = {
      agent,
      label: label.trim(),
      profile_id: profileId || null,
      model: effectiveModel || null,
      ttl_secs: ttl ? Number(ttl) : null,
      max_requests: maxRequests.trim() ? Number(maxRequests.trim()) : null,
      origin: origin || null,
    };
    if (req.max_requests !== null && (!Number.isFinite(req.max_requests) || req.max_requests <= 0)) {
      toast(t('bridge.invalid_quota'), 'error');
      return;
    }
    const res = await run(() => api.post('/bridge/keys', req));
    if (res) {
      setIssued({
        ...res,
        accountSummary: profileId
          ? profileLabel(t, activeProfile ?? { id: profileId, name: profileId, kind: 'official' })
          : t('bridge.follow_default_account', { name: defaultName }),
        modelSummary: effectiveModel || t('bridge.follow_local_model'),
      });
      toast(t('bridge.issued_toast'));
    }
  };

  return (
    <Modal
      open
      title={issued ? t('bridge.issued_once_title') : t('bridge.modal_title', { agent: agentTitle })}
      onClose={close}
      className="bridge-modal"
    >
      {issued ? (
        <div className="bridge-issued-modal">
          <div className="bridge-badges">
            <span className="badge badge-warn">{t('bridge.issued_once_hint')}</span>
            <span className="badge">{t('bridge.badge_account', { name: issued.accountSummary })}</span>
            <span className="badge">{t('bridge.badge_model', { name: issued.modelSummary })}</span>
          </div>
          <div className="bridge-cmd-row">
            <pre className="mono small bridge-cmd">{issued.config?.shell}</pre>
            <CopyButton text={issued.config?.shell || ''} variant="primary" label={t('bridge.copy_cmd')} />
          </div>
          <More summary={t('bridge.raw_credentials')}>
            <div className="bridge-kv">
              <span className="small muted">Base URL</span>
              <div className="between" style={{ gap: 8 }}>
                <code className="mono small ellipsis">{issued.config?.base_url}</code>
                <CopyButton text={issued.config?.base_url || ''} />
              </div>
              <span className="small muted">API Key</span>
              <div className="between" style={{ gap: 8 }}>
                <code className="mono small ellipsis">{issued.token}</code>
                <CopyButton text={issued.token || ''} />
              </div>
            </div>
          </More>
          <div className="bridge-modal-foot">
            <Button variant="primary" onClick={close}>
              {t('bridge.done')}
            </Button>
          </div>
        </div>
      ) : (
        <form onSubmit={handleIssue} className="bridge-modal-form">
          <div className="bridge-field">
            <label className="small muted" htmlFor={`bridge-profile-${agent}`}>
              {t('bridge.account_label')}
            </label>
            <Select
              id={`bridge-profile-${agent}`}
              aria-label={t('bridge.account_label')}
              value={profileId}
              onChange={(e) => setProfileId(e.target.value)}
              disabled={busy}
            >
              <option value="">{t('bridge.follow_default_account', { name: defaultName })}</option>
              {profiles.map((p) => (
                <option key={p.id} value={p.id}>
                  {profileLabel(t, p)}
                </option>
              ))}
            </Select>
          </div>

          <div className="bridge-field">
            <label className="small muted" htmlFor={`bridge-model-${agent}`}>
              {t('bridge.model_label')}
            </label>
            <Select
              id={`bridge-model-${agent}`}
              aria-label={t('bridge.model_label')}
              value={modelPick}
              onChange={(e) => setModelPick(e.target.value)}
              disabled={busy}
            >
              <option value="">{t('bridge.follow_local_model')}</option>
              {modelOptions.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
              <option value={CUSTOM_MODEL}>{t('bridge.custom_model_option')}</option>
            </Select>
            {modelPick === CUSTOM_MODEL && (
              <input
                type="text"
                className="bridge-input"
                value={customModel}
                onChange={(e) => setCustomModel(e.target.value)}
                placeholder={t('bridge.custom_model_placeholder')}
                disabled={busy}
              />
            )}
          </div>

          {origins.length > 0 && (
            <div className="bridge-field">
              <label className="small muted" htmlFor={`bridge-origin-${agent}`}>
                {t('bridge.origin_label')}
              </label>
              <Select
                id={`bridge-origin-${agent}`}
                aria-label={t('bridge.origin_label')}
                value={origin}
                onChange={(e) => setOrigin(e.target.value)}
                disabled={busy}
              >
                {origins.map((o) => (
                  <option key={o.url} value={o.url}>
                    {originLabel(t, o)}
                  </option>
                ))}
              </Select>
            </div>
          )}

          <More summary={t('bridge.more_options')}>
            <div className="bridge-modal-more">
              <div className="bridge-field">
                <label className="small muted" htmlFor={`bridge-label-${agent}`}>
                  {t('bridge.label_label')}
                </label>
                <input
                  id={`bridge-label-${agent}`}
                  type="text"
                  className="bridge-input"
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                  placeholder={t('bridge.label_placeholder')}
                  disabled={busy}
                />
              </div>
              <div className="bridge-field">
                <label className="small muted" htmlFor={`bridge-ttl-${agent}`}>
                  {t('bridge.ttl_label')}
                </label>
                <Select
                  id={`bridge-ttl-${agent}`}
                  aria-label={t('bridge.ttl_label')}
                  value={ttl}
                  onChange={(e) => setTtl(e.target.value)}
                  disabled={busy}
                >
                  {TTL_OPTIONS.map(([val, key]) => (
                    <option key={val || 'none'} value={val}>
                      {t(key)}
                    </option>
                  ))}
                </Select>
              </div>
              <div className="bridge-field">
                <label className="small muted" htmlFor={`bridge-quota-${agent}`}>
                  {t('bridge.quota_label')}
                </label>
                <input
                  id={`bridge-quota-${agent}`}
                  type="number"
                  min="1"
                  className="bridge-input"
                  value={maxRequests}
                  onChange={(e) => setMaxRequests(e.target.value)}
                  placeholder={t('bridge.quota_placeholder')}
                  disabled={busy}
                />
              </div>
            </div>
          </More>

          <ErrorNote error={actError} />
          <div className="bridge-modal-foot">
            <Button type="button" variant="ghost" disabled={busy} onClick={close}>
              {t('action.cancel')}
            </Button>
            <Button type="submit" variant="primary" icon={KeyRound} busy={busy}>
              {t('bridge.issue_btn')}
            </Button>
          </div>
        </form>
      )}
    </Modal>
  );
}

function KeyRow({ k, busy, onRevoke }) {
  const { t } = useTranslation();
  const inactive = k.revoked || k.expired;
  const accountText = k.profile_missing
    ? t('bridge.profile_missing')
    : k.profile_id
      ? k.profile_name?.trim() || k.profile_id
      : t('bridge.account_default_short');
  const modelText = k.model || t('bridge.model_local_short');
  return (
    <li className={inactive ? 'bridge-row-off' : ''}>
      <div className="grow bridge-row-main">
        <div className="inline" style={{ gap: 6, flexWrap: 'wrap' }}>
          <b>{k.label}</b>
          <code className="mono small muted">{k.token_preview}</code>
          {k.revoked ? (
            <span className="badge">{t('bridge.status_revoked')}</span>
          ) : k.expired ? (
            <span className="badge badge-warn">{t('bridge.status_expired')}</span>
          ) : (
            <span className="badge badge-ok">{t('bridge.status_active')}</span>
          )}
        </div>
        <div className="bridge-row-meta small muted">
          <span className={k.profile_missing ? 'badge badge-warn' : ''}>
            {t('bridge.meta_account')}: {accountText}
          </span>
          <span>
            {t('bridge.meta_model')}: {modelText}
          </span>
          <span>
            {k.max_requests
              ? t('bridge.meta_usage_cap', { used: k.used_requests, max: k.max_requests })
              : t('bridge.meta_usage', { used: k.used_requests })}
          </span>
        </div>
      </div>
      {!k.revoked && (
        <Button
          variant="ghost"
          className="btn-sm"
          icon={Trash2}
          disabled={busy}
          aria-label={t('bridge.revoke')}
          onClick={() => onRevoke(k)}
        >
          {t('bridge.revoke')}
        </Button>
      )}
    </li>
  );
}

export default function LocalCliBridgeCard({ agent }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const [meta, error, reload] = useLoad(() => api.get('/bridge/meta'), [agent]);
  const { busy, error: actError, run } = useAction();
  const [creating, setCreating] = useState(false);

  const profiles = useMemo(() => meta?.profiles?.[agent] ?? [], [meta, agent]);
  const origins = useMemo(() => meta?.origins ?? [], [meta]);
  const allKeys = useMemo(
    () => (meta?.keys ?? []).filter((k) => k.agent === agent).slice().reverse(),
    [meta, agent],
  );
  const activeKeys = useMemo(() => allKeys.filter((k) => !k.revoked && !k.expired), [allKeys]);
  const inactiveKeys = useMemo(() => allKeys.filter((k) => k.revoked || k.expired), [allKeys]);
  const sessions = useMemo(
    () => (meta?.sessions ?? []).filter((s) => s.agent === agent),
    [meta, agent],
  );

  useEffect(() => {
    setCreating(false);
  }, [agent]);

  const handleRevoke = async (k) => {
    const ok = await confirm({
      title: t('bridge.revoke_title'),
      body: t('bridge.revoke_body', { label: k.label }),
      confirm: t('bridge.revoke'),
      danger: true,
    });
    if (!ok) return;
    const res = await run(() => api.del(`/bridge/keys/${encodeURIComponent(k.id)}`));
    if (res) {
      reload();
      toast(t('bridge.revoked_toast'));
    }
  };

  const handleCloseSession = async (s) => {
    const res = await run(() => api.del(`/bridge/sessions/${encodeURIComponent(s.id)}`));
    if (res) {
      reload();
      toast(t('bridge.session_closed'));
    }
  };

  if (error) return <ErrorNote error={error} />;
  if (!meta) return <Skeleton height={84} />;

  const agentTitle = agent === 'claude' ? 'Claude Code' : 'Codex';

  return (
    <>
      <Card
        title={
          <span className="agent-title">
            <PlugZap size={16} aria-hidden="true" />
            {t('bridge.title', { agent: agentTitle })}
            {activeKeys.length > 0 && (
              <span className="badge badge-ok">{t('bridge.active_count', { count: activeKeys.length })}</span>
            )}
            {sessions.length > 0 && (
              <span className="badge">{t('bridge.sessions_count', { count: sessions.length })}</span>
            )}
          </span>
        }
        actions={
          <span className="inline" style={{ gap: 6 }}>
            {(allKeys.length > 0 || sessions.length > 0) && (
              <Button variant="ghost" className="btn-sm" icon={RefreshCw} disabled={busy} aria-label={t('bridge.refresh')} onClick={reload} />
            )}
            <Button variant="secondary" className="btn-sm" icon={Plus} disabled={busy} onClick={() => setCreating(true)}>
              {t('bridge.new_btn')}
            </Button>
          </span>
        }
      >
        <p className="muted small" style={{ margin: 0 }}>
          {t('bridge.intro', { agent: agentTitle })}
        </p>
        <ErrorNote error={actError} />

        {activeKeys.length > 0 && (
          <ul className="list bridge-list">
            {activeKeys.map((k) => (
              <KeyRow key={k.id} k={k} busy={busy} onRevoke={handleRevoke} />
            ))}
          </ul>
        )}

        {sessions.length > 0 && (
          <div className="bridge-section">
            <div className="small muted" style={{ marginBottom: 6 }}>
              {t('bridge.sessions_heading', { count: sessions.length })}
            </div>
            <ul className="list">
              {sessions.map((s) => (
                <li key={s.id}>
                  <div className="grow bridge-row-main">
                    <div className="inline" style={{ gap: 6, flexWrap: 'wrap' }}>
                      <code className="mono small">{s.id}</code>
                      <span className="badge">{s.model}</span>
                      {s.pending_tools > 0 && (
                        <span className="badge badge-warn">{t('bridge.pending_tools', { count: s.pending_tools })}</span>
                      )}
                    </div>
                    <div className="bridge-row-meta small muted">
                      <span>{t('bridge.session_turns', { count: s.turns })}</span>
                      <span>{t('bridge.session_idle', { secs: s.last_active_secs_ago })}</span>
                    </div>
                  </div>
                  <Button variant="ghost" className="btn-sm" disabled={busy} onClick={() => handleCloseSession(s)}>
                    {t('bridge.disconnect')}
                  </Button>
                </li>
              ))}
            </ul>
          </div>
        )}

        {inactiveKeys.length > 0 && (
          <More summary={t('bridge.inactive_keys_heading', { count: inactiveKeys.length })}>
            <ul className="list">
              {inactiveKeys.map((k) => (
                <KeyRow key={k.id} k={k} busy={busy} onRevoke={handleRevoke} />
              ))}
            </ul>
          </More>
        )}
      </Card>

      {creating && (
        <IssueBridgeModal
          agent={agent}
          agentTitle={agentTitle}
          profiles={profiles}
          origins={origins}
          onClose={(issued) => {
            setCreating(false);
            if (issued) reload();
          }}
        />
      )}
    </>
  );
}
