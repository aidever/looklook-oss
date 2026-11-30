// 多人协作（设置页“通用”里）：记下谁开的会话；飞书群成员 @ 机器人提问（只读，限次数）。
// 以前是要授权的 team 插件，现在是普通功能，后端见 src/team.rs，接口 /api/team。
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus } from '../App.jsx';
import { api } from './api.js';
import { errorText } from './i18n.js';
import { Link } from './router.jsx';
import { Button, Card, ErrorNote, Field, More, Row, Switch, useLoad, useToast } from './ui.jsx';

const NUMS = [
  ['per_user_hour', 1, 100],
  ['per_group_hour', 1, 500],
  ['per_day', 1, 2000],
  ['max_chars', 20, null],
  ['timeout_secs', 30, null],
];
const OK = new Set(['answered']);
const PENDING = new Set(['asked']);

function when(ms, lang) {
  return new Date(ms).toLocaleString(lang, { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });
}

export default function TeamCard() {
  const { t, i18n } = useTranslation();
  const toast = useToast();
  const { reload: reloadStatus } = useStatus();
  const [data, error, reload] = useLoad(() => api.get('/team'));
  const [feishu] = useLoad(() => api.get('/notify').catch(() => null));
  const [s, setS] = useState(null);
  const [groupsText, setGroupsText] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!data) return;
    setS(data.settings);
    setGroupsText(data.settings.groups.join('\n'));
  }, [data]);

  if (error) return <ErrorNote error={error} />;
  if (!data || !s) return null;
  const max = { max_chars: data.limits.question_max, timeout_secs: data.limits.timeout_max };
  const bound = feishu?.feishu?.bound;
  const groups = groupsText
    .split('\n')
    .map((x) => x.trim())
    .filter(Boolean);
  const seen = data.groups_seen.filter((g) => !groups.includes(g.chat_id));

  const save = async (next) => {
    setBusy(true);
    try {
      const v = await api.put('/team', next);
      setS(v);
      setGroupsText(v.groups.join('\n'));
      toast(t('common.saved'));
      // 状态里的 features（会话列表的“只看我的”）跟着变
      reloadStatus();
      reload();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const toggle = (k) => (on) => save({ ...s, groups, [k]: on });

  return (
    <Card id="set-team" title={t('team.title')} sub={t('team.lead')}>
      <Row label={t('team.op_title')} hint={t('team.op_body')}>
        <Switch checked={s.operator} disabled={busy} onChange={toggle('operator')} label={t('team.op_title')} />
      </Row>
      <Row label={t('team.ask_title')} hint={t('team.ask_body')}>
        <Switch checked={s.group_ask} disabled={busy} onChange={toggle('group_ask')} label={t('team.ask_title')} />
      </Row>
      {s.group_ask && feishu && !bound && (
        <p className="small muted">
          {t('team.need_feishu')} <Link to="/ai#feishu">{t('team.need_feishu_link')}</Link>
        </p>
      )}
      {s.group_ask && (
        <More summary={t('team.ask_more', { n: data.today })}>
          <Field label={t('team.groups')}>
            <textarea rows={3} value={groupsText} spellCheck={false} onChange={(e) => setGroupsText(e.target.value)} />
          </Field>
          {seen.length > 0 && (
            <>
              <div className="small muted">{t('team.seen')}</div>
              <div className="chips team-seen">
                {seen.map((g) => (
                  <button key={g.chat_id} type="button" className="chip mono" title={when(g.last_at, i18n.language)} onClick={() => setGroupsText([...groups, g.chat_id].join('\n'))}>
                    {g.chat_id}
                  </button>
                ))}
              </div>
            </>
          )}
          <div className="team-nums">
            {NUMS.map(([k, min, hi]) => (
              <Field key={k} label={t(`team.${k}`)}>
                <input type="number" inputMode="numeric" min={min} max={hi ?? max[k]} value={s[k]} onChange={(e) => setS({ ...s, [k]: Number(e.target.value) || 0 })} />
              </Field>
            ))}
          </div>
          <Field label={t('team.workdir')} hint={t('team.workdir_hint')}>
            <input type="text" value={s.workdir} spellCheck={false} autoComplete="off" onChange={(e) => setS({ ...s, workdir: e.target.value })} />
          </Field>
          <div className="team-save">
            <Button busy={busy} onClick={() => save({ ...s, groups })}>
              {t('action.save')}
            </Button>
          </div>
          <h3 className="team-log-title">
            {t('team.log')}
          </h3>
          {data.log.length === 0 ? (
            <p className="small muted">{t('team.log_empty')}</p>
          ) : (
            <ul className="team-log">
              {data.log.map((e, i) => (
                <li key={`${e.at}-${i}`}>
                  <span className="small muted">{when(e.at, i18n.language)}</span>
                  <span className="ellipsis grow" title={e.question}>
                    <b>{e.sender_name || e.sender.slice(0, 10)}</b> {e.question}
                  </span>
                  <span className={`badge${OK.has(e.outcome) ? ' badge-ok' : PENDING.has(e.outcome) ? '' : ' badge-warn'}`}>
                    {t(`team.out.${e.outcome}`, { defaultValue: e.outcome })}
                    {e.secs ? ` · ${t('team.secs', { n: e.secs })}` : ''}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </More>
      )}
    </Card>
  );
}
