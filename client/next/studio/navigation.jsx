import { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import { useStatus, useAssistantSummary } from '../../src-ui/App.jsx';
import { SessionList, useSessionUi } from '../../src-ui/pages/Sessions.jsx';
import { useSessions, sessionTitle, sessionLaunch, inputAt, bySessionOrder } from '../../src-ui/shared/sessions.jsx';
import { useRouter } from '../../src-ui/shared/router.jsx';
import { useDevices, deviceName } from '../../src-ui/shared/devices.jsx';
import { useAssistantDevice } from '../../src-ui/shared/assistantDevice.jsx';
import { can, useMeState } from '../../src-ui/shared/me.jsx';
import { useSpace } from '../../src-ui/shared/spaceApi.js';
import { useDeviceConn } from '../../src-ui/shared/conn.js';
import { deviceTransport } from '../../src-ui/shared/api.js';
import { focusRoots } from '../../src-ui/shared/sessionFilters.js';
import { pickLocalized, pluginRoute, PLUGIN_ROUTE } from '../../src-ui/shared/plugins.jsx';
import { useFirstSend } from '../../src-ui/shared/firstSend.js';
import { managedDownloads } from '../../src-ui/shared/DownloadManager.jsx';
import { hasLayer, useLayer } from '../../src-ui/shared/layers.js';
import { consoleHost } from '../../src-ui/shared/consoleHost.js';
import { backStep } from './back.js';
import { Drawer, useToast } from '../../src-ui/shared/ui.jsx';
import { channel } from './channel.js';
import { activePage, classicLocation, destinations, displayText, sessionRow } from './catalog.js';

let folder=null;
const observers=new Set();
const subscribe=fn=>{observers.add(fn);return ()=>observers.delete(fn)};
export function fileLocation(device,path) {
  const entry={device:device||'',path};
  folder=entry;
  observers.forEach(fn=>fn());
  return ()=>{
    if(folder!==entry)return;
    folder=null;
    observers.forEach(fn=>fn());
  };
}

export function Version() {
  const {status}=useStatus();
  const en=useTranslation().i18n.language.startsWith('en');
  // Web gesture fixes do not require a new signed mobile app.
  const revision='1.0.10-r1';
  return <div className="stack">
    <strong>Looklook Next {__NEXT_VERSION__}</strong>
    {revision.startsWith(__NEXT_VERSION__+'-') && <span>{en?'Workspace':'工作区'} {revision}</span>}
    <span>{en?'Looklook service':'看看服务'} {status.version}</span>
    <p className="small muted">{en?'Classic remains available in its own window. Use Classic to check for desktop updates.':'经典版可在独立窗口继续使用。请在经典版检查电脑端更新。'}</p>
    <button type="button" className="btn btn-ghost" onClick={()=>channel.send('classic',null)}>{en?'Open Classic':'打开经典版'}</button>
  </div>;
}

export function Location() {
  const { path, search, hash, navigate } = useRouter();
  const [overlay,setOverlay]=useState('');
  const surface=useRef({path,navigate});
  surface.current={path,navigate};
  // The iframe owns joint session history. A browser swipe (including
  // Android system Back) must close the visible shell layer first.
  useLayer(!!overlay,()=>channel.send('dismiss',overlay),{retain:true});
  useLayoutEffect(()=>{
    if(!channel.native){
      return channel.listen('overlay',v=>setOverlay(
        ['drawer','details','reader','editor','loading'].includes(v)?v:''));
    }
    let lastTicket=0;
    const off=channel.listen('back',ticket=>{
      if(!Number.isSafeInteger(ticket) || ticket<=lastTicket)return;
      lastTicket=ticket;
      const {path,navigate}=surface.current;
      const root=!consoleHost.access.blocked() && backStep(window,path,hasLayer(),()=>navigate('/',{replace:true}));
      channel.send('backResult',{ticket,root});
    });
    channel.publish('backReady',true);
    return ()=>{off();channel.publish('backReady',false)};
  },[]);
  useLayoutEffect(() => {
    channel.publish('location', classicLocation({ path, search, hash }));
  }, [path, search, hash]);
  return null;
}

// The workspace owns live permissions, routes and form state. The parent gets
// short display labels and temporary handles, never the status/account object.
export function Navigation({ waiting, standalone }) {
  const { t, i18n } = useTranslation();
  const { path, search, hash, navigate } = useRouter();
  const { status, stale, reload } = useStatus();
  const devices = useDevices();
  const { me, verified } = useMeState();
  const ui = useSessionUi();
  const sessions = useSessions();
  const space = useSpace();
  const asst = useAssistantSummary();
  const assistant = useAssistantDevice();
  const toast = useToast();
  const page = activePage(path);
  const session = path.match(/^\/[st]\/([a-z2-7]{8})$/)?.[1] ?? '';
  const first = useFirstSend(session);
  const projectDevice = ['project','docs'].includes(page) && new URLSearchParams(search).get('d');
  const target = projectDevice || (session && sessions.ownerOf(session)) || (page === 'assistant' && assistant.selected) || devices.selected || devices.def;
  const link=deviceTransport(target).outer || target;
  const conn = useDeviceConn(link);
  useLayoutEffect(()=>()=>consoleHost.recovery.clear(),[]);
  const enabled = verified && !me.login_required && !stale && !waiting && status.account.allowed;
  const en = i18n.language.startsWith('en');
  const menus = Object.keys(destinations).filter(k => {
    if (k === 'ssh') return can(me, 'ssh');
    if (k === 'system' || k === 'ai' || k === 'members') return can(me, 'admin');
    if (k === 'space') return Boolean(status.account.logged_in);
    return true;
  });
  const show = (k) => menus.includes(k);
  if (enabled && managedDownloads) menus.push('downloads');
  const scope = useMemo(() => crypto.getRandomValues(new Uint32Array(2)).join('-'),
    [sessions.focusScope, me, devices.selected, space.currentOrg?.id, space.currentTeam?.id, enabled]);
  useLayoutEffect(()=>{
    consoleHost.recovery.active({
      scope,session,device:target||'',link:link||'',
      broken:stale || !!sessions.error || ['failed','offline','resuming','reconnecting'].includes(conn.phase),
      read:async()=>{
        // A probe may update this computer, but must not change the active
        // computer just because the currently selected one is still asleep.
        const live=consoleHost.mutationLease();
        const ok=await reload({verify:fn=>{if(live())fn()}});
        if(!live())return;
        if(!ok)throw Error('status unavailable');
        await sessions.reload();
      },
    });
  });
  // A version-matched subscription may skip its first payload. Re-read an
  // unverified source once per identity, even when the version is unchanged.
  const requested = useRef(null);
  useLayoutEffect(() => {
    if (!enabled) return;
    const controller = new AbortController();
    requested.current = { controller, sources: new Set() };
    return () => { controller.abort(); requested.current = null; };
  }, [enabled, sessions.focusScope]);
  useEffect(() => {
    const batch = requested.current;
    if (!batch) return;
    for (const row of sessions.items) {
      if (sessions.isFresh(row.id) || !ui.readAllowed(row)) continue;
      const source = sessions.focusSource(row.id);
      if (source === undefined || batch.sources.has(source)) continue;
      batch.sources.add(source);
      sessions.warmFocusSource(source, batch.controller.signal);
    }
  });
  const projectHandles = useMemo(() => new Map(), [scope]);
  const handles = new Map();
  const rowKeys = new Map();
  const projectBySession = new Map();
  const projects = [];
  const directory=['project','docs'].includes(page) && new URLSearchParams(search).get('w');
  let docs='';
  if (enabled) {
    for (const item of sessions.projects) {
      if (item.offline || item.ssh && !show('ssh')) continue;
      if (!me.solo && !item.items.some(i => ui.readAllowed(i) && sessions.isFresh(i.id))) continue;
      const key = item.key;
      if (!projectHandles.has(key)) projectHandles.set(key, 'p' + projectHandles.size);
      const handle = projectHandles.get(key);
      handles.set(handle, item);
      const hasDocs=Boolean(item.workdir && !item.ssh && !item.quick && !item.container);
      if (hasDocs && ((directory && item.workdir===directory && (item.device||'')===(projectDevice||'')) ||
          (session && item.items.some(i=>i.id===session)))) docs=handle;
      for (const i of item.items) projectBySession.set(i.id, item);
      projects.push({
        key: handle, docs:hasDocs, name: displayText(item.name, 90), device: item.device ?? '',
        pinned: Boolean(item.pinned), canCreate: !item.ssh && can(me, 'new_chat'),
      });
    }
  }
  const rows = enabled ? focusRoots(sessions.items, i => ui.readAllowed(i) && sessions.isFresh(i.id), sessions.ownerOf).sort(bySessionOrder).map(i => {
    const device = sessions.ownerOf(i.id) || '';
    const row = sessionRow(i, {
      current: i.id === session, device, title: sessionTitle(i), launch: sessionLaunch(i),
      project: projectBySession.get(i.id)?.name, at: inputAt(i), readable: ui.readAllowed(i),
      fresh: sessions.isFresh(i.id), offline: sessions.offline(i.id),
    });
    if (row) {
      row.born = i.created_at || i.started_at || '';
      rowKeys.set(row.key, row);
    }
    return row;
  }).filter(Boolean) : [];
  const plugins = (status.plugins ?? []).filter(p => !p.incompatible && PLUGIN_ROUTE.test(pluginRoute(p.name)))
    .map(p => ({ key: p.name, title: displayText(pickLocalized(p.title, i18n.language)) || p.name }));
  const currentFolder=useSyncExternalStore(subscribe,()=>folder);
  const resolved=enabled && page==='files' && currentFolder?.device===(devices.selected||'') ? currentFolder.path : '';
  const model = {
    scope, page, en, session, enabled, canCreate: enabled && can(me, 'new_chat'),
    loading: sessions.loading || !verified || waiting, cached: stale, fault: Boolean(sessions.error),
    selected: target ?? '', filter: devices.scope || 'all', network: conn.phase,
    name: displayText(status.account.session?.user?.nickname || me.member?.name, 60),
    host: displayText(devices.byId(target)?.name ?? status.account.session?.device_name ?? status.hostname, 70),
    team: displayText(space.currentTeam?.name, 70),
    devices: devices.items.map(d => ({ key: d.id, title: displayText(deviceName(t, d)), online: !!d.online })),
    rows, projects, docs, menus, plugins, waiting: asst.waiting || 0,
    pending: first && first.state !== 'sent' ? first.state : '',
    address: classicLocation({ path, search, hash }, devices.multi ? target : null),
    classic: classicLocation({ path, search, hash }, devices.multi ? target : null, resolved),
  };
  const previous = useRef('');
  useLayoutEffect(() => {
    const encoded = JSON.stringify(model);
    if (encoded !== previous.current) {
      previous.current = encoded;
      channel.publish('catalog', model);
    }
    return channel.listen('intent', value => {
      if (document.documentElement.hasAttribute('data-next-covered') || !value || typeof value.key !== 'string' || value.scope !== scope) return;
      const { key, action } = value;
      const staleTarget = () => toast(en ? 'The list changed. Select the item again.' : '列表已更新，请重新选择。');
      switch (action) {
        case 'docs': {
          const project=handles.get(key);
          if (!show('docs') || !project || !projects.find(p=>p.key===key)?.docs || project.offline) return staleTarget();
          navigate('/docs?'+new URLSearchParams({d:project.device||'',w:project.workdir}));
          break;
        }
        case 'page':
          if (key==='docs') break;
          if (show(key) && key==='downloads') window.dispatchEvent(new Event('ll-downloads-changed'));
          else if (show(key)) navigate(destinations[key]);
          break;
        case 'plugin':
          if (plugins.some(p => p.key === key)) navigate(pluginRoute(key));
          break;
        case 'refresh':
          consoleHost.recovery.retry();
          break;
        case 'session': {
          const row = sessions.byId(key);
          const source = rowKeys.get(key);
          if (!source || !row || !ui.readAllowed(row) || source.device !== value.device || source.born !== value.born ||
              row.archived_at || !sessions.isFresh(key) || sessions.offline(key)) return staleTarget();
          ui.openSession(key);
          break;
        }
        case 'project': {
          const project = handles.get(key);
          if (!project || project.offline) return staleTarget();
          if (project.ssh) {
            if (!show('ssh')) return staleTarget();
            if (project.device && project.device!==devices.selected) devices.select(project.device);
            return navigate('/ssh');
          }
          if (project.container || project.quick) {
            if (!model.canCreate) return staleTarget();
            return ui.draftIn(project);
          }
          ui.openProject(project);
          break;
        }
        case 'create': {
          if (!model.canCreate) return staleTarget();
          if (!key) return ui.newSession();
          const p = handles.get(key);
          if (!p || p.ssh || p.offline) return staleTarget();
          ui.draftIn(p);
          break;
        }
        case 'add':
          if (model.canCreate) ui.addProject();
          break;
        case 'scope':
          if (!devices.multi || (key !== 'all' && !devices.byId(key)?.online)) return staleTarget();
          if (page==='files' && key!=='all' && key!==devices.selected) navigate('/files',{replace:true});
          devices.setScope(key);
          break;
      }
    });
  });
  // A standalone terminal has no ConsoleLayout. Open the real project
  // controls above it without unmounting the terminal or its composer.
  const [manager, setManager] = useState('');
  const closeManager = () => {
    setManager('');
    channel.send('compact',null);
  };
  const managing = !!manager && manager===path && !!standalone && enabled;
  useLayer(managing, closeManager);
  useLayoutEffect(() => {
    if (manager && !managing) closeManager();
  }, [manager, managing]);
  useLayoutEffect(() => {
    const layout = document.documentElement.classList;
    return channel.listen('layout', full => {
      layout.toggle('next-full', full === true);
      setManager(full === true && standalone && enabled ? path : '');
    });
  }, [standalone,path,enabled]);
  useLayoutEffect(() => () => {
    previous.current = '';
    channel.publish('catalog', null);
  }, []);
  return managing ? <Drawer open title={en?'Sessions and projects':'会话与项目'} onClose={closeManager}>
    <SessionList currentId={standalone}/>
  </Drawer> : null;
}
