// Pure report selectors. Never cross-join independent aggregate rankings.
export function priceCoverage(row) {
  if (!row || !Number.isFinite(row.requests)) return 'unknown';
  if (row.requests === 0) return 'empty';
  if (!Number.isFinite(row.priced_requests)) return row.priced === false ? 'none' : 'unknown';
  if (row.priced_requests === 0) return 'none';
  return row.priced_requests < row.requests ? 'partial' : 'full';
}

export function hasCostValue(row) {
  if (!Number.isFinite(row?.cost)) return false;
  const coverage = priceCoverage(row);
  return coverage !== 'none' && (coverage !== 'unknown' || row.cost > 0 || row.priced === true);
}

export function metricRank(rows, metric) {
  const other = metric === 'tokens' ? 'cost' : 'tokens';
  return [...rows].sort((a, b) => {
    if (metric === 'cost') {
      const known = Number(hasCostValue(b.raw)) - Number(hasCostValue(a.raw));
      if (known) return known;
    }
    return (b.raw[metric] ?? 0) - (a.raw[metric] ?? 0)
      || (b.raw[other] ?? 0) - (a.raw[other] ?? 0)
      || a.key.localeCompare(b.key);
  });
}

export function matchesUsage(row, query) {
  const words = query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const hay = row.search.toLocaleLowerCase();
  return words.every((word) => hay.includes(word));
}

export function sessionList(data, metric) {
  if (metric === 'requests') {
    const rows = data.sessions_by_requests ?? data.sessions ?? [];
    return { rows, restricted: !data.sessions_by_requests && data.session_count > rows.length };
  }
  const tokenRows = data.sessions_by_tokens;
  const rows = metric === 'tokens' && Array.isArray(tokenRows) ? tokenRows : data.sessions ?? [];
  // On older servers an incomplete cost-ranked shortlist cannot establish the top token session.
  return { rows, restricted: metric === 'tokens' && !Array.isArray(tokenRows) && data.session_count > rows.length };
}

/** Key failures as well as successes to the exact requested window. */
export async function loadUsageWindow(key, request) {
  try {
    return { key, report: await request(), error: null };
  } catch (error) {
    return { key, report: null, error };
  }
}

export function usageWindowState(reply, key, loading) {
  if (loading || reply?.key !== key) return { pending: true, report: null, error: null };
  return { pending: false, report: reply.report, error: reply.error };
}

/** Comparison windows use one explicit UTC offset.
 * Never label a DST-crossing comparison as the same local hours. */
export function consistentUsageOffset(from, until, tz, offsetAt = (s) => -new Date(s * 1000).getTimezoneOffset()) {
  if (![from, until, tz].every(Number.isFinite) || until < from || until - from > 734 * 86400) return false;
  for (let s = from; s < until; s += 12 * 3600) if (offsetAt(s) !== tz) return false;
  return offsetAt(Math.max(from, until - 1)) === tz;
}

export const amountChanged = (row) => Number.isFinite(row.delta) ? row.delta : row.current - row.previous;

export function usageComparison(change, metric, tz) {
  if (change?.unit !== 'completed_hours' || !['cost', 'tokens'].includes(metric)) return null;
  const report = change[metric];
  if (!report) return null;
  const status = consistentUsageOffset(change.previous_from, change.until, tz) ? report.status : 'zone_shift';
  const ratio = status === 'ready' && report.previous > 0 ? amountChanged(report) / report.previous : null;
  const percent = Number.isFinite(ratio) ? Math.sign(ratio) * Math.round(Math.abs(ratio) * 100) : null;
  return { report, status, percent };
}

export function usageSpeedBars(configs) {
  const max = configs.reduce((n, r) => Number.isFinite(r.output_tps) ? Math.max(n, r.output_tps) : n, 0);
  return configs.map(row => ({
    row,
    width: max > 0 && Number.isFinite(row.output_tps) ? row.output_tps / max * 100 : 0,
  }));
}
