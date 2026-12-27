import Select from './Select.jsx';
import { ArchiveRestore, ChevronDown, RefreshCw, Trash2, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { consoleHost } from './consoleHost.js';
import { changeSession } from './sessionArchive.js';
import { deviceApi } from './api.js';
import { LaunchIcon } from './brands.jsx';
import { deviceName, useDevices } from './devices.jsx';
import { errorText } from './i18n.js';
import { can, useMe } from './me.jsx';
import { baseName, sessionDir, sessionTitle, useSessions } from './sessions.jsx';
import { Button, Modal, Spinner, useConfirm, useToast } from './ui.jsx';
import './ArchivedSessions.css';

function Filter({ label, values, value, onChange }) {
  const options = new Map(values);
  if (value && !options.has(value)) options.set(value, value);
  return (
    <Select aria-label={label} value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="">{label}</option>
      {[...options].map(([id, name]) => <option key={id} value={id}>{name}</option>)}
    </Select>
  );
}

export default function ArchivedSessions({ onClose }) {
  const { t, i18n } = useTranslation();
  const devices = useDevices();
  const sessions = useSessions();
  const me = useMe();
  const confirm = useConfirm();
  const toast = useToast();
  const [groups, setGroups] = useState({});
  const [refresh, setRefresh] = useState(0);
  const [query, setQuery] = useState('');
  const [device, setDevice] = useState('');
  const [project, setProject] = useState('');
  const [tool, setTool] = useState('');
  const [picked, setPicked] = useState(new Set());
  const [expanded, setExpanded] = useState(null);
  const [busy, setBusy] = useState(false);
  const [failures, setFailures] = useState(new Map());
  const [retryDelete, setRetryDelete] = useState(false);
  const targets = devices.items.length ? devices.items : [{ id: '', online: true, name: t('archived.local') }];
  const online = JSON.stringify(targets.filter((d) => d.online !== false).map((d) => d.id));

  // 每台设备独立刷新，避免一台设备的连接超时阻塞其他设备。操作期间丢弃旧的读取结果。
  useEffect(() => {
    if (busy || !devices.ready) return;
    const ctl = new AbortController();
    const timers = new Map();
    const read = async (id) => {
      let result;
      try {
        const data = await deviceApi(id).get('/instances/archived', { signal: ctl.signal, deadline: 10000 });
        if (!Array.isArray(data?.items) || data.items.some((i) => !i.archived_at)) throw new Error('INVALID_RESPONSE');
        result = { items: data.items };
      } catch (error) {
        result = { error };
      }
      if (ctl.signal.aborted) return;
      setGroups((prev) => ({ ...prev, [id]: result }));
      timers.set(id, setTimeout(() => read(id), 15000));
    };
    JSON.parse(online).forEach(read);
    return () => {
      ctl.abort();
      timers.forEach((timer) => clearTimeout(timer));
    };
  }, [online, refresh, devices.ready, busy]);

  const issues = [];
  const all = [];
  let loading = false;
  for (const d of targets) {
    const name = deviceName(t, d);
    const group = groups[d.id];
    if (d.online === false || group?.error) {
      const message = d.online === false ? t('archived.offline')
        : [404, 405].includes(group.error.status) ? t('archived.unsupported') : errorText(t, group.error);
      if (!device || d.id === device) issues.push([d.id, name + ' · ' + message]);
    } else if (!group) {
      loading = true;
    } else {
      for (const i of group.items) {
        const path = [i.container?.name, sessionDir(i)].filter(Boolean).join(' · ');
        const launch = i.tool || i.launch;
        all.push({
          i, name, path, launch, deviceId: d.id, title: sessionTitle(i) || i.id,
          label: t(`launch.${launch}.title`, { defaultValue: launch }),
          key: JSON.stringify([d.id, i.id, i.archived_at]),
          write: can(me, 'write_session', i),
        });
      }
    }
  }
  const tools = new Map(all.map((r) => [r.launch, r.label]));
  const projects = new Map(all.filter((r) => r.path).map((r) => [r.path, r.path]));
  const search = query.trim().toLowerCase();
  const rows = all.filter((r) => (!device || device === r.deviceId) && (!project || r.path === project)
    && (!tool || r.launch === tool) && [r.title, r.i.name, r.path].join(' ').toLowerCase().includes(search))
    .sort((a, b) => b.i.archived_at - a.i.archived_at);
  const writable = rows.filter((r) => r.write);
  const selected = writable.filter((r) => picked.has(r.key));
  const failed = writable.filter((r) => failures.has(r.key));
  const select = (change) => (value) => {
    setPicked(new Set());
    change(value);
  };
  const toggle = (key) => {
    const next = new Set(picked);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    setPicked(next);
  };

  const apply = async (batch, remove = false) => {
    const active = consoleHost.mutationLease?.() ?? (() => true);
    if (busy || !batch.length || !active()) return;
    if (remove && !(await confirm({
      title: batch.length === 1 ? t('archived.ask', { name: batch[0].title }) : t('archived.askMany', { n: batch.length }),
      body: t('archived.warning'), danger: true, confirm: t('archived.delete'),
    }))) return;
    if (!active()) return;
    setBusy(true);
    const errors = new Map();
    try {
      // 每台设备依次处理，避免批量删除时挤满连接。时间戳防止误删其他窗口刚恢复的会话。
      await Promise.all([...new Set(batch.map((r) => r.deviceId))].map(async (id) => {
        const client = deviceApi(id);
        for (const { i, key } of batch.filter((r) => r.deviceId === id)) {
          if (!active()) return;
          try {
            await changeSession(client, i, remove ? 'delete' : 'restore');
            if (!remove && active()) sessions.hide(i.id, false);
          } catch (e) {
            errors.set(key, errorText(t, e));
          }
        }
      }));
      if (!active()) {
        setPicked(new Set());
        setFailures(new Map());
        setGroups({});
        return;
      }
      const n = batch.length - errors.size;
      if (n) {
        toast(t(remove ? 'archived.deleted' : 'archived.restored', { n }), 'ok');
        sessions.reload();
        sessions.reloadFolders();
      }
      const done = new Set(batch.filter((r) => !errors.has(r.key)).map((r) => r.key));
      if (remove && done.size) sessions.closeTabs(batch.filter(r => done.has(r.key)).map(r => r.i.id), { record: false });
      setGroups((prev) => Object.fromEntries(Object.entries(prev).map(([id, g]) => [
        id, g.error ? g : { items: g.items.filter((i) => !done.has(JSON.stringify([id, i.id, i.archived_at]))) },
      ])));
      setFailures(errors);
      setRetryDelete(remove);
      setPicked(new Set(errors.keys()));
      if (errors.size) toast(t('archived.failed', { n: errors.size }), 'error');
    } finally {
      setBusy(false);
    }
  };

  const dates = new Intl.DateTimeFormat(i18n.language, { dateStyle: 'long' });
  const day = (r) => dates.format(r.i.archived_at);
  return (
    <Modal open onClose={busy ? undefined : onClose} title={t('archived.title')} className="archive-dlg">
      <div className="archive-controls">
        <Button variant="plain" disabled={busy} icon={RefreshCw} aria-label={t('action.refresh')} onClick={() => {
          setGroups({});
          setRefresh((r) => r + 1);
        }} />
        <Button variant="plain" disabled={busy} icon={X} aria-label={t('action.close')} onClick={onClose} />
      </div>
      <fieldset disabled={busy}>
        <input type="search" placeholder={t('archived.search')} aria-label={t('archived.search')}
          value={query} onChange={(e) => select(setQuery)(e.target.value)} />
        <div className="archive-filters">
          {(devices.multi || device) && <Filter label={t('archived.devices')} value={device}
            values={targets.map((d) => [d.id, deviceName(t, d)])} onChange={select(setDevice)} />}
          <Filter label={t('archived.projects')} values={projects} value={project} onChange={select(setProject)} />
          <Filter label={t('archived.tools')} values={tools} value={tool} onChange={select(setTool)} />
        </div>
        <div className="archive-actions">
          {writable.length > 0 && <label>
            <input type="checkbox" checked={selected.length === writable.length}
              onChange={(e) => setPicked(new Set(e.target.checked ? writable.map((r) => r.key) : []))} />
            {selected.length ? t('archived.selected', { n: selected.length }) : t('archived.select')}
          </label>}
          {busy ? <Spinner /> : failed.length ? (
            <Button variant="ghost" className="btn-sm" onClick={() => apply(failed, retryDelete)}>{t('archived.retry')}</Button>
          ) : null}
          {!!selected.length && <>
            <Button variant="ghost" className="btn-sm" onClick={() => apply(selected)}>{t('archived.restore')}</Button>
            <Button variant="danger" className="btn-sm" onClick={() => apply(selected, true)}>{t('archived.delete')}</Button>
          </>}
        </div>
        <div className="archive-list">
          {issues.map(([id, issue]) => <p className="muted small" key={id}>{issue}</p>)}
          {loading && <Spinner />}
          {!loading && !rows.length && (!issues.length || all.length > 0) &&
            <p className="muted">{t(all.length ? 'archived.none' : 'archived.empty')}</p>}
          {rows.map((r, index) => (
            <div key={r.key}>
              {(!index || day(rows[index - 1]) !== day(r)) && <h3>{day(r)}</h3>}
              <div className="archive-row">
                {r.write && <input type="checkbox" checked={picked.has(r.key)} aria-label={r.title} onChange={() => toggle(r.key)} />}
                <button type="button" className="archive-details" aria-expanded={expanded === r.key}
                  onClick={() => setExpanded(expanded === r.key ? null : r.key)}>
                  <LaunchIcon launch={r.launch} size={18} />
                  <span className="idle-text">
                    <span className="ellipsis">{r.title}</span>
                    <span className="idle-sub ellipsis">{[baseName(r.path), r.name, r.label].filter(Boolean).join(' · ')}</span>
                  </span>
                  <ChevronDown size={14} />
                </button>
                {r.write && <>
                  <Button variant="plain" className="btn-sm" icon={ArchiveRestore} onClick={() => apply([r])}>
                    {t('archived.restore')}
                  </Button>
                  <Button variant="plain" className="archive-remove" icon={Trash2} title={t('archived.delete')}
                    aria-label={t('archived.delete')} onClick={() => apply([r], true)} />
                </>}
              </div>
              {expanded === r.key && <div className="archive-info">
                <strong>{r.title}</strong>
                <div>{r.path}</div>
                <div>{r.name} · {r.label}</div>
                <div>{t('archived.archivedAt', { date: new Date(r.i.archived_at).toLocaleString(i18n.language) })}</div>
              </div>}
              {failures.has(r.key) && <p className="error small">{failures.get(r.key)}</p>}
            </div>
          ))}
        </div>
      </fieldset>
    </Modal>
  );
}
