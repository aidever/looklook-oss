import { useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { deviceApi, terminalDevice } from './api.js';
import { consoleHost } from './consoleHost.js';
import { errorText } from './i18n.js';
import { useRouter } from './router.jsx';
import { useSessions, sessionTitle } from './sessions.jsx';
import { useConfirm, useToast } from './ui.jsx';
import { changeSessions } from './sessionArchive.js';

export function useSessionArchive() {
  const { t } = useTranslation();
  const s = useSessions();
  const confirm = useConfirm();
  const toast = useToast();
  const { navigate, path } = useRouter();
  const current = useRef();
  current.current = { path, s };
  const pending = useRef(new Set());

  async function run(items, operation, batch = false) {
    if (!items.length || items.some(i => pending.current.has(i.id))) return;
    const active = consoleHost.mutationLease?.() ?? (() => true);
    if (!active()) return;
    const n = items.length;
    const deleting = operation === 'delete';
    const running = items.some(i => i.running || i.task_alive);
    if (deleting || (operation === 'archive' && (running || batch || n > 1))) {
      const name = sessionTitle(items[0]);
      const title = deleting ? (n > 1 ? 'archived.askMany' : 'archived.ask') : (n > 1 ? 'archive.askMany' : 'archive.ask');
      if (!await confirm({
        title: t(title, { name, n }),
        body: [running && t('archive.stopWarning'), t(deleting ? 'archived.warning' : 'archive.keep')].filter(Boolean).join(' '),
        confirm: t(deleting ? 'archived.delete' : running ? 'archive.stop' : 'archive.action'),
        danger: deleting || running,
      })) return;
    }
    if (!active()) return;
    items.forEach(i => pending.current.add(i.id));
    const { done, failed } = await changeSessions(items, operation, i => deviceApi(i.device ?? terminalDevice(i.id)), active);
    items.forEach(i => pending.current.delete(i.id));
    if (!active()) return;
    const { s, path } = current.current;
    if (done.length) {
      const restore = operation === 'restore';
      for (const i of done) s.hide(i.id, !restore);
      if (!restore) {
        s.closeTabs(done.map(i => i.id), { record: false });
        if (done.some(i => path === '/s/' + i.id || path === '/t/' + i.id)) navigate('/');
      }
      toast(t(restore ? 'archived.restored' : deleting ? 'archived.deleted' : 'archive.done', { n: done.length }), 'ok',
        operation === 'archive' ? { label: t('sess.undo'), onClick: () => active() && run(done, 'restore') } : null);
    }
    s.reload();
    s.reloadFolders();
    if (failed.length) {
      const e = failed[0].error;
      const msg = operation === 'archive' && [404, 405].includes(e.status) ? t('archived.unsupported') : errorText(t, e);
      toast(t('archived.failed', { n: failed.length }) + ' · ' + msg, 'error', {
        label: t('archived.retry'), onClick: () => active() && run(failed.map(f => f.item), operation),
      });
    }
    return done.length > 0;
  }
  return run;
}
