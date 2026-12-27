import { TranslatorLanguage } from './TranslatorLanguage.jsx';
import { useCallback, useEffect, useState } from 'react';
import { Languages, CheckCircle2, AlertTriangle, ExternalLink, LogOut, RefreshCw } from 'lucide-react';
import { Button, Card, ErrorNote, Field, Row, Note, PasswordInput, Seg, Switch, useToast } from '../shared/ui.jsx';
import Select from '../shared/Select.jsx';
import { useTranslation as useT } from 'react-i18next';
import { translatorApi, publishMode, useDisplayMode } from '../shared/translator.js';
import { ApiError } from '../shared/api.js';

export function TranslatorSettings() {
  const { t, i18n } = useT();
  const toast = useToast();
  const isZh = i18n?.language?.startsWith('zh');

  const [data, setData] = useState(null);
  const [cfg, setCfg] = useState(null);
  const mode = useDisplayMode(cfg?.display_mode);
  const [apiKey, setApiKey] = useState('');
  const [apiKeyDirty, setApiKeyDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState(null);
  const [err, setErr] = useState(null);

  // OAuth flow state
  const [oauthStarting, setOauthStarting] = useState(false);
  const [callbackInput, setCallbackInput] = useState('');
  const [callbackBusy, setCallbackBusy] = useState(false);
  const [showAdvancedBlocks, setShowAdvancedBlocks] = useState(false);

  const load = useCallback(async () => {
    setErr(null);
    try {
      const res = await translatorApi.getConfig();
      if (!res?.config || typeof res.config !== 'object' || Array.isArray(res.config) ||
          !Array.isArray(res.presets) || !Array.isArray(res.languages)) {
        throw new ApiError(0, 'INTERNAL');
      }
      setData(res);
      setCfg({ ...res.config, display_mode: res.config.display_mode === "bilingual" ? "bilingual" : "translated" });
      setErr(null);
    } catch (e) {
      setErr(e);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  // Poll OAuth status while browser login is running (bounded to 10 min with unmount guard)
  const [oauthPollErr, setOauthPollErr] = useState(null);
  useEffect(() => {
    if (data?.oauth?.state !== 'running') {
      setOauthPollErr(null);
      return;
    }
    let alive = true;
    let ticks = 0;
    let failCount = 0;
    const timer = setInterval(async () => {
      ticks += 1;
      if (ticks > 300) {
        clearInterval(timer);
        if (alive) setOauthPollErr(t('translator.oauth_timeout'));
        return;
      }
      try {
        const st = await translatorApi.oauthStatus();
        if (!alive) return;
        failCount = 0;
        setOauthPollErr(null);
        if (st.state === 'ok') {
          const res = await translatorApi.getConfig();
          if (!alive) return;
          clearInterval(timer);
          toast(t('translator.oauth_done'));
          setData(res);
        } else {
          setData(prev => prev ? { ...prev, oauth: st } : prev);
          if (st.state !== 'running') clearInterval(timer);
        }
      } catch (e) {
        failCount += 1;
        if (alive && failCount >= 3) {
          setOauthPollErr(e?.message || t('translator.oauth_poll_failed'));
        }
      }
    }, 2000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [data?.oauth?.state, load, toast, t]);

  const persist = async (nextCfg, keyOverride, saveProvider = false, previousMode = null) => {
    const { provider_preset, auth_mode, base_url, model } = data.config;
    const payload = saveProvider ? nextCfg : { ...nextCfg, provider_preset, auth_mode, base_url, model };
    setSaving(true);
    setErr(null);
    try {
      const res = await translatorApi.saveConfig(payload, keyOverride);
      setData(res);

      if (saveProvider) setCfg(res.config);
      if (keyOverride !== undefined) {
        setApiKey('');
        setApiKeyDirty(false);
      }
      toast(t('translator.saved'));
    } catch (e) {
      if (previousMode) publishMode(previousMode);
      if (!saveProvider) setCfg(previous => ({ ...data.config, provider_preset: previous.provider_preset, auth_mode: previous.auth_mode, base_url: previous.base_url, model: previous.model }));
      setErr(e);
    } finally {
      setSaving(false);
    }
  };

  if (!cfg || !data) {
    return (
      <Card id="translator" title={t('translator.title')}>
        {err ? <>
          {err.status === 404 ? <p className="muted" role="status">{t('translator.unavailable')}</p> : <ErrorNote error={err} />}
          <Button variant="ghost" icon={RefreshCw} onClick={load}>{t('crash.retry')}</Button>
        </> : <p className="muted" role="status">{t('translator.loading')}</p>}
      </Card>
    );
  }

  const presets = data.presets || [];
  const languages = data.languages || [];
  const egress = data.egress || {};
  const oauth = data.oauth || {};
  const activePreset = presets.find((p) => p.id === cfg.provider_preset) || presets[0];

  const langLabel = (code) => {
    const item = languages.find((l) => l.code === code);
    if (!item) return code;
    return isZh ? `${item.zh_name} (${item.code})` : `${item.en_name} (${item.code})`;
  };

  const handlePresetChange = (presetId) => {
    const p = presets.find((x) => x.id === presetId);
    if (!p) return;
    const next = {
      ...cfg,
      provider_preset: p.id,
      auth_mode: p.auth_mode,
      base_url: p.id === 'custom' ? cfg.base_url : p.base_url,
      model: p.id === 'custom' ? cfg.model : p.default_model,
    };
    setCfg(next);
    setApiKey('');
    setApiKeyDirty(false);
    setTestResult(null);
  };

  const savedCfg = data.config || {};
  const isProviderDirty =
    apiKeyDirty ||
    cfg.provider_preset !== savedCfg.provider_preset ||
    cfg.auth_mode !== savedCfg.auth_mode ||
    (cfg.base_url || '') !== (savedCfg.base_url || '') ||
    (cfg.model || '') !== (savedCfg.model || '');

  const savedPreset = presets.find(p => p.id === savedCfg.provider_preset);
  const auto = egress.country_code
    ? t('translator.lang_auto_detected', { country: egress.country_code, lang: langLabel(egress.lang) })
    : t('translator.lang_auto_pending', { lang: langLabel(egress.lang || 'en') });
  const languageProps = { data, langLabel, isZh };
  const update = patch => {
    const next = { ...cfg, ...patch };
    setCfg(next);
    if (patch.display_mode) publishMode(patch.display_mode);
    persist(next, undefined, false, patch.display_mode ? mode : null);
  };

  const handleTest = async () => {
    setTesting(true);
    setTestResult(null);
    try {
      const res = await translatorApi.testConnection(cfg, apiKeyDirty ? apiKey : undefined);
      setTestResult(res);
    } catch (e) {
      setTestResult({ ok: false, error: e?.message || t('translator.test_failed_default') });
    } finally {
      setTesting(false);
    }
  };

  const handleOAuthStart = async () => {
    setOauthStarting(true);
    setErr(null);
    try {
      const st = await translatorApi.oauthStart();
      setData((prev) => (prev ? { ...prev, oauth: st } : prev));
      if (st.auth_url) {
        window.open(st.auth_url, '_blank', 'noopener,noreferrer');
      }
    } catch (e) {
      setErr(e);
    } finally {
      setOauthStarting(false);
    }
  };

  const handleOAuthCallback = async () => {
    if (!callbackInput.trim()) return;
    setCallbackBusy(true);
    setErr(null);
    try {
      const st = await translatorApi.oauthCallback(callbackInput.trim());
      setData((prev) => (prev ? { ...prev, oauth: st } : prev));
      setCallbackInput('');
      toast(t('translator.oauth_done'));
      setData(await translatorApi.getConfig());
    } catch (e) {
      setErr(e);
    } finally {
      setCallbackBusy(false);
    }
  };

  const handleOAuthLogout = async () => {
    try {
      const st = await translatorApi.oauthLogout();
      setData((prev) => (prev ? { ...prev, oauth: st } : prev));
      toast(t('translator.oauth_logged_out'));
      setData(await translatorApi.getConfig());
    } catch (e) {
      setErr(e);
    }
  };

  const toggleBlock = (k) => (v) => {
    const next = { ...cfg, blocks: { ...cfg.blocks, [k]: v } };
    setCfg(next);
    persist(next);
  };

  return (
    <Card
      id="translator"
      title={
        <span className="tr-card-title">
          <Languages size={16} aria-hidden="true" />
          {t('translator.title')}
        </span>
      }
    >
      <ErrorNote error={err} />
      <p className="muted" style={{ marginTop: 0, marginBottom: 12 }}>
        {t('translator.desc')}
      </p>

      <div className="tr-current">
        <strong>{t('translator.current')}</strong> · {savedCfg.enabled ? data.ready ? t('translator.status_ready') : t('translator.status_unconfigured') : t('translator.disabled')}
        <div>{(isZh ? savedPreset?.name_zh : savedPreset?.name_en) || savedCfg.provider_preset}
          {savedCfg.auth_mode === 'chatgpt_oauth' && oauth.email && <> · {oauth.email}</>} · {savedCfg.model}
        </div>
        <code>POST {data.responses_url || savedCfg.base_url}</code>
        {isProviderDirty && <small>{t('translator.draft')}</small>}
      </div>

      <fieldset disabled={saving} style={{ border: 0, padding: 0, margin: 0, minWidth: 0 }}>
        <Row label={t('translator.enable')} hint={t('translator.enable_hint')}>
          <Switch checked={Boolean(cfg.enabled)} onChange={enabled => update({ enabled })} label={t('translator.enable')} />
        </Row>

        <Row label={t('translator.target_lang')} hint={t('translator.target_lang_hint')}>
          <TranslatorLanguage {...languageProps} label={t('translator.target_lang')} auto={auto}
            value={cfg.target_lang_mode === 'manual' ? cfg.manual_target_lang : 'auto'}
            onChange={v => update(v === 'auto' ? { target_lang_mode: 'auto' } : { target_lang_mode: 'manual', manual_target_lang: v })} />
        </Row>

        {data.v6_leak && (
          <Note kind="warn">
            <AlertTriangle size={14} aria-hidden="true" /> {t('translator.v6_leak_warning')}
          </Note>
        )}

        <Row label={t('translator.user_lang')} hint={t('translator.user_lang_hint')}>
          <TranslatorLanguage {...languageProps} label={t('translator.user_lang')}
            value={cfg.user_lang} onChange={user_lang => update({ user_lang })} />
        </Row>

        <Row label={t('translator.display_mode')} hint={t('translator.display_mode_hint')}>
          <Seg
            value={mode} disabled={saving}
            label={t('translator.display_mode')}
            onChange={display_mode => update({ display_mode })}
            options={[
              ['translated', t('translator.mode_translated')],
              ['bilingual', t('translator.mode_bilingual')],
            ]}
          />
        </Row>

        <div className="tr-example" aria-live="polite">
          <small>{t('translator.preview')}</small>
          <div>已修复登录问题，所有测试均已通过。</div>
          {mode === 'bilingual' && <div className="tr-original-box">
            The login issue is fixed. All tests passed.
          </div>}
        </div>

        <Row label={t('translator.fail_policy')} hint={t('translator.fail_policy_hint')}>
          <Seg
            value={cfg.fail_policy || 'block'}
            label={t('translator.fail_policy')}
            onChange={fail_policy => update({ fail_policy })}
            options={[
              ['block', t('translator.fail_block')],
              ['fallback_original', t('translator.fail_fallback')],
            ]}
          />
        </Row>

        <div className="tr-provider-box">
          <Field label={t('translator.provider_preset')}>
            <Select
              value={cfg.provider_preset || 'chatgpt_oauth'}
              onChange={(e) => handlePresetChange(e.target.value)}
              options={presets.map((p) => [p.id, isZh ? p.name_zh : p.name_en])}
              aria-label={t('translator.provider_preset')}
            />
          </Field>

          {cfg.auth_mode === 'chatgpt_oauth' ? (
            <div className="tr-oauth-box">
              {oauth.has_token ? (
                <div className="tr-oauth-status">
                  <CheckCircle2 size={15} className="tr-ok-icon" aria-hidden="true" />
                  <span className="grow">
                    {t('translator.oauth_connected', { email: oauth.email || 'ChatGPT' })}
                  </span>
                  <Button variant="plain" size="sm" onClick={handleOAuthLogout}>
                    <LogOut size={13} aria-hidden="true" /> {t('translator.oauth_logout')}
                  </Button>
                </div>
              ) : (
                <div className="tr-oauth-status">
                  <span className="muted grow">{t('translator.oauth_not_connected')}</span>
                  <Button busy={oauthStarting} onClick={handleOAuthStart}>
                    <ExternalLink size={14} aria-hidden="true" /> {t('translator.oauth_login')}
                  </Button>
                </div>
              )}

              {oauth.state === 'running' && oauth.auth_url && (
                <div className="tr-oauth-running">
                  <p className="muted" style={{ margin: '6px 0' }}>
                    {t('translator.oauth_waiting')}{' '}
                    <a href={oauth.auth_url} target="_blank" rel="noopener noreferrer">
                      {t('translator.oauth_open_again')}
                    </a>
                  </p>
                  <div className="tr-oauth-paste">
                    <input
                      className="input grow"
                      value={callbackInput}
                      onChange={(e) => setCallbackInput(e.target.value)}
                      placeholder={t('translator.oauth_paste_placeholder')}
                      aria-label={t('translator.oauth_paste_placeholder')}
                    />
                    <Button variant="secondary" size="sm" busy={callbackBusy} disabled={!callbackInput.trim()} onClick={handleOAuthCallback}>
                      {t('translator.oauth_submit_callback')}
                    </Button>
                  </div>
                </div>
              )}
              {(oauth.error || oauthPollErr) && <Note kind="error">{oauth.error || oauthPollErr}</Note>}
            </div>
          ) : (
            <>
              <Field label={t('translator.base_url')}>
                <input
                  className="input"
                  value={cfg.base_url || ''}
                  onChange={(e) => { setTestResult(null); setCfg({ ...cfg, base_url: e.target.value }); }}
                  placeholder="https://api.openai.com/v1"
                />
              </Field>
              <Field
                label={t('translator.api_key')}
                hint={data.has_api_key && !apiKeyDirty ? t('translator.api_key_saved_hint') : undefined}
              >
                <PasswordInput
                  value={apiKey}
                  onChange={(e) => {
                    setApiKey(e.target.value);
                    setApiKeyDirty(true);
                  }}
                  placeholder={data.has_api_key ? t('translator.api_key_placeholder_saved') : 'sk-...'}
                />
              </Field>
            </>
          )}

          <Field label={t('translator.model')}>
            <input
              className="input"
              list="translator-model-list"
              value={cfg.model || ''}
              onChange={(e) => { setTestResult(null); setCfg({ ...cfg, model: e.target.value }); }}
              placeholder={activePreset?.default_model || 'gpt-4.1-mini'}
            />
            <datalist id="translator-model-list">
              {(activePreset?.suggested_models || []).map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
          </Field>

          <div className="tr-provider-acts">
            <Button busy={saving} onClick={() => persist(cfg, apiKeyDirty ? apiKey : undefined, true)}>
              {t('action.save')}{isProviderDirty ? ' *' : ''}
            </Button>
            <Button variant="secondary" busy={testing} onClick={handleTest}>
              <RefreshCw size={13} aria-hidden="true" /> {t('translator.test_btn')}
            </Button>
          </div>

          {testResult && (
            <Note kind={testResult.ok ? 'ok' : 'error'}>
              {testResult.ok
                ? t('translator.test_ok', {
                    ms: testResult.latency_ms,
                    lang: (testResult.target_lang || '').toUpperCase(),
                    sample: testResult.sample_output,
                  })
                : t('translator.test_fail', { error: testResult.error })}
            </Note>
          )}
        </div>

      </fieldset>
      <div className="tr-adv-toggle">
        <button
          type="button"
          className="btn btn-plain btn-sm"
          aria-expanded={showAdvancedBlocks}
          onClick={() => setShowAdvancedBlocks((x) => !x)}
        >
          {showAdvancedBlocks ? t('translator.hide_blocks') : t('translator.show_blocks')}
        </button>
      </div>

      {showAdvancedBlocks && (
        <div className="tr-blocks-grid">
          {[
            ['assistant_text', 'translator.blk_assistant'],
            ['plan', 'translator.blk_plan'],
            ['questions', 'translator.blk_questions'],
            ['todos', 'translator.blk_todos'],
            ['subagent', 'translator.blk_subagent'],
            ['tool_descriptions', 'translator.blk_tools'],
            ['summary_and_notices', 'translator.blk_summary'],
            ['thinking_on_expand', 'translator.blk_thinking'],
          ].map(([k, i18nKey]) => (
            <Row key={k} label={t(i18nKey)}>
              <Switch disabled={saving} checked={Boolean(cfg.blocks?.[k])} onChange={toggleBlock(k)} label={t(i18nKey)} />
            </Row>
          ))}
        </div>
      )}

    </Card>
  );
}
