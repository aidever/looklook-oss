// 公司飞书群与企业集成已迁至云端服务端统一维护（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md），
// 本机面板仅保留跳转云端空间的轻量提示，不再调用已移除的旧单机团队飞书接口。
import { useTranslation } from 'react-i18next';

import { Link } from '../shared/router.jsx';
import { Card, Row } from '../shared/ui.jsx';

export function GroupBindPanel() {
  const { t } = useTranslation();
  return (
    <Card title={t('space.feishu_cloud_title')} sub={t('space.feishu_cloud_sub')}>
      <Row label={t('space.feishu_cloud_row')} hint={t('space.feishu_cloud_hint')}>
        <Link to="/space" className="btn btn-sm">
          {t('space.open_workspace')}
        </Link>
      </Row>
    </Card>
  );
}

export default GroupBindPanel;
