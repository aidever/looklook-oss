// A single draft holds the engine and account. Browsing providers must never
// switch the active conversation, change the machine default or start a turn.
import { ChevronDown, CircleAlert } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceApi } from '../shared/api.js';
import { useAssistantDevice } from '../shared/assistantDevice.jsx';
import { LaunchIcon } from '../shared/brands.jsx';
import { useDevices } from '../shared/devices.jsx';
import { errorText } from '../shared/i18n.js';
import { useRouter } from '../shared/router.jsx';
import Select from '../shared/Select.jsx';
import { Button, Modal, Note, Skeleton, useToast } from '../shared/ui.jsx';
import { KindIcon, profileName } from './ClaudeProfiles.jsx';
import './AssistantProfile.css';

const anchors = { claude: 'claude-accounts', codex: 'codex-profiles', agy: 'agy-accounts' };

export function useProfileChoice(state, engine, enabled = true) {
  const { selected: device } = useAssistantDevice();
  const entry = state.engines?.find((e) => e.id === engine);
  const binding = entry?.brain_profile;
  // An old server would silently discard a new field. Keep the legacy flow
  // rather than showing a profile that this device cannot honor.
  const supported = !!binding;
  const [draft, setDraft] = useState({});
  const [data, setData] = useState(null);
  const [retry, retryLoad] = useState(0);
  const reload = () => retryLoad((n) => n + 1);
  const key = JSON.stringify([device, engine, retry]);
  useEffect(() => {
    if (!enabled || !supported) return undefined;
    let current = true;
    deviceApi(device).get(`/${engine}-profiles`).then(
      (result) => {
        if (current) setData({ key, ...result });
      },
      (error) => {
        if (current) setData({ key, error });
      },
    );
    window.addEventListener('ll-profiles-changed', reload);
    return () => {
      current = false;
      window.removeEventListener('ll-profiles-changed', reload);
    };
  }, [key, device, engine, enabled, supported]);
  const catalog = data?.key === key ? data : null;
  const selected = draft[engine] ?? binding?.selected ?? '';
  const profiles = catalog?.profiles ?? [];
  const target = profiles.find((p) => p.id === (selected || catalog?.default));
  const ready = !supported || (!!target && !(target.kind === 'api' && target.key_set === false));
  const changed = selected !== (binding?.selected ?? '') || (!!target && binding?.active !== target.id);
  const fields = supported ? { brain_profile: selected, expected_brain: state.brain ?? '' } : {};
  const accepted = (r) => !supported || (!!r?.brain && r.settings?.engine === engine &&
    r.brain_profile?.selected === (selected || null) && r.brain_profile?.active === target?.id && !r.brain_profile?.unavailable);
  return {
    engine, device, binding, supported, selected, changed, ready, fields, accepted, target,
    profiles, catalog, reload, choose: (value) => setDraft((old) => ({ ...old, [engine]: value })),
  };
}

export function AssistantProfileField({ choice, disabled }) {
  const { t } = useTranslation();
  const devices = useDevices();
  const { navigate } = useRouter();
  const { engine, device, supported, catalog, profiles, selected, ready, choose, reload } = choice;
  if (!supported) return null;
  const name = (p) => profileName(t, p, engine);
  const def = profiles.find((p) => p.id === catalog?.default);
  const options = [
    ['', t('asst.identity.follow'), { hint: def ? name(def) : t('asst.identity.missing') }],
    ...profiles.map((p) => {
      const missingKey = p.kind === 'api' && p.key_set === false;
      const kind = t(p.kind === 'api' ? 'asst.defaults_account_api' : 'asst.identity.official');
      const hint = [kind, p.id === def?.id && t('cprof.default'), missingKey && t('asst.identity.key')].filter(Boolean).join(' · ');
      return [p.id, <span key={p.id} className="asst-opt"><KindIcon p={p} /><span className="ellipsis">{name(p)}</span></span>, { hint, disabled: missingKey }];
    }),
  ];
  const manage = () => {
    if (device && devices.multi && devices.selected !== device) devices.select(device);
    navigate(`/ai#${anchors[engine]}`);
  };
  return (
    <div className="asst-profile-field">
      <div className="asst-profile-line">
        <b>{t('asst.identity.label')}</b>
        <button type="button" className="btn btn-plain btn-sm" onClick={manage} disabled={disabled}>{t('cprof.manage')}</button>
      </div>
      {!catalog ? <Skeleton height={42} /> : catalog.error ? (
        <Note kind="error">{errorText(t, catalog.error)} <button type="button" className="btn btn-sm" onClick={reload}>{t('asst.desk.retry')}</button></Note>
      ) : (
        <>
          <Select value={selected} disabled={disabled} options={options} placeholder={t('asst.identity.missing')} aria-label={t('asst.identity.label')} onChange={(e) => choose(e.target.value)} />
          {!ready ? <Note kind="error">{t('asst.identity.missing')}</Note> : (
            <p className="muted asst-small">
              {selected ? t('asst.identity.fixed') : t('asst.identity.default', { name: def ? name(def) : '' })}
            </p>
          )}
        </>
      )}
    </div>
  );
}

function ProfileDialog({ state, options, current, onClose, onChange }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [engine, setEngine] = useState(current);
  const choice = useProfileChoice(state, engine);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => setError(''), [engine, choice.selected]);
  const switching = current !== engine;
  const currentBinding = state.engines.find((e) => e.id === current)?.brain_profile;
  const blocked = currentBinding?.busy || choice.binding?.busy;
  const canApply = choice.supported && choice.ready && !blocked && (switching || choice.changed);
  const save = async () => {
    if (!canApply || busy) return;
    setBusy(true);
    setError('');
    try {
      const response = await deviceApi(choice.device).put('/assistant/settings', { engine, ...choice.fields });
      if (!choice.accepted(response)) {
        setError(t('asst.identity.unconfirmed'));
        return;
      }
      window.dispatchEvent(new CustomEvent(`ll-chat-profile:${response.brain}`));
      toast(t('asst.identity.saved', { name: profileName(t, choice.target, engine) }), 'success');
      onClose();
    } catch (e) {
      setError(errorText(t, e));
      choice.reload();
    } finally {
      setBusy(false);
      onChange();
    }
  };
  return (
    <Modal open title={t('asst.identity.title')} onClose={() => !busy && onClose()} className="asst-profile-dialog">
      <Select value={engine} disabled={busy} options={options} aria-label={t('asst.engine')} onChange={(e) => { setEngine(e.target.value); setError(''); }} />
      <AssistantProfileField choice={choice} disabled={busy} />
      {blocked ? <Note>{t('asst.identity.busy')}</Note> : (switching || choice.changed) && choice.ready && (
        <p className="asst-profile-context">{t(switching ? 'asst.identity.engine_change' : `asst.identity.${engine}`)}</p>
      )}
      {error && <Note kind="error">{error}</Note>}
      <div className="modal-actions">
        <Button variant="ghost" disabled={busy} onClick={onClose}>{t('action.cancel')}</Button>
        <Button busy={busy} disabled={!canApply} onClick={save}>{busy ? t('asst.identity.saving') : t('asst.identity.apply')}</Button>
      </div>
    </Modal>
  );
}

export function AssistantIdentity({ state, options, current, name, onChange }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const event = `ll-chat-profile:${state.brain}`;
    window.addEventListener(event, onChange);
    return () => window.removeEventListener(event, onChange);
  }, [state.brain, onChange]);
  const binding = state.engines.find((e) => e.id === current)?.brain_profile;
  const label = binding.unavailable ? t('asst.identity.missing_short')
    : binding.selected ? profileName(t, { id: binding.selected, name: binding.name }, current) : t('asst.identity.follow');
  const title = [name, label, !binding.selected && binding.name].filter(Boolean).join(' · ');
  return (
    <>
      <button type="button" className="select asst-pick asst-identity" aria-haspopup="dialog" aria-expanded={open}
        title={title} aria-label={`${t('asst.identity.title')}: ${title}`} data-missing={binding.unavailable || undefined} onClick={() => setOpen(true)}>
        <LaunchIcon launch={current} size={16} />
        <span className="asst-identity-caption"><span className="ellipsis">{name}</span><small className="ellipsis">{label}</small></span>
        {binding.unavailable ? <CircleAlert size={14} /> : <ChevronDown size={13} />}
      </button>
      {open && <ProfileDialog key={state.brain} state={state} current={current} options={options} onChange={onChange} onClose={() => setOpen(false)} />}
    </>
  );
}
