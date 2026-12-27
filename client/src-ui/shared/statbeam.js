// Statbeam 监控页面的纯计算逻辑：格式化、折线/面积曲线路径、坐标轴刻度、CSV 导出。

export const RANGES = [
  { span: 900, key: '15m', label: '15 分钟', short: '15分' },
  { span: 3600, key: '1h', label: '1 小时', short: '1小时' },
  { span: 21600, key: '6h', label: '6 小时', short: '6小时' },
  { span: 86400, key: '24h', label: '24 小时', short: '24小时' },
  { span: 604800, key: '7d', label: '7 天', short: '7天' },
  { span: 2592000, key: '30d', label: '30 天', short: '30天' },
];

export const METRICS = {
  cpu: { key: 'cpu', fields: [2], colorKey: 'cpu' },
  mem: { key: 'mem', fields: [3], colorKey: 'mem' },
  disk: { key: 'disk', fields: [4], colorKey: 'disk' },
  net: { key: 'net', fields: [5, 6], colorKey: 'net' },
  io: { fields: [7, 8], colorKey: 'io' },
  swap: { fields: [9], colorKey: 'mem' },
  paging: { fields: [10, 11], colorKey: 'io' },
  psi: { fields: [12], colorKey: 'mem' },
  wait: { fields: [13], colorKey: 'cpu' },
  dram: { fields: [14, 15], colorKey: 'net' },
};

const two = (n) => String(n).padStart(2, '0');
export const round1 = (n) => Math.round(n * 10) / 10;
export const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));

export function fmtPct(n) {
  if (n == null || Number.isNaN(n)) return '0.0%';
  return `${n.toFixed(n > 0 && n < 1 ? 2 : 1)}%`;
}

export function fmtAmount(n, speed = false, decimals) {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let val = Math.max(0, Number(n) || 0);
  let i = 0;
  while (val >= 1024 && i < units.length - 1) {
    i += 1;
    val /= 1024;
  }
  const d = decimals ?? (i && val < 100 ? 1 : 0);
  return `${val.toFixed(d)} ${units[i]}${speed ? '/s' : ''}`;
}

export const fmtRate = (n) => fmtAmount(n, true);

export function compactRate(str) {
  return str.replace('iB/', '/').replace(' ', '\u2009');
}

export function fmtTime(ts, kind = 'full') {
  const d = new Date(ts * 1000);
  const date = `${two(d.getMonth() + 1)}/${two(d.getDate())}`;
  const clock = `${two(d.getHours())}:${two(d.getMinutes())}`;
  const seconds = `${clock}:${two(d.getSeconds())}`;
  if (kind === 'date') return date;
  if (kind === 'clock') return clock;
  if (kind === 'seconds') return seconds;
  if (kind === 'short') return `${date} ${clock}`;
  return `${date} ${seconds}`;
}

export function fmtUptimeZh(total, labels = { d: '天', h: '小时', m: '分' }) {
  const sec = Math.max(0, Math.floor(total || 0));
  const days = Math.floor(sec / 86400);
  const hours = Math.floor((sec % 86400) / 3600);
  const mins = Math.floor((sec % 3600) / 60);
  return `${days ? `${days} ${labels.d} ` : ''}${hours} ${labels.h} ${mins} ${labels.m}`;
}

export function splitValue(formatted) {
  const parts = String(formatted).match(/[\d.]+|[^\d.]+/g);
  if (!parts || parts.length === 0) return ['0', ''];
  return [parts[0], parts.slice(1).join('').trim()];
}

export const sumFields = (row, fields) => fields.reduce((acc, f) => acc + (row[f] || 0), 0);

export function niceCeiling(n) {
  if (!(n > 0)) return 1;
  const k = 10 ** Math.floor(Math.log10(n));
  const found = [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10].find((f) => f * k >= n) ?? 10;
  return found * k;
}

/** 生成平滑三次贝塞尔折线路径（与 Statbeam charts.js 一致）。 */
export function buildLinePath(points) {
  if (!points.length) return '';
  let d = `M${points[0][0]},${points[0][1]}`;
  for (let k = 1; k < points.length; k += 1) {
    const [l, a] = points[k - 1];
    const [r, b] = points[k];
    const pad = round1((r - l) * 0.27);
    d += `C${round1(l + pad)},${a},${round1(r - pad)},${b},${r},${b}`;
  }
  return d;
}

/** 按时间断档（> step * 1.65）拆分成若干连续段。 */
export function splitChunks(series, step, fieldFn, xFn, yFn) {
  const chunks = [];
  let chunk = null;
  for (let i = 0; i < series.length; i += 1) {
    const row = series[i];
    const value = fieldFn(row, i);
    if (!Number.isFinite(value)) {
      chunk = null;
      continue;
    }
    if (!chunk || row[0] - series[i - 1][0] > step * 1.65) {
      chunk = [];
      chunks.push(chunk);
    }
    chunk.push([round1(xFn(row)), round1(yFn(value))]);
  }
  return chunks;
}

/** 二分查找最接近目标时间戳的样本索引。 */
export function nearestIndex(series, ts) {
  if (!series.length) return -1;
  let lo = 0;
  let hi = series.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (series[mid][0] < ts) lo = mid + 1;
    else hi = mid;
  }
  if (lo > 0 && ts - series[lo - 1][0] < series[lo][0] - ts) lo -= 1;
  return lo;
}

// bounds stores [min, max, valid sample count] for each metric, excluding ts/n.
export function fieldStats(data, field) {
  let sum = 0;
  let count = 0;
  let peak = null;
  let peakIndex = null;
  data.series.forEach((row, i) => {
    if (!Number.isFinite(row[field])) return;
    const limit = data.bounds?.[i]?.[field - 2];
    const weight = limit?.[2] ?? row[1];
    sum += row[field] * weight;
    count += weight;
    const high = limit?.[1] ?? (data.step === 5 ? row[field] : null);
    if (high != null && (peak == null || high > peak)) {
      peak = high;
      peakIndex = i;
    }
  });
  return { mean: count ? sum / count : null, peak, peakIndex };
}

export function selectedWindow(a, b) {
  const until = Math.ceil(Math.max(a, b));
  const span = until - Math.floor(Math.min(a, b));
  return span >= 5 ? { until, span } : null;
}

/** 计算当前时段加权均值与峰值。 */
export function computeSummary(data, key) {
  const spec = METRICS[key];
  const series = data?.series ?? [];
  const count = series.reduce((n, r) => n + (r[1] || 1), 0);
  const mean = count > 0 ? series.reduce((v, r) => v + sumFields(r, spec.fields) * (r[1] || 1), 0) / count : 0;
  const peak = data?.peaks?.[key] ?? 0;
  return { mean, peak };
}

/** 构造 Statbeam 格式的 CSV 导出内容（UTC 时间戳）。 */
export function buildCsv(data) {
  const extra = data.end == null ? '' : ',swap_percent,swap_in_Bps,swap_out_Bps,memory_psi_some_avg10_percent,io_wait_percent,dram_read_Bps,dram_write_Bps';
  const header = 'UTC_start,samples,cpu_percent,memory_percent,disk_percent,receive_Bps,send_Bps,read_Bps,write_Bps' + extra;
  const rows = (data?.series ?? []).map(([ts, ...values]) => {
    const clampedTs = Math.max(ts, data.first ?? ts, (data.end ?? data.latest?.ts ?? ts) - (data.span ?? 900));
    return [new Date(clampedTs * 1000).toISOString(), ...values].join(',');
  });
  return [header, ...rows].join('\r\n');
}

/** 判断 `/api/metrics` 响应状态：ready（可用）、warming（刚启动尚无首条样本）、legacy（旧版客户端）。 */
export function classifyMetricsResponse(res) {
  if (res && res.ready === true) return 'ready';
  if (res && res.ready === false) return 'warming';
  if (res && typeof res === 'object' && 'now' in res) return 'legacy';
  return 'warming';
}
