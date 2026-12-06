// 设置页“AI”分区的安全网（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §11）：拒绝规则（硬红线，AI 要运行的命令命中就直接拒绝、让它换做法，
// 从不叫人批）和每轮检查点的开关。所有电脑一份（同步集合 guard），这里只是编辑；判断在客户端（guard.rs、checkpoint.rs）。
import { X } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { api } from '../shared/api.js';
import { More, Row } from '../shared/page.jsx';
import { Button, Card, ErrorNote, Switch, useAction, useLoad } from '../shared/ui.jsx';

export default function GuardCard() {
  const { t } = useTranslation();
  const [data, loadError, reload] = useLoad(() => api.get('/guard'));
  const { busy, error, run } = useAction();
  const [pattern, setPattern] = useState('');
  const g = data?.guard;
  const on = g?.builtin_on ?? [];
  const save = async (patch) => (await run(() => api.put('/guard', { ...g, ...patch }))) && (reload(), true);
  const add = async (e) => {
    e.preventDefault();
    if (pattern.trim() && (await save({ rules: [...g.rules, { pattern: pattern.trim() }] }))) setPattern('');
  };
  // 检查点开关一行；建议的拒绝规则（默认都关，每条能单独开）、自己的规则、限制都收在下面
  return (
    <Card id="guard" title={t('guard.title')} sub={t('guard.lead')}>
      <ErrorNote error={loadError} />
      {g && (
        <>
          <Row label={t('guard.checkpoints')} hint={t('guard.checkpoints_hint')}>
            <Switch checked={g.checkpoints} disabled={busy} onChange={(v) => save({ checkpoints: v })} label={t('guard.checkpoints')} />
          </Row>
          {data.builtin && (
            <More summary={on.length ? t('guard.builtin_n_on', { count: data.builtin.length, on: on.length }) : t('guard.builtin_n', { count: data.builtin.length })}>
              <div className="stack" style={{ gap: 0 }}>
                <span className="small muted">{t('guard.builtin_list_hint')}</span>
                {data.builtin.map((b) => (
                  <Row key={b.id} label={<code>{b.rule}</code>} hint={t(`guard.b.${b.id}`)}>
                    <Switch checked={on.includes(b.id)} disabled={busy} onChange={(v) => save({ builtin_on: v ? [...on, b.id] : on.filter((x) => x !== b.id) })} label={b.rule} />
                  </Row>
                ))}
              </div>
            </More>
          )}
          <More summary={g.rules.length ? t('guard.mine_n', { count: g.rules.length }) : t('guard.mine_more')}>
            <div className="stack" style={{ gap: 8 }}>
              <span className="small muted">{t('guard.mine_hint')}</span>
              {g.rules.map((r, n) => (
                <div key={r.pattern} className="gd-rule">
                  <code className="ellipsis" title={r.pattern}>
                    {r.pattern}
                  </code>
                  <Button variant="ghost" icon={X} disabled={busy} aria-label={t('guard.remove', { pattern: r.pattern })} onClick={() => save({ rules: g.rules.filter((_, k) => k !== n) })} />
                </div>
              ))}
              <form className="gd-rule" onSubmit={add}>
                <input
                  className="mono"
                  value={pattern}
                  maxLength={200}
                  placeholder={t('guard.placeholder')}
                  aria-label={t('guard.pattern')}
                  onChange={(e) => setPattern(e.target.value)}
                  style={{ flex: 1, minWidth: 0 }}
                />
                <Button type="submit" variant="secondary" disabled={busy || !pattern.trim()}>
                  {t('guard.add')}
                </Button>
              </form>
              <p className="small muted" style={{ margin: '8px 0 0' }}>
                {t('guard.limits')}
                {data.sync_enabled && ` ${t('guard.synced')}`}
              </p>
            </div>
          </More>
          <ErrorNote error={error} />
        </>
      )}
    </Card>
  );
}
