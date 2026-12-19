import { useTranslation } from 'react-i18next';
import { consistentUsageOffset } from '../shared/usageInsights.js';

const basename = (p) => p?.split(/[\\/]/).filter(Boolean).pop();
const localRange = (from, until, language) => {
  const date = new Intl.DateTimeFormat(language, { year: 'numeric', month: 'short', day: 'numeric' });
  const time = new Intl.DateTimeFormat(language, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
  const a = new Date(from * 1000), b = new Date(until * 1000);
  return date.format(a) === date.format(b) && a.getFullYear() === b.getFullYear()
    ? `${date.format(a)} · ${time.format(a)}–${time.format(b)}`
    : `${date.format(a)} ${time.format(a)} → ${date.format(b)} ${time.format(b)}`;
};
export const offset = (minutes) => 'UTC' + (minutes < 0 ? '−' : '+') + String(Math.floor(Math.abs(minutes) / 60)).padStart(2, '0') + ':' + String(Math.abs(minutes) % 60).padStart(2, '0');

// Older comparison payloads did not carry a server-calculated delta.
const amountChanged = (row) => Number.isFinite(row.delta) ? row.delta : row.current - row.previous;

export default function UsageChange({ change, metric, onTokens, accountName, agentName, format, tz, today }) {
  const { t, i18n } = useTranslation();
  if (!change || change.unit !== 'completed_hours') return null; // Older daemon: never substitute full-period totals.
  const report = change[metric];
  if (!report) return null;
  const status = consistentUsageOffset(change.previous_from, change.until, tz) ? report.status : 'zone_shift';
  // Interpret only known wire statuses; a newer daemon must not expose a raw key.
  let unavailable;
  switch (status) {
    case 'ready': break;
    case 'no_completed_hour': unavailable = t('usage.change_no_completed_hour'); break;
    case 'no_baseline': unavailable = t('usage.change_no_baseline'); break;
    case 'partial_pricing': unavailable = t('usage.change_partial_pricing'); break;
    case 'zone_shift': unavailable = t('usage.change_zone_shift'); break;
    default: return null;
  }
  const fmt = (n) => format(Math.abs(n));
  const signed = (n) => (n < 0 ? '−' : n > 0 ? '+' : '') + fmt(n);
  const metricName = metric === 'cost' ? t('usage.change_cost') : 'Token';
  const delta = amountChanged(report);
  const driver = report.driver;
  const ready = status === 'ready';
  const period = (from, until) => localRange(from, until, i18n?.resolvedLanguage || i18n?.language || undefined);
  const locale = i18n?.resolvedLanguage || i18n?.language;
  const currency = new Intl.NumberFormat(locale, { style: 'currency', currency: 'USD', maximumFractionDigits: 4 });
  const exact = (n) => metric !== 'cost' ? n.toLocaleString(locale)
    : n > 0 && n < 0.0001 ? '<' + currency.format(0.0001) : currency.format(n);
  const comparison = (row) => t('usage.change_pair', { a: exact(row.previous), b: exact(row.current) });
  const list = (rows, total, head, label) => Boolean(rows?.length) && <section>
    <h4>{head} <small>{t('usage.change_shown', { n: rows.length, total })}</small></h4>
    <ul>{rows.map((row, n) => <li key={n}><span>{label(row)}</span>
      <span className="usage-change-num"><b>{signed(amountChanged(row))}</b><small>{comparison(row)}</small></span>
    </li>)}</ul>
  </section>;
  return <section className="usage-change" aria-label={t('usage.change_title')}>
    {ready ? (
      <details key={[change.from, change.until, metric].join(':')} className="usage-change-details">
        <summary>
          <span>
            <strong>{t(delta < 0 ? 'usage.change_down' : delta > 0 ? 'usage.change_up' : 'usage.change_same', {
              metric: metricName, period: t(today ? 'usage.yesterday' : 'usage.previous_period'), amount: fmt(delta)
            })}</strong>
            <small>{t('usage.change_overlap', { n: change.paired_hours, all: change.hours })}</small>
          </span>
          <span className="usage-change-toggle">{t('usage.change_evidence')}</span>
        </summary>
        <p>{t('usage.change_basis', { pair: comparison(report) })}</p>
        {driver ? <p>{t(delta < 0 ? 'usage.change_driver_down' : 'usage.change_driver_up', {
          model: driver.model, agent: agentName(driver.agent), amount: fmt(amountChanged(driver))
        })}</p> : delta !== 0 && <p>{t('usage.change_unattributed')}</p>}
        <div className="usage-change-grid">
          {driver && list(driver.accounts, driver.account_count, t('usage.by_accounts'), (r) => <>{accountName(r)}{r.provider && r.provider !== accountName(r) && <small>{r.provider}</small>}</>)}
          {driver && list(driver.sessions, driver.session_count, t('usage.by_sessions'), (r) =>
            <>{r.title || t('usage.untitled')}<small>{[basename(r.dir), r.id_hint].filter(Boolean).join(' · ')}</small></>)}
        </div>
        <p className="small muted">{t('usage.change_windows', { p: period(change.previous_from, change.previous_until), n: period(change.from, change.until), zone: offset(tz) })}</p>
        {driver && <p className="small muted">{t('usage.change_explain')}</p>}
      </details>
    ) : <p className="usage-change-empty">{unavailable}
      {status === 'partial_pricing' && <><span className="small muted">{change.coverage?.length === 2 && t('usage.change_priced', {
        a: change.coverage[0].priced, b: change.coverage[0].requests, c: change.coverage[1].priced, d: change.coverage[1].requests })}</span>
        {change.tokens?.status === 'ready' && <button type="button" className="btn" onClick={onTokens}>{t('usage.change_use_tokens')}</button>}</>}
    </p>}
  </section>;
}
