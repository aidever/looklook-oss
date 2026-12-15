// 电脑：这个账户登录着的全部电脑（数据来自看看平台，见 shared/platform.js），可以切换、改名、让一台退出登录（密码 + 邮箱验证码）。
// “切换到这台”就是顶栏的电脑切换：远程打开和本机 App 都能切（App 经本机客户端连过去）；连不上平台、只有一台时只管本机。
// 每台都能在浏览器里打开（专属地址 ?d={id} 直接连那台）。
// 下面是“共享电脑”：别人的电脑（公用机等），填地址 + 访问码加进来，由本机或账户里一台在线电脑代为转发（src/shared_pcs.rs），不登录账户也能加。
// 远程打开时也可以选“直接连接”：浏览器自己能打开的就不代连，登录后同步地址和备注，点“打开”新标签页打开（shared/directShared.js）。
import { ExternalLink, History, KeyRound, Laptop, LogIn, LogOut, MoreHorizontal, Pencil, Plus, Trash2, Users } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus, webUrl } from '../App.jsx';
import { api, deviceApi, localApi, rtcMode, sharedChangedOn } from '../shared/api.js';
import { DeviceAvatar } from '../shared/brands.jsx';
import { DevicesProvider, osLabel, useDevices } from '../shared/devices.jsx';
import { addDirectCloud, directName, normalizeUrl, removeDirectCloud, syncDirectShared, updateDirectCloud, useDirectShared } from '../shared/directShared.js';
import { platform } from '../shared/platform.js';
import PopMenu from '../shared/PopMenu.jsx';
import Select from '../shared/Select.jsx';
import { query, useRouter } from '../shared/router.jsx';
import { errorText } from '../shared/i18n.js';
import { Button, Card, Empty, ErrorNote, Field, Modal, More, Note, PasswordInput, Skeleton, Time, useAction, useConfirm, useLoad, useToast } from '../shared/ui.jsx';
import InstallKeysCard from './InstallKeys.jsx';
import { SourceTag } from './Membership.jsx';

/** 这台电脑的专属地址，直接连到指定的电脑。 */
export function deviceUrl(base, id) {
  return `${(base || '').replace(/\/$/, '')}/?d=${encodeURIComponent(id)}`;
}

function RenameModal({ device, onClose, onDone }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [name, setName] = useState(device.name);
  const { busy, error, run } = useAction();
  const submit = (e) => {
    e.preventDefault();
    run(async () => {
      await platform.patch(`/devices/${device.id}`, { name: name.trim() });
      toast(t('devices.renamed'));
      onDone();
    });
  };
  return (
    <Modal open onClose={onClose} title={t('devices.rename_title')}>
      <form onSubmit={submit}>
        <Field label={t('settings.device_name')} hint={t('acct.rename_hint')}>
          <input value={name} onChange={(e) => setName(e.target.value)} maxLength={64} autoFocus placeholder={t('devices.name_placeholder')} />
        </Field>
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!name.trim() || name.trim() === device.name}>
            {t('action.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

function RevokeModal({ device, here, email, onClose, onDone }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [sent, setSent] = useState(false);
  const { busy, error, run } = useAction();
  const send = () =>
    run(async () => {
      await platform.post('/revoke-code');
      setSent(true);
    });
  const submit = (e) => {
    e.preventDefault();
    run(async () => {
      await platform.post(`/devices/${device.id}/revoke`, { password, email_code: code });
      toast(t('acct.revoked'));
      onDone();
    });
  };
  return (
    <Modal open onClose={onClose} title={t('acct.revoke_title', { name: device.name })}>
      <form onSubmit={submit}>
        <p className="muted">{t('acct.revoke_explain')}</p>
        {here && <Note kind="warn">{t('acct.revoke_here')}</Note>}
        <Field label={t('acct.password')}>
          <PasswordInput autoComplete="current-password" value={password} onChange={(e) => setPassword(e.target.value)} />
        </Field>
        <Field label={t('acct.email_code')} hint={sent ? t('acct.code_sent', { email }) : null}>
          <div className="row">
            <input inputMode="numeric" autoComplete="one-time-code" maxLength={6} value={code} onChange={(e) => setCode(e.target.value.replace(/\D/g, ''))} placeholder="000000" />
            <Button variant="secondary" onClick={send} disabled={busy}>
              {t(sent ? 'acct.resend_code' : 'acct.send_code')}
            </Button>
          </div>
        </Field>
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" variant="danger" busy={busy} disabled={!password || code.length < 6}>
            {t('acct.revoke_confirm')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

function ComputerRow({ d, here, current, canSwitch, hostUrl, onSwitch, onRename, onRevoke }) {
  const { t } = useTranslation();
  const tags = [];
  if (here) tags.push(<span key="here" className="badge badge-brand">{t('acct.this_computer')}</span>);
  else if (current) tags.push(<span key="cur" className="badge badge-brand">{t('acct.current')}</span>);
  tags.push(
    <span key="on" className={`badge ${d.online ? 'badge-ok' : ''}`}>
      {t(d.online ? 'devices.online' : 'devices.offline')}
    </span>,
  );
  const menu = [
    { icon: Pencil, label: t('acct.rename'), onClick: () => onRename(d) },
    ...(!here ? [{ icon: ExternalLink, label: t('acct.open_in_browser'), onClick: () => window.open(deviceUrl(hostUrl, d.id), '_blank', 'noopener') }] : []),
    { icon: LogOut, label: t('acct.revoke'), onClick: () => onRevoke(d), danger: true },
  ];
  let action = null;
  if (here || current) action = null;
  else if (canSwitch)
    action = (
      <Button variant="secondary" disabled={!d.online} onClick={() => onSwitch(d)}>
        {t('acct.switch')}
      </Button>
    );
  else
    action = (
      <a className={`btn btn-secondary ${d.online ? '' : 'disabled'}`} href={deviceUrl(hostUrl, d.id)} target="_blank" rel="noopener noreferrer" aria-disabled={!d.online || undefined}>
        <ExternalLink size={16} aria-hidden="true" />
        {t('acct.open_in_browser')}
      </a>
    );
  return (
    <li className={`computer ${here || current ? 'current' : ''}`}>
      <DeviceAvatar device={d} size={36} dot />
      <span className="grow computer-text">
        <span className="computer-title">
          <b className="ellipsis">{d.name || t('devices.unnamed')}</b>
          {tags}
        </span>
        <span className="muted small">
          {[osLabel(d.os), d.arch, d.client_version && `v${d.client_version}`].filter(Boolean).join(' · ')}
          {!d.online && d.last_heartbeat_at && (
            <>
              {' · '}
              {t('acct.last_seen')} <Time value={d.last_heartbeat_at} only="relative" />
            </>
          )}
        </span>
      </span>
      <span className="computer-actions">
        {action}
        <PopMenu items={menu} icon={MoreHorizontal} label={t('action.more')} className="btn btn-plain btn-icon" />
      </span>
    </li>
  );
}

const DIRECT = '__direct';

/** 加一台共享电脑 / 改备注名 / 改访问码（`mode`：add、remark、code） */
function SharedModal({ mode, item, loggedIn, hosts = [], onClose, onDone }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [url, setUrl] = useState(item?.url ?? '');
  const [code, setCode] = useState('');
  const [remark, setRemark] = useState(item?.remark ?? '');
  const [via, setVia] = useState('');
  const codeWrap = useRef(null);
  const { busy, error, run } = useAction();
  const targetHost = mode === 'add' ? via || (rtcMode ? hosts[0]?.id : '') : item?.via;
  const direct = mode === 'add' ? via === DIRECT : Boolean(item?.direct);
  const unavailable = rtcMode && !direct && !hosts.some((h) => h.id === targetHost);
  useEffect(() => {
    if (error?.code === 'SHARED_PC_CODE_REQUIRED' || error?.code === 'SHARED_PC_CODE_WRONG') {
      codeWrap.current?.querySelector('input')?.focus();
    }
  }, [error]);
  const submit = (e) => {
    e.preventDefault();
    if (unavailable) return;
    run(async () => {
      if (direct) {
        if (mode === 'add') {
          const u = normalizeUrl(url);
          if (!u) throw Object.assign(new Error('bad url'), { code: 'SHARED_PC_BAD_URL' });
          await addDirectCloud(u, remark.trim(), loggedIn);
        } else await updateDirectCloud(item.id, { remark: remark.trim() }, loggedIn);
        toast(t(mode === 'add' ? 'shared.added' : 'shared.saved'));
        onDone();
        return;
      }
      const ep = rtcMode ? deviceApi(targetHost) : localApi;
      if (mode === 'add') await ep.post('/rtc/shared', { url: url.trim(), code, remark: remark.trim() });
      else await ep.put(`/rtc/shared/${encodeURIComponent(item.id)}`, mode === 'code' ? { code } : { remark: remark.trim() });
      toast(t(mode === 'add' ? 'shared.added' : 'shared.saved'));
      onDone(targetHost);
    });
  };
  const ok = mode === 'add' ? Boolean(url.trim()) : mode === 'remark' ? remark.trim() !== (item?.remark ?? '') : true;
  return (
    <Modal open onClose={onClose} title={t(`shared.${mode}_title`, { name: item?.name })}>
      <form onSubmit={submit}>
        {mode === 'add' && <p className="muted">{t(direct ? 'shared.add_explain_direct' : rtcMode ? 'shared.add_explain_remote' : 'shared.add_explain')}</p>}
        {unavailable && <Note kind="info">{t('shared.no_online_host')}</Note>}
        {mode === 'add' && (
          <Field label={t('shared.via_host')} hint={t('shared.via_hint')}>
            <Select
              value={targetHost || ''}
              onChange={(e) => setVia(e.target.value)}
              options={[
                ...(rtcMode ? hosts.map((h) => [h.id, t('shared.via_label', { name: h.name || t('devices.unnamed') })]) : [['', t('shared.local_host')]]),
                [DIRECT, t('shared.via_direct')],
              ]}
            />
          </Field>
        )}
        {mode === 'add' && (
          <Field label={t('shared.url')} hint={t('shared.url_hint')}>
            <input required value={url} onChange={(e) => setUrl(e.target.value)} inputMode="url" autoCapitalize="off" autoCorrect="off" spellCheck={false} autoFocus placeholder="http://192.168.1.20:1234" />
          </Field>
        )}
        {mode !== 'remark' && !direct && (
          <Field label={t('shared.code')} hint={t(mode === 'add' ? 'shared.code_hint' : 'shared.code_change_hint')}>
            <span ref={codeWrap}>
              <PasswordInput aria-label={t('shared.code')} autoComplete="off" value={code} onChange={(e) => setCode(e.target.value)} autoFocus={mode === 'code'} />
            </span>
          </Field>
        )}
        {mode !== 'code' && (
          <Field label={t('shared.remark')} hint={t('shared.remark_hint')}>
            <input value={remark} onChange={(e) => setRemark(e.target.value)} maxLength={40} autoFocus={mode === 'remark'} placeholder={item?.peer_name || t('shared.remark_placeholder')} />
          </Field>
        )}
        <ErrorNote error={error} />
        <div className="modal-actions">
          <Button variant="ghost" onClick={onClose}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!ok || unavailable}>
            {t(mode === 'add' ? 'shared.add' : 'action.save')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

function SharedRow({ d, current, canSwitch, onSwitch, onEdit, onRemove }) {
  const { t } = useTranslation();
  const menu = [
    { icon: Pencil, label: t('shared.edit_remark'), onClick: () => onEdit('remark', d) },
    { icon: KeyRound, label: t('shared.edit_code'), onClick: () => onEdit('code', d) },
    ...(!rtcMode ? [{ icon: ExternalLink, label: t('acct.open_in_browser'), onClick: () => window.open(d.url, '_blank', 'noopener') }] : []),
    { icon: Trash2, label: t('shared.remove'), onClick: () => onRemove(d), danger: true },
  ];
  return (
    <li className={`computer ${current ? 'current' : ''}`}>
      <DeviceAvatar device={d} size={36} dot />
      <span className="grow computer-text">
        <span className="computer-title">
          <b className="ellipsis">{d.name || t('devices.unnamed')}</b>
          {current && <span className="badge badge-brand">{t('acct.current')}</span>}
          <span className={`badge ${d.online ? 'badge-ok' : ''}`}>{t(d.online ? 'devices.online' : 'devices.offline')}</span>
          {!d.has_code && <span className="badge">{t('shared.no_code')}</span>}
        </span>
        <span className="muted small ellipsis">
          {[d.url, osLabel(d.os), rtcMode && d.via_name ? t('shared.via_label', { name: d.via_name }) : null].filter(Boolean).join(' · ')}
        </span>
        {d.problem && <span className="field-error">{errorText(t, { code: d.problem })}</span>}
      </span>
      <span className="computer-actions">
        {!current && canSwitch && (
          <Button variant="secondary" disabled={!d.online} onClick={() => onSwitch(d)}>
            {t('acct.switch')}
          </Button>
        )}
        {d.problem === 'SHARED_PC_CODE_WRONG' || d.problem === 'SHARED_PC_CODE_REQUIRED' ? (
          <Button variant="secondary" onClick={() => onEdit('code', d)}>
            {t('shared.edit_code')}
          </Button>
        ) : null}
        <PopMenu items={menu} icon={MoreHorizontal} label={t('action.more')} className="btn btn-plain btn-icon" />
      </span>
    </li>
  );
}

/** 直连的共享电脑（远程打开时，登录后同步地址和备注）：点“打开”在新标签页打开它自己的管理台 */
function DirectRow({ d, onEdit, onRemove }) {
  const { t } = useTranslation();
  const menu = [
    { icon: Pencil, label: t('shared.edit_remark'), onClick: () => onEdit('remark', d) },
    { icon: Trash2, label: t('shared.remove'), onClick: () => onRemove(d), danger: true },
  ];
  return (
    <li className="computer">
      <DeviceAvatar device={{ id: d.id, name: d.name, shared: true }} size={36} />
      <span className="grow computer-text">
        <span className="computer-title">
          <b className="ellipsis">{d.name}</b>
          <span className="badge">{t('shared.direct_badge')}</span>
        </span>
        <span className="muted small ellipsis">{d.url}</span>
      </span>
      <span className="computer-actions">
        <Button variant="secondary" onClick={() => onEdit('add', d)}>
          {t('shared.connect_here')}
        </Button>
        <Button variant="secondary" onClick={() => window.open(d.url, '_blank', 'noopener')}>
          <ExternalLink size={16} aria-hidden="true" />
          {t('shared.open')}
        </Button>
        <PopMenu items={menu} icon={MoreHorizontal} label={t('action.more')} className="btn btn-plain btn-icon" />
      </span>
    </li>
  );
}

/** 共享电脑：本机、局域网/公网及远程（经在线电脑）都能看、添、改、删；访问码保存在负责连它的电脑上 */
function SharedComputers({ loggedIn, hosts, editing, setEditing, onSwitch, onChanged }) {
  const { t } = useTranslation();
  const devices = useDevices();
  const confirm = useConfirm();
  const toast = useToast();
  const hostKey = rtcMode ? hosts.map((h) => h.id).join(',') : 'local';
  const [data, error, reload] = useLoad(async () => {
    if (!rtcMode) return localApi.get('/rtc/shared');
    if (hosts.length === 0) return { items: [] };
    const settled = await Promise.all(
      hosts.map((h) =>
        deviceApi(h.id)
          .get('/rtc/shared')
          .then((r) => ({ ok: true, items: (r?.items ?? []).map((x) => ({ ...x, via: h.id, via_name: h.name || '' })) }))
          .catch((e) => ({ ok: false, error: e })),
      ),
    );
    const items = settled.flatMap((r) => (r.ok ? r.items : []));
    const firstErr = settled.find((r) => !r.ok && r.error?.code !== 'REMOTE_FORBIDDEN')?.error;
    if (items.length === 0 && !settled.some((r) => r.ok) && firstErr) throw firstErr;
    return { items };
  }, [hostKey]);
  useEffect(() => {
    const id = setInterval(reload, 15000);
    return () => clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hostKey]);
  const changed = (host) => {
    setEditing(null);
    reload();
    // 设备列表里的共享电脑是后台按节奏问的，改过之后马上重新问
    if (rtcMode && host) sharedChangedOn(host);
    onChanged();
  };
  useEffect(() => {
    if (!loggedIn) return;
    const refresh = () => syncDirectShared(true, { force: true });
    refresh();
    const timer = setInterval(refresh, 30000);
    window.addEventListener('focus', refresh);
    return () => {
      clearInterval(timer);
      window.removeEventListener('focus', refresh);
    };
  }, [loggedIn]);
  const directItems = useDirectShared().filter((x) => loggedIn || x.id.startsWith('d-')).map((x) => ({ ...x, name: directName(x), direct: true }));
  const remove = async (d) => {
    const link = d.direct ? d : directItems.find((x) => x.url === normalizeUrl(d.url));
    const body = d.direct ? 'shared.remove_body_direct' : link ? 'shared.remove_both' : 'shared.remove_body';
    if (!(await confirm({ title: t('shared.remove_title', { name: d.name }), body: t(body), confirm: t('shared.remove'), danger: true }))) return;
    try {
      if (link) await removeDirectCloud(link.id, loggedIn);
      if (!d.direct) {
        const ep = rtcMode ? deviceApi(d.via) : localApi;
        await ep.del(`/rtc/shared/${encodeURIComponent(d.id)}`);
        if (devices.selected === d.id) devices.select?.(devices.def);
      }
      toast(t('shared.removed'));
      changed(d.via);
    } catch (e) {
      toast(errorText(t, e));
    }
  };
  const items = data?.items ?? [];
  const direct = directItems.filter((x) => !items.some((d) => normalizeUrl(d.url) === x.url));
  return (
    <section>
      <div className="section-title">
        <h2>{t('shared.title')}</h2>
      </div>
      {devices.localOnly && (
        <Note kind="info">
          <div className="between">
            <span>{t('shared.local_only_note')}</span>
            <Button variant="secondary" className="btn-sm" onClick={() => devices.setLocalOnly(false)}>
              {t('shared.show_in_list')}
            </Button>
          </div>
        </Note>
      )}
      <ErrorNote error={error} />
      {items.length + direct.length > 0 ? (
        <ul className="computers">
          {items.map((d) => (
            <SharedRow
              key={`${d.via || 'local'}:${d.id}`}
              d={d}
              current={devices.multi && devices.selected === d.id}
              canSwitch={devices.multi && Boolean(devices.byId(d.id))}
              onSwitch={onSwitch}
              onEdit={(mode, item) => setEditing({ mode, item })}
              onRemove={remove}
            />
          ))}
          {direct.map((d) => (
            <DirectRow key={d.id} d={d} onEdit={(mode, item) => setEditing({ mode, item })} onRemove={remove} />
          ))}
        </ul>
      ) : (
        (data || error) && <p className="muted">{t('shared.empty')}</p>
      )}
      <div>
        <Button variant="secondary" onClick={() => setEditing({ mode: 'add' })}>
          <Users size={18} aria-hidden="true" />
          {t('shared.add_button')}
        </Button>
      </div>
      {editing && (
        <SharedModal
          mode={editing.mode}
          item={editing.item}
          loggedIn={loggedIn}
          hosts={hosts}
          onClose={() => setEditing(null)}
          onDone={changed}
        />
      )}
    </section>
  );
}

export default function Computers() {
  const { t } = useTranslation();
  const { status, reload: reloadStatus } = useStatus();
  const devices = useDevices();
  const { search, navigate } = useRouter();
  const guest = !status.account.logged_in;
  const [data, error, reload] = useLoad(() => (guest ? Promise.resolve(null) : platform.get('/devices')), [guest]);
  const [renaming, setRenaming] = useState(null);
  const [revoking, setRevoking] = useState(null);
  const [editingShared, setEditingShared] = useState(null);
  // 在线状态跟着平台走，每 15 秒刷新一次
  useEffect(() => {
    if (guest) return undefined;
    const id = setInterval(reload, 15000);
    return () => clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [guest]);
  // 本机：App 里是这台电脑自己（多台时是列表的 default，选中别的电脑后状态来自那台）
  const session = status.account.session;
  const hereId = rtcMode ? null : devices.multi ? devices.def : session?.device_id;
  const currentId = devices.multi ? devices.selected : rtcMode ? session?.device_id : null;
  const hostUrl = session?.user_host_url;
  const items = (data?.items ?? []).filter((d) => !d.shared);
  const hosts = (items.length ? items : devices.items).filter((d) => d.online && !d.shared);
  useEffect(() => {
    if (query(search, 'add') !== 'shared') return;
    setEditingShared({ mode: 'add' });
    navigate('/devices', { replace: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [search]);
  const max = data?.max ?? 7;
  // 颜色按登录先后分配，和远程打开时顶栏的电脑列表一致
  const ordered = [...items].sort((a, b) => (a.logged_in_at < b.logged_in_at ? -1 : a.logged_in_at > b.logged_in_at ? 1 : 0));
  const colorCtx = devices.multi ? devices : { ...devices, items: ordered };
  const switchTo = (d) => {
    devices.select(d.id);
    navigate('/');
  };
  const done = (fn) => () => {
    fn(null);
    reload();
    // 改名后顶栏的电脑列表、本机缓存的账户信息也跟着变
    devices.reload?.();
    api.get('/account').catch(() => {}).finally(reloadStatus);
  };
  const sharedChanged = () => {
    devices.reload?.();
    reloadStatus();
  };
  const addSharedBtn = (
    <Button variant="secondary" className="btn-sm page-head-push" onClick={() => setEditingShared({ mode: 'add' })}>
      <Plus size={16} aria-hidden="true" />
      {t('shared.add_button')}
    </Button>
  );
  const shared = (
    <SharedComputers
      loggedIn={!guest}
      hosts={hosts}
      editing={editingShared}
      setEditing={setEditingShared}
      onSwitch={switchTo}
      onChanged={sharedChanged}
    />
  );
  if (guest) {
    return (
      <>
        <div className="page-head">
          <h1>{t('acct.computers')}</h1>
          {addSharedBtn}
        </div>
        <Card>
          <div className="between">
            <span>
              <b>{t('shared.mine_guest')}</b>
              <span className="muted small" style={{ display: 'block' }}>
                {t('shared.mine_guest_body')}
              </span>
            </span>
            <Button variant="secondary" onClick={() => navigate('/account')}>
              <LogIn size={18} aria-hidden="true" />
              {t('shared.sign_in')}
            </Button>
          </div>
        </Card>
        {shared}
      </>
    );
  }
  return (
    <>
      <div className="page-head">
        <h1>{t('acct.computers')}</h1>
        <SourceTag error={error} />
        {addSharedBtn}
      </div>
      <div className="section-title">
        <h2>{t('shared.mine')}</h2>
      </div>
      <ErrorNote error={error} />
      {!data && !error ? (
        <Skeleton height={220} />
      ) : items.length === 0 ? (
        <Card>
          <Empty icon={Laptop} title={t('acct.no_computers')} />
        </Card>
      ) : (
        <>
          <p className="muted">{t(devices.multi ? 'acct.computers_lead' : 'acct.computers_lead_single', { n: items.length, max })}</p>
          <div className="meter" aria-hidden="true">
            <i style={{ width: `${Math.min(100, (items.length / max) * 100)}%` }} />
          </div>
          <DevicesProvider value={colorCtx}>
            <ul className="computers">
              {items.map((d) => (
                <ComputerRow
                  key={d.id}
                  d={d}
                  here={d.id === hereId}
                  current={d.id === currentId}
                  canSwitch={devices.multi}
                  hostUrl={hostUrl}
                  onSwitch={switchTo}
                  onRename={setRenaming}
                  onRevoke={setRevoking}
                />
              ))}
            </ul>
          </DevicesProvider>
        </>
      )}
      <Card>
        <div className="between">
          <span>
            <b>{t('acct.add_computer')}</b>
            <span className="muted small" style={{ display: 'block' }}>
              {t('acct.add_computer_body')}
            </span>
          </span>
          <a className="btn btn-secondary" href={webUrl(status, '/download')} target="_blank" rel="noopener noreferrer">
            <Plus size={18} aria-hidden="true" />
            {t('acct.download')}
          </a>
        </div>
      </Card>
      {shared}
      {/* 安装密钥（给服务器、镜像装）和登录记录：少数人用，收起来 */}
      <More summary={t('acct.more_keys')}>
        <InstallKeysCard />
      </More>
      {data?.history?.length > 0 && (
        <More summary={t('acct.history')}>
          <ul className="list">
            {data.history.map((d) => (
              <li key={`${d.id}-${d.logged_out_at}`}>
                <span className="inline">
                  <History size={18} className="muted" aria-hidden="true" />
                  <span>
                    <b>{d.name}</b>
                    <span className="muted small" style={{ display: 'block' }}>
                      {t(`acct.ended.${d.status}`, { defaultValue: d.status })} · <Time value={d.logged_out_at} />
                    </span>
                  </span>
                </span>
              </li>
            ))}
          </ul>
        </More>
      )}
      {renaming && <RenameModal device={renaming} onClose={() => setRenaming(null)} onDone={done(setRenaming)} />}
      {revoking && (
        <RevokeModal
          device={revoking}
          here={revoking.id === hereId}
          email={session?.user?.email}
          onClose={() => setRevoking(null)}
          onDone={done(setRevoking)}
        />
      )}
    </>
  );
}
