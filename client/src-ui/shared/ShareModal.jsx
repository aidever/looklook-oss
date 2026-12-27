// 统一「分享与权限」弹窗（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md 铁律 2）：
// - 顶部 3 选 1（仅自己可见 / 本组可见 / 全公司可见）；
// - 添加同公司其他部门或外部协作者（自动带过期时间）；
// - 严格遵循 Modern Web Guidance <dialog> 规范（原生 showModal / closedby="any" / Safari 外部点击回退 / 零手动 role="dialog"），
//   以及 Looklook 控件规范（Select / useConfirm / showManualCopy）。
import { touchUi, useLayer } from '../shared/layers.js';
import { Building2, Copy, Globe2, Lock, Trash2, UserPlus, Users, X } from 'lucide-react';
import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { copyText, showManualCopy } from './chatCopy.js';
import { consoleHost } from './consoleHost.js';
import { errorText } from './i18n.js';
import Select from './Select.jsx';
import { expandsAccess, spaceApi } from './spaceApi.js';
import { Button, ErrorNote, Note, useConfirm, useToast } from './ui.jsx';

const VIS_OPTIONS = [
  { id: 'private', icon: Lock, titleKey: 'share_modal.vis_private', hintKey: 'share_modal.vis_private_hint' },
  { id: 'team', icon: Users, titleKey: 'share_modal.vis_team', hintKey: 'share_modal.vis_team_hint' },
  { id: 'org', icon: Building2, titleKey: 'share_modal.vis_org', hintKey: 'share_modal.vis_org_hint' },
];

const TTL_OPTIONS = ['7', '30', '90'];

export default function ShareModal({ open, onClose, orgKey, project, teams = [], currentTeamId, onSaved }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const dialogRef = useRef(null);
  useLayer(touchUi && open, () => dialogRef.current?.close());
  const titleId = useId();

  const [visibility, setVisibility] = useState(project?.visibility || 'private');
  const [sharedTeams, setSharedTeams] = useState([]);
  const [loaded, setLoaded] = useState(null);
  const [guests, setGuests] = useState([]);
  const [teamQuery, setTeamQuery] = useState('');
  const [guestEmail, setGuestEmail] = useState('');
  const [guestPerm, setGuestPerm] = useState('view');
  const [guestDays, setGuestDays] = useState('30');
  const [latestLink, setLatestLink] = useState('');
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);

  const projectId = project?.public_id || project?.id;

  // 同步原生 <dialog> showModal() / close()，并提供 Safari closedby 缺失回退
  useEffect(() => {
    const dlg = dialogRef.current;
    if (!dlg) return undefined;
    if (open) {
      if (!dlg.open) dlg.showModal();
    } else if (dlg.open) {
      dlg.close();
    }
    const onDialogClose = () => {
      dlg.returnValue = '';
      onClose?.();
    };
    dlg.addEventListener('close', onDialogClose);

    // Safari 暂不支持 closedby="any"：仅在按下与松开都在弹窗矩形外时关闭（避免选中文字拖出误关）
    let pressedOutside = false;
    const isOutside = (ev) => {
      const r = dlg.getBoundingClientRect();
      return ev.clientX < r.left || ev.clientX > r.right || ev.clientY < r.top || ev.clientY > r.bottom;
    };
    const onDown = (ev) => {
      pressedOutside = ev.target === dlg && isOutside(ev);
    };
    const onUp = (ev) => {
      if (pressedOutside && isOutside(ev)) dlg.close();
      pressedOutside = false;
    };
    const needFallback = !('closedBy' in HTMLDialogElement.prototype);
    if (needFallback) {
      dlg.addEventListener('pointerdown', onDown);
      dlg.addEventListener('pointerup', onUp);
    }
    return () => {
      dlg.removeEventListener('close', onDialogClose);
      if (needFallback) {
        dlg.removeEventListener('pointerdown', onDown);
        dlg.removeEventListener('pointerup', onUp);
      }
    };
  }, [open, onClose]);

  // 打开时拉取项目权限详情
  useEffect(() => {
    if (!open || !orgKey || !projectId) return undefined;
    let alive = true;
    setLoading(true);
    setLoaded(null);
    setError(null);
    setLatestLink('');
    setVisibility(project?.visibility || 'private');
    setSharedTeams([]);
    setTeamQuery('');
    setGuestEmail('');
    spaceApi
      .getProjectAccess(orgKey, projectId)
      .then((r) => {
        if (!alive || !r) return;
        setLoaded({ ...r, projectId });
        if (r.visibility) setVisibility(r.visibility);
        if (Array.isArray(r.shared_teams)) setSharedTeams(r.shared_teams);
        setGuests(Array.isArray(r.guests) ? r.guests : Array.isArray(r.links) ? r.links : []);
      })
      .catch((e) => { if (alive) setError(e); })
      .finally(() => {
        if (alive) setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [open, orgKey, projectId, project?.visibility, project?.shared_teams]);

  const otherTeams = useMemo(() => {
    const q = teamQuery.trim().toLowerCase();
    return (teams || []).filter((tm) => {
      if (String(tm.public_id || tm.id) === String(currentTeamId)) return false;
      if (!/^[1-9][0-9]*$/.test(tm.numeric_id || '')) return false;
      if (!q) return true;
      return `${tm.name || ''} ${tm.slug || ''}`.toLowerCase().includes(q);
    });
  }, [teams, currentTeamId, teamQuery]);

  const teamEntryOf = (tid) => sharedTeams.find((x) => String(x.team_id ?? x.id) === String(tid));

  const toggleTeam = (tm) => {
    const tid = String(tm.numeric_id);
    setSharedTeams((prev) =>
      prev.some((x) => x.team_id === tid && (visibility !== 'org' || x.permission === 'write'))
        ? prev.filter((x) => String(x.team_id ?? x.id) !== String(tid))
        : [...prev.filter((x) => x.team_id !== tid), { team_id: tid, permission: visibility === 'org' ? 'write' : 'read' }],
    );
  };

  const setTeamPerm = (tid, permission) => {
    setSharedTeams((prev) => prev.map((x) => (String(x.team_id ?? x.id) === String(tid) ? { ...x, permission } : x)));
  };

  const saveAccess = async () => {
    if (!orgKey || !projectId || loading || busy || loaded?.projectId !== projectId) return;
    const valid = consoleHost.mutationLease?.() ?? (() => true);
    const dialog = dialogRef.current;
    const grants = visibility === 'private' ? [] : sharedTeams;
    setBusy(true);
    setError(null);
    try {
      if (expandsAccess(loaded, visibility, grants)) {
        const extra = grants.filter((x) => visibility === 'team' || x.permission === 'write').map((x) => {
          const team = teams.find((tm) => String(tm.numeric_id) === x.team_id);
          const permission = t(x.permission === 'write' ? 'share_modal.perm_edit' : 'share_modal.perm_view');
          return (team?.name || team?.slug || '#' + x.team_id) + ' (' + permission + ')';
        });
        const scope = [t(`share_modal.vis_${visibility}`), ...extra].join(' · ');
        const ok = await confirm({
          title: t('share_modal.expand_title'),
          body: t('share_modal.expand_body', { name: project.name, scope }),
          confirm: t('share_modal.expand_save'),
          portalRoot: dialog,
        });
        if (!ok) return;
      }
      if (!valid() || !dialog?.open || !dialog.isConnected || dialog !== dialogRef.current) {
        setError({ code: 'WORK_CHANGED' });
        return;
      }
      await spaceApi.saveProjectAccess(orgKey, projectId, {
        visibility,
        shared_teams: grants,
        version: loaded.version,
      });
      if (!valid() || dialog !== dialogRef.current || !dialog.open) return;
      toast(t('share_modal.saved'));
      onSaved?.({ visibility, shared_teams: grants });
      dialogRef.current?.close('saved');
    } catch (e) {
      setError(e);
      if (e.code === 'WORK_CHANGED' || e.code === 'WORK_RESULT_UNKNOWN') setLoaded(null);
    } finally {
      setBusy(false);
    }
  };

  const copyUrl = async (url) => {
    if (!url) return;
    if (await copyText(url)) toast(t('action.copied'));
    else showManualCopy(url);
  };

  const addGuest = async (ev) => {
    ev.preventDefault();
    const email = guestEmail.trim();
    if (!email || !orgKey || !projectId) return;
    setBusy(true);
    setError(null);
    try {
      const r = await spaceApi.addProjectGuest(orgKey, projectId, {
        email,
        permission: guestPerm,
        ttl_days: Number(guestDays) || 30,
      });
      const item = r?.link ?? r ?? { id: String(Date.now()), email, permission: guestPerm, expires_at: r?.expires_at };
      setGuests((prev) => [item, ...prev]);
      setGuestEmail('');
      const url = r?.url || item?.url || '';
      if (url) setLatestLink(url);
      toast(t('share_modal.guest_added'));
    } catch (e) {
      setError(e);
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };

  const revokeGuest = async (g) => {
    const ok = await confirm({
      title: t('share_modal.revoke_title'),
      body: t('share_modal.revoke_body', { target: g.email || g.name || t('share_modal.guest_default') }),
      confirm: t('share_modal.revoke_confirm'),
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.revokeProjectAccess(orgKey, projectId, g.id);
      setGuests((prev) => prev.filter((x) => x.id !== g.id));
      toast(t('share_modal.revoked'));
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <dialog ref={dialogRef} closedby="any" aria-labelledby={titleId} className="ll-dialog share-dialog">
      <div className="share-dialog-head">
        <div className="grow">
          <h1 id={titleId} className="share-dialog-title">
            {t('share_modal.title', { name: project?.name || '' })}
          </h1>
          <p className="small muted" style={{ margin: '2px 0 0' }}>
            {t('share_modal.subtitle')}
          </p>
        </div>
        <button type="button" className="btn btn-plain btn-icon" onClick={() => dialogRef.current?.close()} aria-label={t('action.close')}>
          <X size={18} aria-hidden="true" />
        </button>
      </div>

      <div className="share-dialog-body stack">
        {/* 1. 顶部 3 选 1：仅自己 / 本组 / 全公司 */}
        <fieldset className="share-vis-group" disabled={busy || !loaded}>
          <legend className="field-label">{t('share_modal.scope_label')}</legend>
          <div className="share-vis-grid">
            {VIS_OPTIONS.map((opt, idx) => {
              const Icon = opt.icon;
              const checked = visibility === opt.id;
              return (
                <label key={opt.id} className={`share-vis-card ${checked ? 'active' : ''}`}>
                  <input
                    type="radio"
                    name="share-visibility"
                    value={opt.id}
                    checked={checked}
                    autoFocus={open && idx === 0}
                    onChange={() => setVisibility(opt.id)}
                  />
                  <span className="share-vis-ico">
                    <Icon size={17} aria-hidden="true" />
                  </span>
                  <span className="share-vis-text">
                    <b>{t(opt.titleKey)}</b>
                    <span className="small muted">{t(opt.hintKey)}</span>
                  </span>
                </label>
              );
            })}
          </div>
        </fieldset>

        {visibility !== 'private' && teams.length > 1 && (
          <section className="share-sec stack">
            <div className="between">
              <b className="small">{t(visibility === 'org' ? 'share_modal.other_editors' : 'share_modal.other_teams')}</b>
              {teams.length > 5 && (
                <input
                  type="search"
                  className="share-mini-search"
                  value={teamQuery}
                  onChange={(e) => setTeamQuery(e.target.value)}
                  placeholder={t('share_modal.search_teams')}
                  aria-label={t('share_modal.search_teams')}
                />
              )}
            </div>
            <ul className="share-list">
              {otherTeams.map((tm) => {
                const tid = String(tm.numeric_id);
                const entry = teamEntryOf(tid);
                return (
                  <li key={tid} className="share-list-row">
                    <label className="share-check-label grow">
                      <input type="checkbox" disabled={busy || !loaded} checked={visibility === 'org' ? entry?.permission === 'write' : Boolean(entry)} onChange={() => toggleTeam(tm)} />
                      <span className="ellipsis">{tm.name || tm.slug}</span>
                    </label>
                    {entry && visibility === 'team' && (
                      <Select
                        value={entry.permission}
                        disabled={busy || !loaded}
                        onChange={(e) => setTeamPerm(tid, e.target.value)}
                        aria-label={t('share_modal.perm_label')}
                        options={[
                          ['read', t('share_modal.perm_view')],
                          ['write', t('share_modal.perm_edit')],
                        ]}
                      />
                    )}
                  </li>
                );
              })}
            </ul>
          </section>
        )}

        {/* The current service only issues version-specific artifact links.
            Do not send a project ID or guest email to that route in Next. */}
        {consoleHost.base ? <p className="small muted">{t('share_modal.guest_unavailable')}</p> : (
        <section className="share-sec stack">
          <div className="inline">
            <Globe2 size={15} aria-hidden="true" className="muted" />
            <b className="small">{t('share_modal.guests_title')}</b>
            <span className="small muted">{t('share_modal.guests_hint')}</span>
          </div>
          <form className="share-guest-form" onSubmit={addGuest}>
            <input
              type="email"
              value={guestEmail}
              onChange={(e) => setGuestEmail(e.target.value)}
              placeholder={t('share_modal.guest_email_placeholder')}
              aria-label={t('share_modal.guest_email_placeholder')}
              className="grow"
            />
            <Select
              value={guestPerm}
              onChange={(e) => setGuestPerm(e.target.value)}
              aria-label={t('share_modal.perm_label')}
              options={[
                ['view', t('share_modal.perm_view')],
                ['comment', t('share_modal.perm_comment')],
                ['edit', t('share_modal.perm_edit')],
              ]}
            />
            <Select
              value={guestDays}
              onChange={(e) => setGuestDays(e.target.value)}
              aria-label={t('share_modal.ttl_label')}
              options={TTL_OPTIONS.map((d) => [d, t('share_modal.ttl_days', { n: d })])}
            />
            <Button type="submit" variant="ghost" icon={UserPlus} busy={busy} disabled={!guestEmail.trim()}>
              {t('share_modal.add_guest')}
            </Button>
          </form>

          {latestLink && (
            <Note kind="ok">
              <div className="between" style={{ gap: 8 }}>
                <span className="ellipsis small">{latestLink}</span>
                <Button variant="ghost" icon={Copy} onClick={() => copyUrl(latestLink)}>
                  {t('action.copy')}
                </Button>
              </div>
            </Note>
          )}

          {!loading && guests.length > 0 && (
            <ul className="share-list">
              {guests.map((g) => (
                <li key={g.id} className="share-list-row">
                  <span className="grow">
                    <span className="ellipsis" style={{ display: 'block' }}>{g.email || g.name || t('share_modal.guest_default')}</span>
                    <span className="small muted">
                      {t(`share_modal.perm_${g.permission || 'view'}`)}
                      {g.expires_at ? ` · ${t('share_modal.expires_at', { when: new Date(g.expires_at).toLocaleDateString() })}` : ''}
                    </span>
                  </span>
                  {g.url && (
                    <button type="button" className="btn btn-plain btn-icon" onClick={() => copyUrl(g.url)} aria-label={t('action.copy')} title={t('action.copy')}>
                      <Copy size={15} aria-hidden="true" />
                    </button>
                  )}
                  <button type="button" className="btn btn-plain btn-icon" disabled={busy} onClick={() => revokeGuest(g)} aria-label={t('share_modal.revoke_confirm')} title={t('share_modal.revoke_confirm')}>
                    <Trash2 size={15} aria-hidden="true" />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
        )}

        <ErrorNote error={error} />
      </div>

      <footer className="share-dialog-foot">
        <Button variant="ghost" onClick={() => dialogRef.current?.close()}>
          {t('action.cancel')}
        </Button>
        <Button variant="primary" busy={busy} disabled={loading || loaded?.projectId !== projectId} onClick={saveAccess}>
          {t('action.save')}
        </Button>
      </footer>
    </dialog>
  );
}
