// 原单机团队首页（/api/home/summary）已上云，本模块平滑转发至统一的云端空间工作台。
import CloudSpace from './CloudSpace.jsx';

export default function TeamHome() {
  return <CloudSpace />;
}
