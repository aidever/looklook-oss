// 快速切换（⌘K / Ctrl+K，docs/UI_REDESIGN_2026-10.md §5.1）：一个搜索框，搜开着的会话、所有会话、项目、SSH 主机、以前的对话，
// 以及常用动作（新会话、任务看板、各个工具页、设置）。上下键选，回车打开，Esc 关掉。
// 别处要打开它时发 `ll-quick-switch` 事件（会话栏搜索框右边的提示）。
import { Activity, Bot, FolderOpen, History, Laptop, ListTodo, Plus, Search, Server, Settings as SettingsIcon, Sparkles } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';

import { useLayer } from './layers.js';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';

import { useSessionUi } from '../pages/Sessions.jsx';
import { terminalDevice } from './api.js';
import { DeviceAvatar, LaunchIcon, SessionIcon } from './brands.jsx';
import { deviceName, osLabel, useDevices } from './devices.jsx';
import { errorText } from './i18n.js';
import { isMod, keyLabel } from './hotkeys.js';
import { can, useMe } from './me.jsx';
import { useRouter } from './router.jsx';
import { isSshProject, projectPath, sessionDir, sessionState, sessionTitle, sshHostOf, useSessions } from './sessions.jsx';
import { openSshHost, sshAddr, useSshHosts } from './sshHosts.js';
import { useToast } from './ui.jsx';
import { imeComposing } from './ime.js';

const ACTIONS = [
  { key: 'assistant', icon: Sparkles, label: 'asst.title', hint: 'mod+shift+A', run: (c) => c.navigate('/assistant') },
  { key: 'new', icon: Plus, label: 'sess.new', hint: 'mod+shift+O', run: (c) => c.ui.newSession() },
  { key: 'tasks', icon: ListTodo, label: 'board.title', run: (c) => c.navigate('/tasks') },
  { key: 'history', icon: History, label: 'hist.title', run: (c) => c.navigate('/history') },
  { key: 'files', icon: FolderOpen, label: 'nav.files', run: (c) => c.navigate('/files') },
  { key: 'ssh', icon: Server, label: 'nav.ssh', perm: 'ssh', run: (c) => c.navigate('/ssh') },
  { key: 'ai', icon: Bot, label: 'nav.ai', perm: 'admin', run: (c) => c.navigate('/ai') },
  { key: 'system', icon: Activity, label: 'nav.system', perm: 'admin', run: (c) => c.navigate('/system') },
  { key: 'settings', icon: SettingsIcon, label: 'nav.settings', run: (c) => c.navigate('/settings') },
];

/** 每个词都要出现；标题开头就对上的排前面。 */
function score(words, title, rest) {
  if (!words.length) return 1;
  const t = title.toLowerCase();
  const hay = `${t} ${rest.toLowerCase()}`;
  if (!words.every((w) => hay.includes(w))) return 0;
  return t.startsWith(words[0]) ? 3 : words.every((w) => t.includes(w)) ? 2 : 1;
}

export default function QuickSwitch() {
  const { t } = useTranslation();
  const s = useSessions();
  const ui = useSessionUi();
  const me = useMe();
  const devices = useDevices();
  const { navigate } = useRouter();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState('');
  const [at, setAt] = useState(0);
  const input = useRef(null);
  const list = useRef(null);
  const ssh = useSshHosts(open);
  useEffect(() => {
    const show = () => {
      setQ('');
      setAt(0);
      setOpen(true);
    };
    const key = (e) => {
      if (isMod(e, 'k')) {
        e.preventDefault();
        setOpen((o) => {
          if (!o) {
            setQ('');
            setAt(0);
          }
          return !o;
        });
      }
    };
    window.addEventListener('keydown', key);
    window.addEventListener('ll-quick-switch', show);
    return () => {
      window.removeEventListener('keydown', key);
      window.removeEventListener('ll-quick-switch', show);
    };
  }, []);
  useEffect(() => {
    if (open) requestAnimationFrame(() => input.current?.focus());
  }, [open]);
  // 以前的对话：最近还在写的（可能正开在别处）先去项目页看一眼，跟侧栏一样，不直接接着
  const openConv = (p, c) =>
    c.live && !c.instance_id
      ? navigate(`${projectPath(p)}&c=${encodeURIComponent(`${c.agent}:${c.id}`)}`)
      : ui.continueConv(p.device, c).catch((e) => toast(errorText(t, e), 'error'));
  const results = useMemo(() => {
    if (!open) return [];
    const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const out = [];
    const dev = (id) => (devices.multi ? deviceName(t, devices.byId(id)) : '');
    // 会话：开着的标签在前，等你处理的、正在干活的其次
    const order = (i) => (s.tabs.includes(i.id) ? 0 : sessionState(i) === 'attn' ? 1 : ['working', 'background'].includes(sessionState(i)) ? 2 : 3);
    for (const i of [...s.items].sort((a, b) => order(a) - order(b))) {
      const title = sessionTitle(i);
      const d = devices.multi ? dev(terminalDevice(i.id)) : '';
      // 连 SSH 主机的会话：标出连的是哪台（目录是本机的，没用）
      const h = sshHostOf(i);
      const sub = [d, h ? (title.includes(h.name) ? 'SSH' : t('ssh.group', { name: h.name })) : sessionDir(i)].filter(Boolean).join(' · ');
      const sc = score(words, title, `${sub} ${i.launch} ${i.name ?? ''}`);
      if (sc) out.push({ key: `s:${i.id}`, group: 'sessions', sc: sc + (order(i) === 0 ? 0.5 : 0), icon: <SessionIcon inst={i} size={16} />, title, sub, state: sessionState(i), run: () => ui.openSession(i.id) });
    }
    // SSH 主机：开着窗口的回到它，没开的连上（跟会话栏 SSH 标签里点一下一样）
    if (can(me, 'ssh')) for (const h of ssh.hosts) {
      const live = s.items.filter((i) => i.running && sshHostOf(i)?.id === h.id && (!devices.multi || terminalDevice(i.id) === h.device)).length;
      const sub = [dev(h.device), sshAddr(h), live > 0 && t('qs.ssh_live', { count: live })].filter(Boolean).join(' · ');
      const sc = score(words, h.name, `${sshAddr(h)} ssh`);
      if (sc) {
        out.push({
          key: `h:${h.device ?? ''}:${h.id}`,
          group: 'ssh',
          sc: sc + (live > 0 ? 0.5 : 0),
          icon: <Server size={16} aria-hidden="true" />,
          title: h.name,
          sub,
          run: async () => {
            try {
              const id = await openSshHost(h.device, h.id);
              s.reload?.();
              ui.openSession(id);
            } catch (e) {
              toast(errorText(t, e), 'error');
            }
          },
        });
      }
    }
    for (const p of s.sessionGroups) {
      // SSH 会话按主机分的组不算项目（上面的 SSH 主机里有）
      if (isSshProject(p)) continue;
      const sub = [dev(p.device), p.container ? `${p.container.name}:${p.container.dir}` : p.workdir].filter(Boolean).join(' · ');
      const sc = score(words, p.name, sub);
      if (sc && !p.unlisted) out.push({ key: `p:${p.key}`, group: 'projects', sc, icon: <FolderOpen size={16} aria-hidden="true" />, title: p.name, sub, run: () => (p.container ? ui.draftIn(p) : navigate(projectPath(p))) });
      if (!words.length) continue;
      for (const c of p.convs ?? []) {
        const csc = score(words, c.title ?? '', `${c.last ?? ''} ${c.workdir ?? ''} ${p.name}`);
        if (csc) out.push({ key: `c:${p.key}:${c.agent}:${c.id}`, group: 'convs', sc: csc, icon: <LaunchIcon launch={c.agent} size={16} />, title: c.title, sub: [p.name, dev(p.device)].filter(Boolean).join(' · '), run: () => openConv(p, c) });
      }
    }
    if (devices.multi) {
      const allLabel = t('sess.all_devices');
      const allSc = score(words, allLabel, 'all device computer scope');
      if (allSc) {
        out.push({
          key: 'd:all',
          group: 'devices',
          sc: allSc + (devices.scope === 'all' ? 0.5 : 0),
          icon: <Laptop size={16} aria-hidden="true" />,
          title: allLabel,
          sub: devices.scope === 'all' ? t('qs.current_scope') : t('sess.n_devices', { count: devices.items.length }),
          run: () => devices.setScope('all'),
        });
      }
      for (const d of devices.items) {
        const name = deviceName(t, d);
        const sub = [osLabel(d.os), d.online ? t('devices.online') : t('devices.offline'), devices.scope === d.id && t('qs.current_scope')].filter(Boolean).join(' · ');
        const dsc = score(words, name, `${sub} device computer`);
        if (dsc) {
          out.push({
            key: `d:${d.id}`,
            group: 'devices',
            sc: dsc + (devices.scope === d.id ? 0.5 : 0),
            icon: <DeviceAvatar device={d} size={18} dot />,
            title: name,
            sub,
            run: () => devices.setScope(d.id),
          });
        }
      }
    }
    for (const a of ACTIONS) {
      if (a.perm && !can(me, a.perm)) continue;
      const label = t(a.label);
      const sc = score(words, label, a.key);
      if (sc) out.push({ key: `a:${a.key}`, group: 'actions', sc, icon: <a.icon size={16} aria-hidden="true" />, title: label, hint: a.hint && keyLabel(a.hint), run: () => a.run({ ui, navigate }) });
    }
    const groupOrder = words.length ? ['sessions', 'devices', 'projects', 'ssh', 'convs', 'actions'] : ['actions', 'sessions', 'devices', 'projects', 'ssh'];
    const limit = { sessions: words.length ? 12 : 8, devices: words.length ? 6 : 4, projects: words.length ? 8 : 5, ssh: words.length ? 8 : 4, convs: 8, actions: words.length ? 6 : 5 };
    return groupOrder.flatMap((g) =>
      out
        .filter((x) => x.group === g)
        .sort((a, b) => b.sc - a.sc)
        .slice(0, limit[g]),
    );
  }, [open, q, s.items, s.sessionGroups, s.tabs, devices.items, devices.multi, devices.scope, ssh.hosts, me]);
  useEffect(() => {
    list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [at]);
  useLayer(open, () => setOpen(false));
  if (!open) return null;
  const close = () => setOpen(false);
  const go = (r) => {
    close();
    Promise.resolve(r.run()).catch(() => {});
  };
  const onKey = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (results.length) setAt((x) => (x + (e.key === 'ArrowUp' ? -1 : 1) + results.length) % results.length);
    } else if (e.key === 'Enter' && !imeComposing(e)) {
      e.preventDefault();
      if (results[at]) go(results[at]);
    }
  };
  let last = null;
  return createPortal(
    <div className="qs-backdrop" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="qs" role="dialog" aria-modal="true" aria-label={t('qs.title')}>
        <label className="qs-input">
          <Search size={17} aria-hidden="true" />
          <input
            ref={input}
            value={q}
            onChange={(e) => {
              setQ(e.target.value);
              setAt(0);
            }}
            onKeyDown={onKey}
            placeholder={t('qs.placeholder')}
            aria-label={t('qs.title')}
            role="combobox"
            aria-expanded="true"
            aria-controls="qs-list"
            aria-activedescendant={results[at] ? `qs-${at}` : undefined}
            spellCheck={false}
            autoComplete="off"
          />
          <kbd>Esc</kbd>
        </label>
        <div className="qs-list" id="qs-list" role="listbox" ref={list}>
          {results.map((r, n) => {
            const head = r.group !== last;
            last = r.group;
            return (
              <div key={r.key} role="presentation">
                {head && <p className="qs-head">{t(`qs.group.${r.group}`)}</p>}
                <button type="button" id={`qs-${n}`} role="option" aria-selected={n === at} className="qs-row" onMouseMove={() => n !== at && setAt(n)} onClick={() => go(r)}>
                  <span className="qs-icon">{r.icon}</span>
                  <span className="qs-text">
                    <span className="ellipsis">{r.title}</span>
                    {r.sub && <span className="qs-sub ellipsis">{r.sub}</span>}
                  </span>
                  {r.state && r.state !== 'idle' && r.state !== 'stopped' && <span className={`sdot sdot-${r.state}`} aria-hidden="true" />}
                  {r.hint && <kbd>{r.hint}</kbd>}
                </button>
              </div>
            );
          })}
          {results.length === 0 && <p className="qs-empty">{t('sess.no_match')}</p>}
        </div>
        <p className="qs-foot">
          <span>
            <kbd>↑</kbd>
            <kbd>↓</kbd> {t('qs.move')}
          </span>
          <span>
            <kbd>↵</kbd> {t('qs.open')}
          </span>
        </p>
      </div>
    </div>,
    document.body,
  );
}
