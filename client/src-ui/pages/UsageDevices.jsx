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
  const retry = useRef(null);
  const pref = 'usage-scope:' + d.def;
  const [saved, setSaved] = useState(null);
  const requested = saved?.key === pref ? saved.value : preference(pref);
  const scope = Array.isArray(requested) && !own.some(x => requested.includes(x.id)) ? 'current' : requested;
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
    const previous = retry.current;
    retry.current = null;
    const sources = selected.map(x => {
      const prior = previous?.key === q + key && previous.id !== x.id &&
        previous.sources.find(source => source.id === x.id);
      return prior || { id:x.id, name:deviceName(t,x), loading:true };
    });
    if (previous?.key === q + key) setPartial({ key:q + key, report:{ ...mergeUsage(sources), sources:[...sources] } });
    let timer;
    await Promise.all(selected.map(async (x, index) => {
      if (!sources[index].loading) return;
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
  return {multi, combined, key, fetchReports, own, scope, selected, partial, retryDevice(id, sources) {
    retry.current = { id, sources, key:q + key };
  }, choose(value) {
    setSaved({key:pref, value});
    try { localStorage.setItem(pref,JSON.stringify(value)); } catch { /* session only */ }
  }};
}

export function UsageDevices({state:s,data,reset,reload,loading}) {
  const { t } = useTranslation();
  if (!s.multi) return null;
  const pick = value => { reset(); s.choose(value); };
  const custom = Array.isArray(s.scope);
  const included = data?.sourceStatus?.filter(x=>x.ok) ?? [];
  const cached = included.filter(x=>x.stale).length;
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
      <strong role="status">{t('usage.device_coverage',{n:included.length,total:s.selected.length})}
        {cached > 0 && ' · ' + t('usage.cached_devices',{n:cached})}</strong>
      {data.sourceStatus.map(x=><div key={x.id}>{x.name} · {x.loading ? t('usage.fetching_device') : x.ok ? [x.stale && t('devices.offline'),x.at && formatTime(x.at)].filter(Boolean).join(' · ') : t('usage.device_missing')}
        {!x.ok && !x.loading && s.selected.some(d=>d.id===x.id && d.online!==false) &&
          <button type="button" className="btn btn-plain btn-sm" disabled={loading}
            aria-label={t('usage.retry_device',{name:x.name})}
            onClick={()=>{ s.retryDevice(x.id, data.sources); reload(); }}>{t('crash.retry')}</button>}
      </div>)}
      <p>{t('usage.mirror_note',{n:data.mirrored, countUnknown:data.uncertain})}</p>
    </div>}
  </>;
}
