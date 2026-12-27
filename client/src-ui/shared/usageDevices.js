// Wire layout in usage_stats::filtered_at. Slot 25 holds a single anonymous
// event ID or [id, input, output, read, write, cost][] within one minute.
function usable(report) {
  if (!report?.ready || !Array.isArray(report.days) || !report.days.length || !Array.isArray(report.hours)
      || !Array.isArray(report.merge_rows)) return false;
  if (report.hours.length > 24 || report.days.length > 366
      || report.days.some(d => typeof d?.date !== 'string')) return false;
  const dates = new Set(report.days.map(d => d.date));
  for (const key of ['sessions', 'sessions_by_tokens', 'sessions_by_requests', 'projects', 'accounts']) {
    if (report[key] != null && (!Array.isArray(report[key]) || report[key].some(v => !v || typeof v !== 'object'))) return false;
  }
  const count = (n) => Number.isSafeInteger(n) && n >= 0;
  const cost = (v) => v == null || (Number.isFinite(v) && v >= 0);
  return report.merge_rows.every((r) => {
    if (!Array.isArray(r) || r.length < 25 || !dates.has(r[2]) || !['claude', 'codex', 'agy'].includes(r[5])
        || !Number.isSafeInteger(r[4]) || !Number.isInteger(r[3]) || r[3] < 0 || r[3] > 23 || !Number.isFinite(new Date(r[4] * 60000).getTime())
        || !r.slice(9, 14).every(count) || !r.slice(16, 24).every(count) || !cost(r[14])) return false;
    const ids = r[25];
    if (ids == null) return true;
    if (typeof ids === 'string') return ids.length > 0 && r[13] === 1;
    if (!Array.isArray(ids) || ids.length !== r[13]) return false;
    const sum = [0, 0, 0, 0];
    for (const part of ids) {
      if (!Array.isArray(part) || part.length !== 6 || typeof part[0] !== 'string' || !part[0]
          || !part.slice(1, 5).every(count) || !cost(part[5])) return false;
      for (let i = 0; i < 4; i++) sum[i] += part[i + 1];
    }
    return sum.every((n, i) => n === r[i + 9]);
  });
}

function parts(r) {
  return typeof r[25] === 'string' ? [[r[25], ...r.slice(9, 13), r[14]]] : r[25];
}

// Older scanners have minute totals only. Collapse exact mirrors with matching
// native origins, preserving multiplicity per device and keeping weak rows marked.
function legacyKey(r) {
  return JSON.stringify([r[0], r[4], r[5], r[6], ...r.slice(9, 14), r[15], r[24]]);
}

function selectEvents(sources) {
  const events = new Map(), copies = new Map();
  const legacy = sources.some(s => s.report.merge_rows.some(r => !r[25]));
  for (const source of sources) {
    const local = new Map();
    for (const r of source.report.merge_rows) {
      if (!r[25]) continue;
      if (legacy && r[0]) {
        const k = legacyKey(r);
        const count = (local.get(k) || 0) + 1;
        local.set(k, count);
        copies.set(k, Math.max(count, copies.get(k) || 0));
      }
      for (const part of parts(r)) {
        const key = r[5] + '/' + part[0];
        const old = events.get(key);
        // Claude can first write a partial streaming reply with the same ID.
        // Prefer the largest recorded output. For ties prefer a priced record.
        if (!old || part[2] > old.output || (part[2] === old.output && part[5] != null && !old.priced)) {
          events.set(key, { source, r, output: part[2], priced: part[5] != null });
        }
      }
    }
  }
  return { events, copies };
}

function uniquePart(r, source, events) {
  const keep = parts(r).filter(([id]) => {
    const k = r[5] + '/' + id;
    const owner = events.get(k);
    if (owner?.r !== r || owner.source !== source) return false;
    events.delete(k);
    return true;
  });
  if (keep.length === r[13]) return r;
  if (!keep.length) return null;
  // Turn durations belong to the whole bucket. A partial mirror cannot
  // contribute a reliable denominator, so retain only its new metered costs.
  const out = [...r];
  out.fill(0, 9, 15);
  out.fill(0, 16, 24);
  for (const part of keep) {
    for (let i = 0; i < 4; i++) out[9 + i] += part[i + 1];
    out[13]++;
    out[14] = part[5] == null || out[14] == null ? null : out[14] + part[5];
  }
  return out;
}

const blank = (fields) => ({ input:0, output:0, cache_read:0, cache_write:0, tokens:0, requests:0, cost:0, priced_requests:0, ...fields });
function row(map, key, fields) {
  if (!map.has(key)) map.set(key, blank({ group:key, ...fields }));
  return map.get(key);
}
function add(sum, r) {
  const [,,,,,,,,,input,output,read,write,n,cost,fast,timed,ms,out,modelMs,toolMs,requests,turns,mt] = r;
  sum.input += input; sum.output += output; sum.cache_read += read; sum.cache_write += write;
  sum.tokens += input + output + read + write; sum.requests += n;
  if (cost != null) { sum.cost += cost; sum.priced_requests += n; }
  if (r[26] ?? r[24]) sum.time_uncertain_requests = (sum.time_uncertain_requests || 0) + n;
  if (fast) sum.fast = (sum.fast || 0) + n;
  if (ms) {
    sum.ms = (sum.ms || 0) + ms; sum.timed = (sum.timed || 0) + timed;
    sum.output_tps = 1000 * sum.timed / sum.ms;
    sum.timed_turns = (sum.timed_turns || 0) + turns;
  }
  if (modelMs) {
    sum.modelMs = (sum.modelMs || 0) + modelMs; sum.out = (sum.out || 0) + out;
    sum.tools = (sum.tools || 0) + toolMs; sum.model_requests = (sum.model_requests || 0) + requests;
    sum.model_turns = (sum.model_turns || 0) + mt;
    sum.model_tps = 1000 * sum.out / sum.modelMs;
    sum.tool_share = sum.tools / (sum.tools + sum.modelMs);
    sum.avg_req_ms = sum.model_requests ? sum.modelMs / sum.model_requests : null;
  }
}
export function mergeUsage(sources, { date, hour, group } = {}) {
  const devices = new Map(), sessions = new Map(), projects = new Map(), accounts = new Map(), agents = new Map(), models = new Map();
  const total = blank();
  const days = new Map(), hours = new Map();
  let mirrored = 0, uncertain = 0, coarse = 0;
  const sourceStatus = [];
  // Attribution must not change when the device menu reorders or a request
  // happens to return faster. Do not let yesterday's snapshot set today's dates.
  const ordered = [...sources].sort((a, b) => Number(!!a.stale) - Number(!!b.stale)
    || (Date.parse(b.report?.scanned_at) || 0) - (Date.parse(a.report?.scanned_at) || 0)
    || a.id.localeCompare(b.id));
  const valid = ordered.filter(s => usable(s.report));
  const dates = valid[0]?.report.days.map(d => d.date) ?? [];
  const ready = valid.filter(s => dates.join() === s.report.days.map(d => d.date).join());
  const { events, copies } = selectEvents(ready);
  const last = date || dates.at(-1);
  for (const d of dates) if (!date || date === d) days.set(d, blank({date:d, agents:{}}));
  for (let h=0; h < (date && date !== dates.at(-1) ? 24 : Math.max(0,...ready.map(s => s.report.hours.length))); h++)
    hours.set(h, blank({hour:h, agents:{}}));
  for (const source of ordered) {
    const {id, name, report} = source;
    const ok = ready.includes(source);
    sourceStatus.push({id,name,ok,loading:source.loading,stale:source.stale,at:report?.scanned_at,pricing:report?.pricing?.fetched_at});
    if (!ok) continue;
    const device = row(devices, 'd'+id, {name,id});
    const meta = new Map([...(report.sessions || []),...(report.sessions_by_tokens || []),...(report.sessions_by_requests || [])].map(s=>[s.sid,s]));
    const dirs = new Map((report.projects || []).map(p=>[p.group,p.dir]));
    const acct = new Map((report.accounts || []).map(a=>[a.group,a]));
    const local = new Map();
    if (copies.size) for (const r of report.merge_rows) {
      if (r[0] && r[25]) {
        const k = legacyKey(r);
        local.set(k, (local.get(k) || 0) + 1);
      }
    }
    for (let r of report.merge_rows) {
      const [origin,sid,d,h,minute,agent,model,a,p,,,,,n] = r;
      if ((date && d !== date) || (hour != null && (h !== hour || d !== last))) continue;
      const keys = ['d'+id,'a'+agent,'m'+JSON.stringify([agent,model]),'p'+JSON.stringify([id,p]),'c'+JSON.stringify([id,a])];
      if (r[25]) {
        r = uniquePart(r, source, events);
        mirrored += n - (r?.[13] ?? 0);
        if (!r) continue;
      } else if (origin) {
        const k = legacyKey(r);
        const occurrence = (local.get(k) || 0) + 1;
        local.set(k, occurrence);
        if (occurrence <= (copies.get(k) || 0)) { mirrored += n; continue; }
        copies.set(k, occurrence);
      }
      if (group && !keys.includes(group)) continue;
      if (!r[25]) uncertain += r[13];
      if (r[26] ?? r[24]) coarse += r[13];
      const account = acct.get(a);
      const dir = dirs.get(p);
      const label = name+' · '+(account?.name || agent);
      const project = row(projects,keys[3],{dir:name+' · '+(dir || '—'),unique:new Set()});
      const tool = row(agents,keys[1],{agent,unique:new Set()});
      const config = row(accounts,keys[4],{agent,name:label,kind:account?.kind,account:keys[4]});
      const m = row(models,keys[2],{agent,model,configs:new Map()});
      const key = JSON.stringify([id,sid]);
      const session = row(sessions,key,{id:key,agent,model,title:name+' · '+(meta.get(sid)?.title || model),dir});
      if (!session.minute || minute >= session.minute) {
        session.minute = minute; session.last = new Date(minute*60000).toISOString(); session.model = model;
      }
      for (const x of [project,tool]) { x.unique.add(key); x.sessions = x.unique.size; }
      for (const x of [device,project,tool,config,m,session,total]) add(x,r);
      if (r[17] || r[19]) {
        const speed = row(m.configs,keys[4],{name:label,kind:account?.kind,last_minute:0});
        speed.last_minute = Math.max(speed.last_minute,minute); add(speed,r);
      }
      for (const b of [days.get(d),d === last && hours.get(h)]) if (b) {
        add(b,r); add(b.agents[agent] ??= blank(),r);
      }
    }
  }
  const values = m => [...m.values()];
  for (const m of models.values()) m.configs = values(m.configs);
  for (const x of [...projects.values(),...agents.values()]) delete x.unique;
  return {ready:devices.size>0,sourceStatus,mirrored,uncertain,coarse_time_requests:coarse,total,
    days:values(days),hours:values(hours),models:values(models),accounts:values(accounts),projects:values(projects),
    agents:values(agents),devices:values(devices),session_count:sessions.size,sessions:values(sessions),
    sessions_by_requests:values(sessions),sessions_by_tokens:values(sessions)};
}
