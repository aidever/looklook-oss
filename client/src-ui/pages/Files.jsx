// 每次打开文件页或切换电脑时确定起点。显式路径（包括前进、后退）始终优先。
import { Check, ChevronRight, Clock, FolderOpen, Home, Settings2 } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { consoleHost, consoleKey } from '../shared/consoleHost.js';
import { deviceApi, selectedDevice } from '../shared/api.js';
import { useDevices, usePathDevice } from '../shared/devices.jsx';
import { PageHead } from '../shared/page.jsx';
import { query, useRouter } from '../shared/router.jsx';
import { Button, Modal, useToast } from '../shared/ui.jsx';
import FileBrowser, { readView, useFileViewKey } from './FileBrowser.jsx';
import { useSessionUi } from './Sessions.jsx';
import { FolderPicker } from './Terminals.jsx';

function readStart(key) {
  try {
    const saved = JSON.parse(localStorage.getItem(key));
    if (saved?.mode === 'last') return { mode: 'last' };
    if (saved?.mode === 'fixed' && typeof saved.path === 'string' && saved.path) return saved;
  } catch { /* 无存储权限或数据损坏时使用主目录 */ }
  return { mode: 'home' };
}

export default function Files() {
  const { notice } = usePathDevice({ followSelection: true });
  if (notice) return notice;
  const device = selectedDevice();
  return <DeviceFiles key={device ?? ''} device={device} />;
}

function DeviceFiles({ device }) {
  const { t } = useTranslation();
  const toast = useToast();
  const ui = useSessionUi();
  const devices = useDevices();
  const { search, navigate } = useRouter();
  const viewKey = useFileViewKey(device);
  const key = consoleKey('ll-files-start:' + (consoleHost.fileKey ? viewKey : device ?? ''));
  const last = () => readView(viewKey)?.path ?? '';
  const [start, setStart] = useState(() => readStart(key));
  // 浏览时会更新 last，不能让无 path 的历史记录跟着变。
  const [initial] = useState(() => start.mode === 'last' ? last() : start.path ?? '');
  const [settings, setSettings] = useState(false);
  const [browse, setBrowse] = useState(false);
  const explicit = query(search, 'path');
  const path = explicit ?? initial;
  const switchDevice = (id) => {
    if (explicit != null) navigate('/files', { replace: true });
    devices.select(id);
  };
  const go = (p) => {
    if (p === path) return;
    const params = new URLSearchParams({ path: p });
    if (device) params.set('d', device);
    navigate('/files?' + params);
  };
  const save = (next) => {
    try {
      localStorage.setItem(key, JSON.stringify(next));
    } catch {
      toast(t('fb.start_error'), 'error');
      return;
    }
    setStart(next);
    setSettings(false);
    toast(t('fb.start_saved'));
  };
  return (
    <>
      <div className="files-heading">
        <PageHead title={t('fb.page_title')} help="files" perDevice onSelectDevice={switchDevice}>
          <Button variant="ghost" icon={Settings2} onClick={() => setSettings(true)}>{t('fb.start')}</Button>
        </PageHead>
      </div>
      <Modal open={settings} onClose={() => setSettings(false)} title={t('fb.start_title')} showClose>
        {[
          ['home', Home, t('fb.home')],
          ['last', Clock, t('fb.start_last'), last()],
          ['fixed', FolderOpen, t('fb.start_fixed'), start.path],
        ].map(([mode, Icon, label, detail]) => (
          <button key={mode} type="button" className="files-start-option" aria-pressed={start.mode === mode}
            onClick={() => mode === 'fixed' ? setBrowse(true) : save({ mode })}>
            <Icon size={18} />
            <span>{label}{detail && <small className="mono muted">{detail}</small>}</span>
            {start.mode === mode && <Check size={18} />}
            {mode === 'fixed' && <ChevronRight size={16} />}
          </button>
        ))}
      </Modal>
      {browse && <FolderPicker open existingOnly client={deviceApi(device)} initial={last()}
        title={t('fb.start_fixed')} pickLabel={t('fb.start_pick')}
        onPick={(dir) => save({ mode: 'fixed', path: dir })} onClose={() => setBrowse(false)} />}
      <div className="files-page">
        <FileBrowser
          path={path}
          fromPreference={explicit == null && Boolean(initial)}
          onPath={go}
          openSession={ui?.openSession}
          onNewHere={ui ? (dir) => ui.newSession({ device, workdir: dir }) : undefined}
        />
      </div>
    </>
  );
}
