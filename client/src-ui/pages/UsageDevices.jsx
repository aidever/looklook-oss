import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { deviceApi } from '../shared/api.js';
import { deviceName, useDevices } from '../shared/devices.jsx';
import { formatTime } from '../shared/time.js';
import Select from '../shared/Select.jsx';
import { mergeUsage } from '../shared/usageDevices.js';

function preference(key) {
  try {
    const value = JSON.parse(localStorage.getItem(key));
    if (value === 'all' || (Array.isArray(value) && value.length)) return value;
  } catch { /* private browsing */ }
  return 'current';
}

export function useUsageDevices(q) {
  const d = useDevices();
  const { t } = useTranslation();
  const own = d.items.filter(x => x.id && !x.shared && x.access_mode !== 'shared');
  const cache = useRef(new Map());
  const active = useRef(null);
  const pref = 'usage-scope:' + d.def;
  const [saved, setSaved] = useState(null);
  const scope = saved?.key === pref ? saved.value : preference(pref);
  const multi = d.multi && own.length > 1;
  const selected = own.filter(x => scope === 'all' || (Array.isArray(scope) && scope.includes(x.id)));
  const combined = multi && scope !== 'current';
  const key = JSON.stringify([pref, d.selected, combined, selected.map(x => [x.id, x.online])]);
  const owners = JSON.stringify(own.map(x => x.id).sort());
  const [partial, setPartial] = useState(null);
  useEffect(() => { cache.current.clear(); }, [pref, q, owners]);
  useEffect(() => () => { active.current?.abort(); }, [key, q]);
  const fetchReports = async () => {
    active.current?.abort();
    const ctrl = new AbortController();
    active.current = ctrl;
    setPartial(null);
    const sources = selected.map(x => ({ id:x.id, name:deviceName(t,x), loading:true }));
    let timer;
    await Promise.all(selected.map(async (x, index) => {
      const k = JSON.stringify([pref,q,x.id]);
      let report, stale = false;
      try {
        if (x.online === false) {
          report = cache.current.get(k);
          // An overnight offline cache for "today" must not be labelled as today's usage.
          const now = new Date();
          const today = [now.getFullYear(), String(now.getMonth() + 1).padStart(2, '0'), String(now.getDate()).padStart(2, '0')].join('-');
          if (report?.days?.at(-1)?.date !== (new URLSearchParams(q).get('date') || today)) report = null;
          stale = !!report;
        } else {
          report = await deviceApi(x.id).get('/usage-stats?'+q+'&merge=true', { signal:ctrl.signal, deadline:20000 });
          if (!ctrl.signal.aborted && report.ready) cache.current.set(k,report);
        }
      } catch (e) {
        if ([401,403].includes(e?.status)) cache.current.delete(k);
      }
      if (ctrl.signal.aborted) return;
      sources[index] = { ...sources[index], report, stale, loading:false };
      // Don't block a fast computer behind a disconnected one. Batch simultaneous replies.
      timer ??= setTimeout(() => {
        if (!ctrl.signal.aborted) {
          const snapshot = [...sources];
          setPartial({ key:q + key, report:{ ...mergeUsage(snapshot), sources:snapshot } });
        }
        timer = null;
      }, 250);
    }));
    clearTimeout(timer);
    if (ctrl.signal.aborted) return null;
    setPartial(null);
    return { ...mergeUsage(sources), sources };
  };
  return {multi, combined, key, fetchReports, own, scope, selected, partial, choose(value) {
    setSaved({key:pref, value});
    try { localStorage.setItem(pref,JSON.stringify(value)); } catch { /* session only */ }
  }};
}

export function UsageDevices({state:s,data,reset}) {
  const { t } = useTranslation();
  if (!s.multi) return null;
  const pick = value => { reset(); s.choose(value); };
  const custom = Array.isArray(s.scope);
  return <>
    <div className="usage-controls">
      <Select aria-label={t('usage.by_devices')} value={custom ? 'custom' : s.scope} onChange={e=>pick(e.target.value==='custom'?s.own.map(x=>x.id):e.target.value)}>
        <option value="current">{t('usage.current_device')}</option>
        <option value="all">{t('usage.all_devices')}</option>
        <option value="custom">{t('usage.choose_devices')}</option>
      </Select>
      {custom && s.own.map(x=><label key={x.id} className="inline small">
        <input type="checkbox" checked={s.scope.includes(x.id)} disabled={s.selected.length===1 && s.selected[0].id===x.id}
          onChange={e=>pick(e.target.checked?[...s.scope,x.id]:s.scope.filter(id=>id!==x.id))}/>
        {deviceName(t,x)}
      </label>)}
    </div>
    {data?.sourceStatus && <div className="small muted">
      {data.sourceStatus.map(x=><div key={x.id}>{x.name} · {x.loading ? t('usage.fetching_device') : x.ok ? [x.stale && t('devices.offline'),x.at && formatTime(x.at)].filter(Boolean).join(' · ') : t('usage.device_missing')}</div>)}
      <p>{t('usage.mirror_note',{n:data.mirrored, countUnknown:data.uncertain})}</p>
    </div>}
  </>;
}
