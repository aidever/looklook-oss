// 资源守护工作台（System.jsx 顶部）：LookLook 托管域 + 整机外部域统一体检、提案勾选、
// L0 影子模式/自动自愈开关、交给助理排查、处理记录与本机豁免清单。
import { AlertTriangle, Bot, CheckCircle2, ChevronDown, ChevronRight, RefreshCw, Shield, ShieldCheck, Trash2, X } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { deviceApi } from './api.js';
import { useDevices } from './devices.jsx';
import { useRouter } from './router.jsx';
import { useTranslation } from 'react-i18next';
import { errorText } from './i18n.js';
import { guardianError } from './resourceGuardian.js';
import { Button, Card, Note, Switch, useConfirm, useToast } from './ui.jsx';

function fmtBytes(n) {
  if (n == null || n < 0) return '–';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${i === 0 ? Math.round(v) : v.toFixed(v >= 100 ? 0 : 1)} ${units[i]}`;
}

function fmtTime(ms) {
  if (!ms) return '';
  return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

function levelBadge(level) {
  if (level === 'l0') return { text: '可恢复', cls: 'rg-badge rg-l0' };
  if (level === 'l1') return { text: '需确认', cls: 'rg-badge rg-l1' };
  return { text: '仅查看', cls: 'rg-badge rg-l2' };
}

export function ResourceGuardian({ onSummary }) {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const devices = useDevices();
  const devId = devices?.selected ?? null;
  const confirm = useConfirm();
  const [saving, setSaving] = useState(false);
  const toast = useToast();
  const [status, setStatus] = useState(null);
  const [snapshot, setSnapshot] = useState(null);
  const [selected, setSelected] = useState(() => new Set());
  const [scanning, setScanning] = useState(false);
  const [executing, setExecuting] = useState(false);
  const [asking, setAsking] = useState(false);
  const [error, setError] = useState(null);
  const [lastOutcome, setLastOutcome] = useState(null);
  const [showAudit, setShowAudit] = useState(false);
  const [showExempt, setShowExempt] = useState(false);

  const genRef = useRef(0);
  const activeDevRef = useRef(devId);
  activeDevRef.current = devId;

  const isCurrent = (reqGen, reqDev) => reqGen === genRef.current && reqDev === activeDevRef.current;

  const loadStatus = useCallback(
    (reqDev = activeDevRef.current, reqGen = genRef.current) => {
      return deviceApi(reqDev)
        .get('/resource/status')
        .then((d) => {
          if (!isCurrent(reqGen, reqDev)) return;
          setStatus(d);
        })
        .catch((e) => {
          if (!isCurrent(reqGen, reqDev)) return;
          setError((prev) => prev ?? { action: '加载资源状态', cause: e });
        });
    },
    []
  );

  useEffect(() => {
    genRef.current += 1;
    const reqGen = genRef.current;
    const reqDev = devId;
    setStatus(null);
    setSnapshot(null);
    setSelected(new Set());
    setLastOutcome(null);
    setError(null);
    setSaving(false);
    setScanning(false);
    setExecuting(false);
    setAsking(false);
    setShowAudit(false);
    setShowExempt(false);
    loadStatus(reqDev, reqGen);
    return () => {
      genRef.current += 1;
    };
  }, [loadStatus, devId]);

  const canSelectProposal = (p) =>
    Boolean(
      p?.action &&
        p.level !== 'l2' &&
        !p.exempted &&
        (p.action !== 'stop_external_pid' || (p.hard_facts?.proc_start_time ?? 0) > 0)
    );

  const runScan = useCallback(async ({ keepOutcome = false } = {}) => {
    const reqGen = genRef.current;
    const reqDev = activeDevRef.current;
    setScanning(true);
    setError(null);
    if (!keepOutcome) setLastOutcome(null);
    try {
      const d = await deviceApi(reqDev).post('/resource/scan', {});
      if (!isCurrent(reqGen, reqDev)) return;
      setSnapshot(d.snapshot);
      setStatus((prev) => ({ ...(prev ?? {}), config: d.config, audit: d.audit, alerts: d.snapshot?.alerts ?? [] }));
      const init = new Set();
      for (const p of d.snapshot?.proposals ?? []) {
        if (p.default_checked && canSelectProposal(p)) {
          init.add(p.id);
        }
      }
      setSelected(init);
    } catch (e) {
      if (!isCurrent(reqGen, reqDev)) return;
      setError({ action: '立即体检', cause: e });
    } finally {
      if (isCurrent(reqGen, reqDev)) setScanning(false);
    }
  }, []);

  const savePolicy = async (key, next, action, success) => {
    const reqGen = genRef.current;
    const reqDev = activeDevRef.current;
    setError(null);
    setSaving(true);
    try {
      const d = await deviceApi(reqDev).put('/resource/config', { [key]: next });
      if (!isCurrent(reqGen, reqDev)) return;
      setStatus((prev) => ({ ...(prev ?? {}), config: d.config }));
      toast(success);
    } catch (e) {
      if (!isCurrent(reqGen, reqDev)) return;
      setError({ action, cause: e });
      if (e?.status === 0 || e?.code === 'DEADLINE_EXCEEDED') await loadStatus(reqDev, reqGen);
    } finally {
      if (isCurrent(reqGen, reqDev)) setSaving(false);
    }
  };

  const askAssistant = async () => {
    const reqGen = genRef.current;
    const reqDev = activeDevRef.current;
    setAsking(true);
    setError(null);
    try {
      await deviceApi(reqDev).post('/resource/ask-assistant', {});
      if (!isCurrent(reqGen, reqDev)) return;
      toast('已将当前设备的体检结果发给助理');
      navigate('/assistant');
    } catch (e) {
      if (!isCurrent(reqGen, reqDev)) return;
      // 投递失败时复用同一次体检，不额外重扫，也不替用户勾选清理操作。
      const report = e?.params?.snapshot;
      if (report?.host && Array.isArray(report.proposals)) {
        setSnapshot(report);
        setSelected((prev) => new Set(report.proposals.filter((p) => prev.has(p.id) && canSelectProposal(p)).map((p) => p.id)));
      }
      setError({ action: '交给助理排查', cause: e });
    } finally {
      if (isCurrent(reqGen, reqDev)) setAsking(false);
    }
  };

  const addExempt = async (p) => {
    const reqGen = genRef.current;
    const reqDev = activeDevRef.current;
    setError(null);
    const patch = {};
    if (p.hard_facts?.session_id) patch.add_exempt_session = p.hard_facts.session_id;
    else if (p.hard_facts?.path || p.target?.startsWith('docker:')) patch.add_exempt_path = p.target;
    else if (p.hard_facts?.proc_name) patch.add_exempt_proc = p.hard_facts.proc_name;
    if (!Object.keys(patch).length) return;
    setSaving(true);
    try {
      const d = await deviceApi(reqDev).put('/resource/config', patch);
      if (!isCurrent(reqGen, reqDev)) return;
      setStatus((prev) => ({ ...(prev ?? {}), config: d.config }));
      setSelected((prev) => {
        const next = new Set(prev);
        next.delete(p.id);
        return next;
      });
      toast('已加入本机豁免清单，下次不再推荐');
      if (snapshot) await runScan({ keepOutcome: true });
    } catch (e) {
      if (!isCurrent(reqGen, reqDev)) return;
      setError({ action: '添加豁免', cause: e });
    } finally {
      if (isCurrent(reqGen, reqDev)) setSaving(false);
    }
  };

  const removeExempt = async (kind, val) => {
    const reqGen = genRef.current;
    const reqDev = activeDevRef.current;
    setError(null);
    const key = kind === 'session' ? 'remove_exempt_session' : kind === 'path' ? 'remove_exempt_path' : 'remove_exempt_proc';
    setSaving(true);
    try {
      const d = await deviceApi(reqDev).put('/resource/config', { [key]: val });
      if (!isCurrent(reqGen, reqDev)) return;
      setStatus((prev) => ({ ...(prev ?? {}), config: d.config }));
      toast('已移除豁免');
      if (snapshot) await runScan({ keepOutcome: true });
    } catch (e) {
      if (!isCurrent(reqGen, reqDev)) return;
      setError({ action: '移除豁免', cause: e });
    } finally {
      if (isCurrent(reqGen, reqDev)) setSaving(false);
    }
  };

  const chosenProposals = useMemo(
    () => (snapshot?.proposals ?? []).filter((p) => selected.has(p.id) && canSelectProposal(p)),
    [snapshot, selected]
  );

  const chosenBytes = useMemo(() => chosenProposals.reduce((s, p) => s + (p.reclaim_bytes || 0), 0), [chosenProposals]);

  const runExecute = async () => {
    if (!chosenProposals.length) return;
    const reqGen = genRef.current;
    const reqDev = activeDevRef.current;
    const ok = await confirm({
      title: `清理 ${chosenProposals.length} 项，预计释放 ${fmtBytes(chosenBytes)}？`,
      body: <span className="rg-review">{chosenProposals.map(p => (
        <span key={p.id}>
          <b>{p.title}</b> · {fmtBytes(p.reclaim_bytes)}
          <span className="mono small">{p.target}</span>
          <span className="muted small">{p.recovery_cost}</span>
        </span>
      ))}</span>,
      confirm: '执行清理', danger: true,
    });
    if (!ok || !isCurrent(reqGen, reqDev)) return;
    setExecuting(true);
    setError(null);
    try {
      const items = chosenProposals.map((p) => ({
        action: p.action,
        target: p.target,
        title: p.title,
        estimated_bytes: p.reclaim_bytes,
        expected_name: p.hard_facts?.proc_name ?? undefined,
        expected_start_time: p.hard_facts?.proc_start_time ?? undefined,
      }));
      const d = await deviceApi(reqDev).post('/resource/execute', { items });
      if (!isCurrent(reqGen, reqDev)) return;
      setLastOutcome(d.outcome);
      setStatus((prev) => ({ ...(prev ?? {}), audit: d.audit }));
      const results = d.outcome?.results ?? [];
      const okCount = results.filter((r) => r.ok).length;
      toast(`清理完成：成功 ${okCount}/${items.length} 项`);
      await runScan({ keepOutcome: true });
    } catch (e) {
      if (!isCurrent(reqGen, reqDev)) return;
      setError({ action: '执行清理', cause: e });
      // 远端超时时可能已部分执行，自动刷新状态核对审计流水
      loadStatus(reqDev, reqGen);
    } finally {
      if (isCurrent(reqGen, reqDev)) setExecuting(false);
    }
  };

  const cfg = status?.config;
  const host = snapshot?.host;
  const autoAsk = cfg?.auto_ask_assistant;
  const paused = autoAsk && (host?.low_memory_guard ?? status?.low_memory_guard);
  const toggleAutoL0 = () => savePolicy('auto_l0', !cfg.auto_l0, '切换自动守护', cfg.auto_l0 ? '已切换为仅记录' : '已开启自动处理');
  const alerts = snapshot?.alerts ?? status?.alerts ?? [];
  const busy = saving || scanning || executing || asking;
  const summary = error ? '状态获取失败' : paused ? '自动唤醒暂停' : alerts.length ? `${alerts.length} 条提醒` : status ? '暂无异常' : '读取中…';
  useEffect(() => { onSummary?.(summary); }, [summary, onSummary]);
  const audit = status?.audit ?? [];
  const exemptTotal = (cfg?.exempt_sessions?.length ?? 0) + (cfg?.exempt_paths?.length ?? 0) + (cfg?.exempt_procs?.length ?? 0);

  return (
    <Card id="sys-guardian" tabIndex={-1}
      title={
        <span className="rg-title">
          {alerts.length > 0 ? <AlertTriangle size={16} className="warn-text" /> : <ShieldCheck size={16} style={{ color: 'var(--ok)' }} />}
          资源守护
          <span className={`rg-mode ${cfg?.auto_l0 ? 'rg-mode-auto' : 'rg-mode-shadow'}`}>
            {!cfg ? '状态未知' : cfg.auto_l0 ? '自动处理' : '仅记录'}
          </span>
        </span>
      }
      actions={
        <div className="rg-actions">
          <Button size="sm" variant="primary" onClick={() => runScan()} disabled={busy}>
            <RefreshCw size={14} className={scanning ? 'spin' : ''} /> {scanning ? '体检中…' : '立即体检'}
          </Button>
          <Button size="sm" variant="ghost" onClick={askAssistant} disabled={busy}>
            <Bot size={14} /> {asking ? '发送中…' : '交给助理排查'}
          </Button>
        </div>
      }
    >
      <div className="rg-policy">
        <div>
          <b>LookLook 与整机体检</b>
          <div className="small muted">体检只列出建议。开启自动处理后，仅对 LookLook 管理的可逆项目自动操作，整机项目仍需确认。</div>
        </div>
        <Button size="sm" variant="secondary" onClick={toggleAutoL0} disabled={!cfg || busy}>
          <Shield size={14} /> {cfg?.auto_l0 ? '改为仅记录' : '开启自动处理'}
        </Button>
      </div>
      <div className="rg-policy">
        <div>
          <b>自动请助理排查</b>
          <div className="small muted">
            {cfg && typeof autoAsk !== 'boolean'
              ? '当前设备版本不支持此开关，请更新该设备的客户端。'
              : '开启后，当前设备会将清理记录发给助理，发现资源异常时自动请求排查，消耗 token。关闭后仍可手动排查。'}
          </div>
        </div>
        <Switch label="自动请助理排查" checked={autoAsk === true} disabled={typeof autoAsk !== 'boolean' || busy}
          onChange={(next) => savePolicy('auto_ask_assistant', next, '设置助理自动排查', next ? '已开启助理自动排查' : '已关闭助理自动排查')} />
      </div>
      {error && <Note kind="error">{guardianError(error.action, error.cause, (e) => errorText(t, e))}</Note>}

      {alerts.length > 0 ? (
        <div className="rg-alerts" role="alert">
          {alerts.map((a, i) => (
            <div key={i} className={`rg-alert rg-sev-${a.severity}`}>
              <AlertTriangle size={15} />
              <div>
                <b>{a.title}</b>
                <div className="muted small">{a.detail}</div>
              </div>
            </div>
          ))}
        </div>
      ) : (status || snapshot) && !paused && !error && (
        <p className="muted small" style={{ margin: '0 0 10px' }}>
          <CheckCircle2 size={14} style={{ verticalAlign: '-2px', color: 'var(--ok)', marginRight: 4 }} />
          暂未发现资源异常。
        </p>
      )}

      {paused && (
        <div className="rg-alert rg-sev-warn" role="status" style={{ marginBottom: 10 }}>
          <AlertTriangle size={15} />
          <div>
            <b>自动唤醒已暂停，仍可手动排查</b>
            <div className="muted small">点击「交给助理排查」，将当前设备的最新体检结果发送给助理。</div>
            {host?.mem_total > 0 && (
              <div className="small">
                可用内存 {fmtBytes(host.mem_available)} / {fmtBytes(host.mem_total)} · {host.swap_total > 0
                  ? `Swap 已用 ${fmtBytes(host.swap_used)} / ${fmtBytes(host.swap_total)}`
                  : '无可用 Swap'}
                {host.memory_stalled && ' · 检测到内存停顿'}
              </div>
            )}
            {host?.top_external_procs?.length > 0 && (
              <div className="small" style={{ overflowWrap: 'anywhere' }}>
                外部进程内存占用前列：{host.top_external_procs.slice(0, 3).map((p) => `${p.name}（PID ${p.pid}）${fmtBytes(p.mem_bytes)}`).join('、')}
              </div>
            )}
          </div>
        </div>
      )}

      {lastOutcome && (() => {
        const resList = lastOutcome.results ?? [];
        const okCount = resList.filter((r) => r.ok).length;
        const failList = resList.filter((r) => !r.ok);
        const tone = okCount === 0 ? 'rg-outcome-fail' : failList.length > 0 ? 'rg-outcome-warn' : 'rg-outcome-ok';
        return (
          <div className={`rg-outcome ${tone} small`} role="status">
            <div className="rg-outcome-head">
              <div>
                上次清理回执：成功 {okCount}/{resList.length} 项
                {lastOutcome.mem_freed_bytes > 0 && ` · 内存复测释放 ${fmtBytes(lastOutcome.mem_freed_bytes)}`}
                {lastOutcome.disk_freed_bytes > 0 && ` · 磁盘复测释放 ${fmtBytes(lastOutcome.disk_freed_bytes)}`}
                {(lastOutcome.mem_freed_bytes < 0 || lastOutcome.disk_freed_bytes < 0) && ' · 复测期间系统占用仍在波动'}
              </div>
              <button
                type="button"
                className="rg-outcome-x"
                aria-label="关闭清理回执"
                title="关闭"
                onClick={() => setLastOutcome(null)}
              >
                <X size={14} />
              </button>
            </div>
            {failList.map((r, i) => (
              <div key={i} className="muted" style={{ marginTop: 4 }}>
                未执行「{r.title || r.target}」：{r.note || '已被安全红线跳过'}
              </div>
            ))}
          </div>
        );
      })()}

      {snapshot && (
        <div className="rg-proposals">
          <div className="rg-selection small">
            <span className="muted">
              体检于 {fmtTime(snapshot.scanned_at)} · 忙碌会话 {snapshot.busy_sessions} · 闲置会话 {snapshot.idle_sessions} · 预计可释放{' '}
              <b>{fmtBytes(snapshot.total_reclaimable_bytes)}</b>
            </span>
            {chosenProposals.length > 0 && <Button size="sm" variant="ghost" disabled={busy} onClick={() => setSelected(new Set())}>清空选择</Button>}
            {chosenProposals.length > 0 && (
              <Button size="sm" variant="primary" onClick={runExecute} disabled={busy}>
                <Trash2 size={14} /> {executing ? '清理中…' : `核对并清理 ${chosenProposals.length} 项（约 ${fmtBytes(chosenBytes)}）`}
              </Button>
            )}
          </div>

          {(snapshot.proposals ?? []).length === 0 ? (
            <p className="muted small">本次体检未发现需要处理的项目。</p>
          ) : (
            <div className="rg-list">
              {['LookLook', '整机'].map(scope => {
                const rows = snapshot.proposals.filter(p => (p.domain === 'looklook') === (scope === 'LookLook'));
                if (!rows.length) return null;
                return <details key={scope} open>
                  <summary>{scope} · {rows.length} 项 <span className="muted">已选 {rows.filter(p => selected.has(p.id)).length}</span></summary>
                  {rows.map((p) => {
                    const badge = levelBadge(p.level);
                    const missingStartTime = p.action === 'stop_external_pid' && !(p.hard_facts?.proc_start_time > 0);
                    const disabled = !canSelectProposal(p);
                    const checked = selected.has(p.id);
                    return (
                      <div key={p.id} className={`rg-item ${p.exempted ? 'rg-exempted' : ''}`}>
                        <input
                          type="checkbox"
                          aria-label={`选择清理项：${p.title}`}
                          checked={checked}
                          disabled={disabled || busy}
                          onChange={() => {
                            setSelected((prev) => {
                              const next = new Set(prev);
                              if (next.has(p.id)) next.delete(p.id);
                              else next.add(p.id);
                              return next;
                            });
                          }}
                        />
                        <div className="rg-item-body">
                          <div className="rg-item-head">
                            <span className={badge.cls}>{badge.text}</span>
                            <b className="rg-item-title">{p.title}</b>
                            <span className="rg-size mono">{fmtBytes(p.reclaim_bytes)}</span>
                          </div>
                          <div className="muted small">{p.detail}</div>
                          <div className="rg-facts small">
                            <span className="muted">{p.recovery_cost}</span>
                            {p.hard_facts?.busy === true && <span className="rg-fact rg-fact-warn">使用中</span>}
                            {p.hard_facts?.git_dirty === true && <span className="rg-fact rg-fact-warn">Git 未提交</span>}
                            {p.hard_facts?.git_dirty === false && <span className="rg-fact rg-fact-ok">Git 干净</span>}
                            {p.hard_facts?.pid && <span className="rg-fact mono">PID {p.hard_facts.pid}</span>}
                            {missingStartTime && <span className="rg-fact rg-fact-warn">缺少启动指纹，请刷新或手动处理</span>}
                            {p.exempted && <span className="rg-fact">已豁免</span>}
                          </div>
                        </div>
                        {!p.exempted && p.level !== 'l2' && (p.hard_facts?.session_id || p.hard_facts?.path || p.target?.startsWith('docker:') || p.hard_facts?.proc_name) && (
                          <button type="button" className="rg-exempt-btn" disabled={busy} onClick={() => addExempt(p)} title="加入本机豁免清单，下次不再推荐">
                            豁免
                          </button>
                        )}
                      </div>
                    );
                  })}
                </details>;
              })}
            </div>
          )}
        </div>
      )}

      <div className="rg-drawers">
        <button type="button" className="rg-drawer-toggle small" aria-expanded={showAudit} onClick={() => setShowAudit((v) => !v)}>
          {showAudit ? <ChevronDown size={14} /> : <ChevronRight size={14} />} 处理记录（{audit.length}）
        </button>
        {showAudit && (
          <div className="rg-drawer-body small">
            {audit.length === 0 ? (
              <p className="muted">暂无记录。</p>
            ) : (
              audit.slice(0, 15).map((e, i) => (
                <div key={i} className="rg-audit-row">
                  <span className="mono muted">{fmtTime(e.at)}</span>
                  <span className={`rg-badge ${e.shadow ? 'rg-l0' : e.ok ? 'rg-l0' : 'rg-l2'}`}>
                    {e.shadow ? '仅记录' : e.ok ? '已执行' : '跳过'}
                  </span>
                  <span className="ellipsis">{e.title}</span>
                  <span className="muted ellipsis">{e.note}</span>
                </div>
              ))
            )}
          </div>
        )}

        <button type="button" className="rg-drawer-toggle small" aria-expanded={showExempt} onClick={() => setShowExempt((v) => !v)}>
          {showExempt ? <ChevronDown size={14} /> : <ChevronRight size={14} />} 本机豁免清单（{exemptTotal}）
        </button>
        {showExempt && (
          <div className="rg-drawer-body small">
            {exemptTotal === 0 ? (
              <p className="muted">暂无豁免项；在提案卡片点击「豁免」或直接告诉助理即可沉淀。</p>
            ) : (
              <div className="rg-tags">
                {(cfg?.exempt_sessions ?? []).map((s) => (
                  <span key={`s:${s}`} className="rg-tag">
                    会话: {s}{' '}
                    <button type="button" aria-label={`移除会话豁免 ${s}`} title="移除豁免" disabled={busy} onClick={() => removeExempt('session', s)}>
                      <X size={12} />
                    </button>
                  </span>
                ))}
                {(cfg?.exempt_paths ?? []).map((p) => (
                  <span key={`p:${p}`} className="rg-tag mono">
                    {p.startsWith('docker:') ? `Docker: ${p.slice(7)}` : `路径: ${p}`}{' '}
                    <button type="button" aria-label={`移除豁免 ${p}`} title="移除豁免" disabled={busy} onClick={() => removeExempt('path', p)}>
                      <X size={12} />
                    </button>
                  </span>
                ))}
                {(cfg?.exempt_procs ?? []).map((p) => (
                  <span key={`pr:${p}`} className="rg-tag mono">
                    进程: {p}{' '}
                    <button type="button" aria-label={`移除进程豁免 ${p}`} title="移除豁免" disabled={busy} onClick={() => removeExempt('proc', p)}>
                      <X size={12} />
                    </button>
                  </span>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
    </Card>
  );
}
