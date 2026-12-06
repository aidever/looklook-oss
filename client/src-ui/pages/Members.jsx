// 成员（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §3.2、§4）：谁能用这台电脑、什么角色、项目负责人、邀请链接。
// 设置里一直有入口（加第二个人就是从这里开始）；一个人用时只显示“我”和邀请。后端见 src/members.rs、gateway/members_api.rs。
import { Link2, Trash2, UserPlus } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { can, reloadMe, useMe } from '../shared/me.jsx';
import { Link } from '../shared/router.jsx';
import Select from '../shared/Select.jsx';
import { Button, Card, CopyButton, ErrorNote, More, Row, Switch, useConfirm, useLoad, useToast } from '../shared/ui.jsx';

const ROLES = ['admin', 'member', 'viewer'];

export function Avatar({ m, size = 28 }) {
  const name = m?.name || '';
  if (m?.avatar) return <img className="mem-avatar" src={m.avatar} alt="" width={size} height={size} referrerPolicy="no-referrer" />;
  return (
    <span className="mem-avatar mem-avatar-text" style={{ width: size, height: size }} aria-hidden="true">
      {[...name][0] ?? '·'}
    </span>
  );
}

export default function Members() {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const me = useMe();
  const admin = can(me, 'admin');
  const [data, error, reload] = useLoad(() => api.get('/members'));
  const [projects] = useLoad(() => api.get('/projects').catch(() => ({ items: [] })));
  const [inviteRole, setInviteRole] = useState('member');
  const [link, setLink] = useState(null);
  const [busy, setBusy] = useState(false);

  if (error) return <ErrorNote error={error} />;
  if (!data) return null;
  const run = async (fn, ok) => {
    setBusy(true);
    try {
      await fn();
      if (ok) toast(ok);
      reload();
      reloadMe();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const nameOf = (m) => m.name || (m.owner ? t('mem.owner_unnamed') : m.id);
  const invite = () =>
    run(async () => {
      const r = await api.post('/members/invites', { role: inviteRole });
      setLink(new URL(r.path, location.origin).href);
    });
  const remove = async (m) => {
    if (!(await confirm({ title: t('mem.remove_title', { name: nameOf(m) }), body: t('mem.remove_body'), confirm: t('mem.remove'), danger: true }))) return;
    run(() => api.del(`/members/${encodeURIComponent(m.id)}`), t('mem.removed'));
  };
  const teamOf = (path) => data.projects.find((p) => p.project === path) ?? { project: path, owners: [], groups: [], viewer_can_edit: false };
  const projectList = (projects?.items ?? []).filter((p) => p?.workdir).map((p) => ({ path: p.workdir, name: p.workdir.split(/[\\/]/).filter(Boolean).pop() }));

  return (
    <div className="stack">
      <Card title={t('mem.title')} sub={data.solo ? t('mem.solo_lead') : t('mem.lead')}>
        <ul className="mem-list">
          {data.items.map((m) => (
            <li key={m.id} className="mem-row">
              <Avatar m={m} />
              <span className="mem-name">
                <span className="ellipsis">{nameOf(m)}</span>
                <span className="small muted">
                  {t(`mem.source.${m.source}`)}
                  {m.id === me.member?.id ? ` · ${t('mem.you')}` : ''}
                </span>
              </span>
              {admin && !data.solo ? (
                <Select value={m.role} disabled={busy} onChange={(e) => run(() => api.patch(`/members/${encodeURIComponent(m.id)}`, { role: e.target.value }), t('common.saved'))} aria-label={t('mem.role')} options={ROLES.map((r) => [r, t(`mem.role_${r}`)])} />
              ) : (
                <span className="badge">{t(`mem.role_${m.role}`)}</span>
              )}
              {admin && !m.owner && (
                <button type="button" className="btn btn-plain btn-icon" disabled={busy} onClick={() => remove(m)} aria-label={t('mem.remove')} title={t('mem.remove')}>
                  <Trash2 size={15} />
                </button>
              )}
            </li>
          ))}
        </ul>
        <More summary={t('mem.roles_more')}>
          <p className="small">{t('mem.role_admin_hint')}</p>
          <p className="small">{t('mem.role_member_hint')}</p>
          <p className="small">{t('mem.role_viewer_hint')}</p>
          <p className="small muted">{t('mem.boundary')}</p>
        </More>
      </Card>

      {admin && (
        <Card title={t('mem.invite_title')} sub={t('mem.invite_lead')}>
          {!me.feishu?.configured && <p className="small muted">{t('mem.need_feishu')}</p>}
          <Row label={t('mem.invite_role')}>
            <div className="mem-invite">
              <Select value={inviteRole} onChange={(e) => setInviteRole(e.target.value)} options={ROLES.map((r) => [r, t(`mem.role_${r}`)])} aria-label={t('mem.invite_role')} />
              <Button icon={UserPlus} busy={busy} disabled={!me.feishu?.configured} onClick={invite}>
                {t('mem.invite_make')}
              </Button>
            </div>
          </Row>
          {link && (
            <div className="mem-link">
              <code className="ellipsis">{link}</code>
              <CopyButton text={link} />
            </div>
          )}
          {data.invites.length > 0 && (
            <More summary={t('mem.invites_open', { n: data.invites.length })}>
              <ul className="mem-list">
                {data.invites.map((i) => (
                  <li key={i.token} className="mem-row">
                    <Link2 size={15} aria-hidden="true" />
                    <span className="mem-name">
                      <span>{t(`mem.role_${i.role}`)}</span>
                      <span className="small muted">{t('mem.invite_until', { when: new Date(i.expires_at).toLocaleString() })}</span>
                    </span>
                    <button type="button" className="btn btn-plain btn-sm" disabled={busy} onClick={() => run(() => api.del(`/members/invites/${i.token}`))}>
                      {t('mem.invite_revoke')}
                    </button>
                  </li>
                ))}
              </ul>
            </More>
          )}
        </Card>
      )}

      {!data.solo && projectList.length > 0 && (
        <Card title={t('mem.projects_title')} sub={t('mem.projects_lead')}>
          {projectList.map((p) => {
            const team = teamOf(p.path);
            const owner = can(me, 'project_owner', team.project);
            return (
              <Row key={p.path} label={p.name || p.path} hint={team.owners.map((o) => nameOf(data.items.find((m) => m.id === o) ?? { id: o })).join('、') || t('mem.no_owner')} stack>
                <div className="mem-proj">
                  {admin && (
                    <Select
                      value=""
                      placeholder={t('mem.owner_add')}
                      onChange={(e) => {
                        const v = e.target.value;
                        const owners = team.owners.includes(v) ? team.owners.filter((o) => o !== v) : [...team.owners, v];
                        run(() => api.put('/members/projects', { project: p.path, owners }), t('common.saved'));
                      }}
                      options={data.items.map((m) => [m.id, `${team.owners.includes(m.id) ? '✓ ' : ''}${nameOf(m)}`])}
                      aria-label={t('mem.owner_add')}
                    />
                  )}
                  {(admin || owner) && (
                    <Switch checked={team.viewer_can_edit} disabled={busy} onChange={(on) => run(() => api.put('/members/projects', { project: p.path, viewer_can_edit: on }))} label={t('mem.viewer_can_edit')} />
                  )}
                </div>
              </Row>
            );
          })}
        </Card>
      )}
    </div>
  );
}

/** 设置页里的小卡片：几个人、进成员页 */
export function MembersCard() {
  const { t } = useTranslation();
  const me = useMe();
  const n = me.solo ? 1 : (me.members ?? []).length;
  return (
    <Card id="set-members" title={t('mem.title')} sub={me.solo ? t('mem.solo_lead') : t('mem.count', { n })}>
      <Row label={t('mem.manage')} hint={t('mem.manage_hint')}>
        <Link to="/members" className="btn btn-sm">
          {t('mem.open')}
        </Link>
      </Row>
    </Card>
  );
}

/** 多人时没登录：在飞书里直接去免登，否则给“用飞书登录”按钮（登录页本身在 /__looklook/feishu/login，免登和网页授权都在那里） */
export function MemberLogin() {
  const { t } = useTranslation();
  const me = useMe();
  const url = `${me.feishu?.url ?? '/__looklook/feishu/login'}?next=${encodeURIComponent(location.pathname + location.search)}`;
  const inFeishu = /Lark|Feishu/i.test(navigator.userAgent);
  if (inFeishu && me.feishu?.configured) {
    location.replace(url);
    return null;
  }
  return (
    <div className="auth stack">
      <h2>{t('mem.login_title')}</h2>
      <p className="muted">{me.feishu?.configured ? t('mem.login_lead') : t('mem.login_no_feishu')}</p>
      {me.feishu?.configured && (
        <a className="btn btn-primary btn-block" href={url}>
          {t('mem.login_feishu')}
        </a>
      )}
    </div>
  );
}
