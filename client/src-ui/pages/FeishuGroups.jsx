// 飞书群 = 项目绑定面板（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §8）：
// 列出机器人加入的飞书群，支持绑定/解绑项目、自动拉会议妙记、双向同步飞书任务和每小时限流配置。
import { Link2, Link2Off, RefreshCw, Users } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { can, reloadMe, useMe } from '../shared/me.jsx';
import Select from '../shared/Select.jsx';
import { Button, Card, ErrorNote, Field, More, Note, Row, Switch, useLoad, useToast } from '../shared/ui.jsx';
import './FeishuGroups.css';

function projectName(p) {
  if (!p) return '';
  return p.split(/[\\/]/).filter(Boolean).pop() || p;
}

function GroupItem({ group, projects, admin, onChanged }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [picked, setPicked] = useState(group.project || '');
  const [customPath, setCustomPath] = useState('');
  const [perUser, setPerUser] = useState(group.per_user_hour ?? 10);
  const [perGroup, setPerGroup] = useState(group.per_group_hour ?? 30);
  const [busy, setBusy] = useState(false);

  const bound = Boolean(group.project);
  const targetProject = picked === '__custom__' ? customPath.trim() : picked;

  const run = async (fn, okMsg) => {
    setBusy(true);
    try {
      const r = await fn();
      if (okMsg) toast(okMsg);
      reloadMe();
      onChanged();
      return r;
    } catch (e) {
      toast(errorText(t, e), 'error');
      return null;
    } finally {
      setBusy(false);
    }
  };

  const bind = () => {
    if (!targetProject) return;
    run(
      async () => {
        const res = await api.post('/feishu/groups/bind', {
          chat_id: group.chat_id,
          project: targetProject,
          name: group.name || undefined,
        });
        if (res?.tab_error) toast(t('feishu_team.tab_warn'), 'info');
      },
      t('feishu_team.bound_ok'),
    );
  };

  const unbind = () =>
    run(
      () => api.post('/feishu/groups/unbind', { chat_id: group.chat_id }),
      t('feishu_team.unbound_ok'),
    );

  const patch = (body) =>
    run(
      () => api.patch(`/feishu/groups/${encodeURIComponent(group.chat_id)}`, body),
      t('common.saved'),
    );

  const projOptions = [
    ...projects.map((p) => [p.path, `${p.name} · ${p.path}`]),
    ['__custom__', t('feishu_team.custom_path')],
  ];

  return (
    <li className="fg-item">
      <div className="fg-head">
        <div className="fg-title">
          <span className="fg-name">
            <Users size={15} aria-hidden="true" />
            <span className="ellipsis">{group.name || group.chat_id}</span>
            {bound ? (
              <span className="badge badge-ok">{projectName(group.project)}</span>
            ) : (
              <span className="badge">{t('feishu_team.unbound')}</span>
            )}
          </span>
          <span className="small muted mono ellipsis">{group.chat_id}</span>
        </div>
        {admin && bound && (
          <Button variant="ghost" className="btn-sm" icon={Link2Off} busy={busy} onClick={unbind}>
            {t('feishu_team.unbind')}
          </Button>
        )}
      </div>

      {admin && !bound && (
        <div className="fg-bind-row">
          <Select
            value={picked}
            placeholder={t('feishu_team.pick_project')}
            onChange={(e) => setPicked(e.target.value)}
            options={projOptions}
            aria-label={t('feishu_team.pick_project')}
          />
          {picked === '__custom__' && (
            <input
              type="text"
              value={customPath}
              onChange={(e) => setCustomPath(e.target.value)}
              placeholder={t('feishu_team.custom_path_ph')}
              spellCheck={false}
              autoComplete="off"
            />
          )}
          <Button className="btn-sm" icon={Link2} busy={busy} disabled={!targetProject} onClick={bind}>
            {t('feishu_team.bind')}
          </Button>
        </div>
      )}

      {bound && (
        <div className="fg-options">
          <span className="small muted mono ellipsis" title={group.project}>
            {t('feishu_team.project_path', { path: group.project })}
          </span>
          <Row label={t('feishu_team.auto_minutes')} hint={t('feishu_team.auto_minutes_hint')}>
            <Switch
              checked={Boolean(group.auto_minutes)}
              disabled={!admin || busy}
              onChange={(v) => patch({ auto_minutes: v })}
              label={t('feishu_team.auto_minutes')}
            />
          </Row>
          <Row label={t('feishu_team.sync_tasks')} hint={t('feishu_team.sync_tasks_hint')}>
            <Switch
              checked={Boolean(group.sync_feishu_tasks)}
              disabled={!admin || busy}
              onChange={(v) => patch({ sync_feishu_tasks: v })}
              label={t('feishu_team.sync_tasks')}
            />
          </Row>
          {admin && (
            <More summary={t('feishu_team.rate_more', { u: group.per_user_hour ?? 10, g: group.per_group_hour ?? 30 })}>
              <div className="fg-rates">
                <Field label={t('feishu_team.per_user_hour')}>
                  <input
                    type="number"
                    inputMode="numeric"
                    min={1}
                    max={100}
                    value={perUser}
                    onChange={(e) => setPerUser(Number(e.target.value) || 1)}
                  />
                </Field>
                <Field label={t('feishu_team.per_group_hour')}>
                  <input
                    type="number"
                    inputMode="numeric"
                    min={1}
                    max={500}
                    value={perGroup}
                    onChange={(e) => setPerGroup(Number(e.target.value) || 1)}
                  />
                </Field>
                <Button
                  className="btn-sm"
                  busy={busy}
                  onClick={() => patch({ per_user_hour: perUser, per_group_hour: perGroup })}
                >
                  {t('action.save')}
                </Button>
              </div>
            </More>
          )}
        </div>
      )}
    </li>
  );
}

/** 飞书群绑定项目卡片（嵌入 Notify 页） */
export function GroupBindPanel() {
  const { t } = useTranslation();
  const toast = useToast();
  const me = useMe();
  const admin = can(me, 'admin');
  const [data, error, reload] = useLoad(() => api.get('/feishu/groups'));
  const [projData] = useLoad(() => api.get('/projects').catch(() => ({ items: [] })));
  const [manualChat, setManualChat] = useState('');
  const [manualProj, setManualProj] = useState('');
  const [busy, setBusy] = useState(false);

  const projects = useMemo(
    () =>
      (projData?.items ?? [])
        .filter((p) => p?.workdir)
        .map((p) => ({ path: p.workdir, name: projectName(p.workdir) })),
    [projData],
  );

  if (error) return <ErrorNote error={error} />;
  if (!data) return null;

  const groups = data.groups ?? [];

  const manualBind = async (e) => {
    e.preventDefault();
    if (!manualChat.trim() || !manualProj.trim()) return;
    setBusy(true);
    try {
      await api.post('/feishu/groups/bind', { chat_id: manualChat.trim(), project: manualProj.trim() });
      toast(t('feishu_team.bound_ok'));
      setManualChat('');
      setManualProj('');
      reloadMe();
      reload();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      id="nt-feishu-groups"
      title={t('feishu_team.title')}
      sub={t('feishu_team.lead')}
      action={
        <Button variant="ghost" className="btn-sm" icon={RefreshCw} onClick={reload}>
          {t('feishu_team.refresh')}
        </Button>
      }
    >
      {data.fetch_error && <Note kind="warn">{t('feishu_team.fetch_warn')}</Note>}
      {groups.length === 0 ? (
        <p className="small muted">{t('feishu_team.empty')}</p>
      ) : (
        <ul className="fg-list">
          {groups.map((g) => (
            <GroupItem key={g.chat_id} group={g} projects={projects} admin={admin} onChanged={reload} />
          ))}
        </ul>
      )}

      {admin && (
        <More summary={t('feishu_team.manual_bind')}>
          <form className="fg-manual" onSubmit={manualBind}>
            <Field label={t('feishu_team.chat_id')}>
              <input
                value={manualChat}
                onChange={(e) => setManualChat(e.target.value)}
                placeholder="oc_…"
                spellCheck={false}
                autoComplete="off"
              />
            </Field>
            <Field label={t('feishu_team.pick_project')}>
              <input
                value={manualProj}
                onChange={(e) => setManualProj(e.target.value)}
                placeholder={t('feishu_team.custom_path_ph')}
                spellCheck={false}
                autoComplete="off"
              />
            </Field>
            <div className="fg-actions">
              <Button type="submit" className="btn-sm" busy={busy} disabled={!manualChat.trim() || !manualProj.trim()}>
                {t('feishu_team.bind')}
              </Button>
            </div>
          </form>
        </More>
      )}
    </Card>
  );
}

export default GroupBindPanel;
