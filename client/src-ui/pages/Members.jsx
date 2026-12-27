// 成员入口已统一上云至 CloudSpace（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md）：
// - 保留 Avatar 供会话列表/任务看板复用；
// - Members / MembersCard / MemberLogin 均优雅指向云端空间，不再调用已拆除的旧单机 /api/members 与 /__looklook/feishu/* 接口。
import { Users } from 'lucide-react';
import { useTranslation } from 'react-i18next';

import { Link } from '../shared/router.jsx';
import { useSpace } from '../shared/spaceApi.js';
import { Card, Row } from '../shared/ui.jsx';
import CloudSpace from './CloudSpace.jsx';

export function Avatar({ m, member, size = 28 }) {
  const item = m ?? member;
  const name = item?.name || item?.nickname || '';
  if (item?.avatar) return <img className="mem-avatar" src={item.avatar} alt="" width={size} height={size} referrerPolicy="no-referrer" />;
  return (
    <span className="mem-avatar mem-avatar-text" style={{ width: size, height: size }} aria-hidden="true">
      {[...name][0] ?? '·'}
    </span>
  );
}

/** 原 /members 路由平滑承接到云端空间工作台。 */
export default function Members() {
  return <CloudSpace />;
}

/** 设置页里的「团队与云端空间」入口卡片（仅在多团队或已登录时引导至云端空间）。 */
export function MembersCard() {
  const { t } = useTranslation();
  const space = useSpace();
  const org = space.currentOrg;
  const sub = org
    ? t('space.settings_card_sub', { org: org.name || org.slug, count: org.member_count ?? 1 })
    : t('space.settings_card_solo');
  return (
    <Card id="set-members" title={t('space.title')} sub={sub}>
      <Row label={t('space.manage_team')} hint={t('space.manage_team_hint')}>
        <Link to="/space?tab=members" className="btn btn-sm">
          <Users size={14} aria-hidden="true" />
          {t('space.open_workspace')}
        </Link>
      </Row>
    </Card>
  );
}

/** 云端身份票据失效时的重新登录引导（不再强依赖旧单机飞书 OAuth）。 */
export function MemberLogin() {
  const { t } = useTranslation();
  return (
    <div className="auth stack">
      <h2>{t('space.reauth_title')}</h2>
      <p className="muted">{t('space.reauth_body')}</p>
      <Link to="/account" className="btn btn-primary btn-block">
        {t('space.go_login')}
      </Link>
    </div>
  );
}
