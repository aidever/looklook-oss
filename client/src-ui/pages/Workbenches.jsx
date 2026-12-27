// LookLook 多 Agent 编排工作台（完整目标版本）：
// - 严格继承 styles.css 亮色设计系统（--bg/--panel/--brand）
// - 桌面端 >=900px：左工作台与 DAG 节点轨 + 右详情/审批面板
// - 移动端 <900px：单栏纵向时间线 + 底部抽屉，热区 >=44px，零横向滚动
import { touchUi, useLayer } from '../shared/layers.js';
import {
  AlertTriangle,
  CheckCircle2,
  Clock,
  GitBranch,
  FolderOpen,
  Layers,
  Link2,
  Play,
  RefreshCw,
  ShieldCheck,
  XCircle,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { localApi } from '../shared/api.js';
import { showManualCopy } from '../shared/chatCopy.js';
import { FolderPicker } from './Terminals.jsx';
import { Button } from '../shared/ui.jsx';
import { workbenchApi } from '../shared/workbenches.js';

const STATE_LABEL = {
  pending: '等待上游',
  ready: '就绪',
  dispatching: '派发中',
  running: '运行中',
  waiting_approval: '待审批',
  reattaching: '重连终端',
  needs_reconcile: '需人工对账',
  succeeded: '已完成',
  failed: '失败',
  cancelled: '已取消',
  skipped: '已跳过',
};

const TERMINAL_STATES = new Set(['succeeded', 'failed', 'cancelled']);

function formatTs(ms) {
  if (!ms || !Number.isFinite(Number(ms))) return '';
  try {
    return new Date(Number(ms)).toLocaleString('zh-CN', {
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
      hour12: false,
    });
  } catch {
    return '';
  }
}

function formatDuration(startMs, endMs) {
  if (!startMs) return '';
  const end = endMs || Date.now();
  const sec = Math.max(0, Math.round((Number(end) - Number(startMs)) / 1000));
  if (sec < 60) return `${sec}s`;
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${m}m ${s}s`;
}

function formatApprovalDetail(ap) {
  const p = ap?.payload;
  if (!p || typeof p !== 'object') return '';
  if (p.prompt) return String(p.prompt);
  if (ap.kind === 'pre_tool') {
    const tool = p.tool || p.name || p.kind || '工具调用';
    const cmd = p.command || p.input?.command || p.input?.path || p.description || '';
    return cmd ? `${tool}: ${String(cmd).slice(0, 240)}` : `请求执行 ${tool}`;
  }
  return JSON.stringify(p).slice(0, 240);
}

function StateBadge({ state }) {
  const cls =
    state === 'succeeded'
      ? 'wb-pill wb-pill-ok'
      : state === 'waiting_approval' || state === 'needs_reconcile'
        ? 'wb-pill wb-pill-warn'
        : state === 'failed' || state === 'cancelled'
          ? 'wb-pill wb-pill-danger'
          : state === 'running' || state === 'dispatching' || state === 'reattaching'
            ? 'wb-pill wb-pill-brand'
            : 'wb-pill';
  return <span className={cls}>{STATE_LABEL[state] || state}</span>;
}

export default function Workbenches() {
  const { t } = useTranslation();
  const [workbenches, setWorkbenches] = useState([]);
  const [loaded, setLoaded] = useState('loading');
  const [runs, setRuns] = useState([]);
  const [selectedPkgId, setSelectedPkgId] = useState('multi-agent-adversarial-review');
  const [selectedRunId, setSelectedRunId] = useState(null);
  const [selectedNodeId, setSelectedNodeId] = useState(null);
  const [projectDir, setProjectDir] = useState('');
  const [browse, setBrowse] = useState(false);
  const [inputValues, setInputValues] = useState({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const [sseDisconnected, setSseDisconnected] = useState(false);
  const [toast, setToast] = useState(null);
  const loadSeqRef = useRef(0);
  const sheetCloseRef = useRef(null);

  useEffect(() => {
    if (!toast) return undefined;
    const timer = setTimeout(() => setToast(null), 2500);
    return () => clearTimeout(timer);
  }, [toast]);

  const loadAll = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    setLoaded(prev => prev === 'ready' ? prev : 'loading');
    try {
      const [wbRes, runRes] = await Promise.all([workbenchApi.list(), workbenchApi.listRuns(20)]);
      if (seq !== loadSeqRef.current) return;
      if (!Array.isArray(wbRes?.workbenches) || !Array.isArray(runRes?.runs)) throw new Error();
      const wbs = wbRes.workbenches;
      setWorkbenches(wbs);
      setSelectedPkgId((prev) => (wbs.some((w) => w.id === prev) ? prev : wbs[0]?.id || prev));
      setRuns(runRes.runs);
      setSelectedRunId(prev => runRes.runs.some(r => r.id === prev) ? prev : runRes.runs[0]?.id ?? null);
      setError(null);
      setLoaded('ready');
    } catch (e) {
      if (seq !== loadSeqRef.current) return;
      setBrowse(false);
      setSelectedNodeId(null);
      setLoaded(e.status === 404 ? 'unavailable' : 'failed');
    }
  }, []);

  useEffect(() => {
    loadAll();
  }, [loadAll]);

  const currentPkg = useMemo(
    () => workbenches.find((w) => w.id === selectedPkgId) || workbenches[0] || null,
    [workbenches, selectedPkgId]
  );

  useEffect(() => {
    setInputValues({});
  }, [currentPkg?.id]);

  const currentRun = useMemo(
    () => runs.find((r) => r.id === selectedRunId) || null,
    [runs, selectedRunId]
  );

  const isTerminalRun = Boolean(currentRun && TERMINAL_STATES.has(currentRun.state));

  // 订阅当前选中运行的 SSE 实时事件流；终态自动关闭，断线时提示用户（UI-04）
  useEffect(() => {
    if (loaded !== 'ready' || !selectedRunId || isTerminalRun) {
      setSseDisconnected(false);
      return undefined;
    }
    const es = new EventSource(`/api/workflows/runs/${encodeURIComponent(selectedRunId)}/stream`);
    const onSnap = (ev) => {
      setSseDisconnected(false);
      try {
        const snap = JSON.parse(ev.data);
        setRuns((prev) => {
          const idx = prev.findIndex((r) => r.id === snap.id);
          if (idx < 0) return [snap, ...prev];
          const copy = [...prev];
          copy[idx] = snap;
          return copy;
        });
        if (['succeeded', 'failed', 'cancelled'].includes(snap.state)) {
          es.close();
        }
      } catch {
        // 忽略非法 JSON
      }
    };
    const onErr = () => {
      setSseDisconnected(true);
    };
    es.addEventListener('snapshot', onSnap);
    es.onerror = onErr;
    return () => {
      es.removeEventListener('snapshot', onSnap);
      es.onerror = null;
      es.close();
    };
  }, [loaded, selectedRunId, isTerminalRun]);

  // UI-09 / R2-UI-10：支持按 Escape 关闭节点详情抽屉并将焦点移入关闭按钮
  useEffect(() => {
    if (!selectedNodeId) return undefined;
    sheetCloseRef.current?.focus();
    const onKeyDown = (e) => {
      if (e.key === 'Escape') setSelectedNodeId(null);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [selectedNodeId]);

  const pendingApprovals = useMemo(
    () => (isTerminalRun ? [] : (currentRun?.pending_approvals || []).filter((a) => !a.decision)),
    [currentRun, isTerminalRun]
  );

  // R2-UI-06：按 node_id 解析最新 attempt，重试生成新 row id 时详情抽屉不关闭
  const selectedNode = useMemo(() => {
    if (!selectedNodeId || !currentRun?.nodes?.length) return null;
    const matches = currentRun.nodes.filter((n) => n.node_id === selectedNodeId);
    if (!matches.length) return null;
    return matches.reduce((best, cur) => (cur.attempt_id > best.attempt_id ? cur : best), matches[0]);
  }, [currentRun, selectedNodeId]);
  useLayer(Boolean(selectedNode) && touchUi, () => setSelectedNodeId(null));

  const handleStartRun = async (e) => {
    e.preventDefault();
    if (!currentPkg || !projectDir || busy) return;
    const inputs = {};
    for (const inp of currentPkg.manifest?.inputs || []) {
      const raw = inputValues[inp.key] ?? inp.default ?? '';
      const val = typeof raw === 'string' ? raw.trim() : raw;
      if (inp.required && (val === '' || val === null || val === undefined)) {
        setError(`请填写必填参数：${inp.label || inp.key}`);
        return;
      }
      inputs[inp.key] = val;
    }
    setBusy(true);
    setError(null);
    try {
      const created = await workbenchApi.createRun({
        package_id: currentPkg.id,
        project_dir: projectDir,
        inputs,
      });
      setRuns((prev) => [created, ...prev]);
      setSelectedRunId(created.id);
    } catch (err) {
      setError(err.message || '启动工作流失败');
    } finally {
      setBusy(false);
    }
  };

  const handleApproval = async (approvalId, decision) => {
    if (!currentRun) return;
    setBusy(true);
    setError(null);
    try {
      const updated = await workbenchApi.approve(currentRun.id, { approval_id: approvalId, decision });
      setRuns((prev) => prev.map((r) => (r.id === updated.id ? updated : r)));
    } catch (err) {
      setError(err.message || '审批提交失败');
    } finally {
      setBusy(false);
    }
  };

  const handleReconcile = async (nodeId, action) => {
    if (!currentRun) return;
    setBusy(true);
    setError(null);
    try {
      const updated = await workbenchApi.reconcileNode(currentRun.id, nodeId, action);
      setRuns((prev) => prev.map((r) => (r.id === updated.id ? updated : r)));
    } catch (err) {
      setError(err.message || '节点对账失败');
    } finally {
      setBusy(false);
    }
  };

  const handleCompleteManual = async (nodeId, ok) => {
    if (!currentRun) return;
    setBusy(true);
    setError(null);
    try {
      const updated = await workbenchApi.completeNode(currentRun.id, nodeId, { ok });
      setRuns((prev) => prev.map((r) => (r.id === updated.id ? updated : r)));
      setToast(ok ? '已标记人工接管节点完成' : '已标记人工接管节点失败');
    } catch (err) {
      setError(err.message || '提交人工接管结果失败');
    } finally {
      setBusy(false);
    }
  };

  const handleCancelRun = async () => {
    if (!currentRun) return;
    setBusy(true);
    setError(null);
    try {
      const updated = await workbenchApi.cancel(currentRun.id);
      setRuns((prev) => prev.map((r) => (r.id === updated.id ? updated : r)));
    } catch (err) {
      setError(err.message || '取消运行失败');
    } finally {
      setBusy(false);
    }
  };

  const handleCopyShareLink = async () => {
    if (!currentRun?.share_token) return;
    const url = `${window.location.origin}/s/run/${encodeURIComponent(currentRun.share_token)}`;
    try {
      await navigator.clipboard.writeText(url);
      setToast('已复制只读围观链接');
    } catch {
      showManualCopy(url);
    }
  };

  return (
    <div className="wb-page">
      <header className="wb-head">
        <div className="wb-head-title">
          <Layers size={18} aria-hidden="true" />
          <h1>多 Agent 编排工作台</h1>
        </div>
        <Button variant="plain" disabled={loaded === 'loading'} onClick={loadAll} aria-label="刷新工作台">
          <RefreshCw size={15} aria-hidden="true" />
          <span>刷新</span>
        </Button>
      </header>

      {loaded !== 'ready' ? (
        <div className="wb-panel" role={loaded === 'failed' ? 'alert' : 'status'}>
          {t(loaded === 'loading' ? 'common.loading' : loaded === 'unavailable' ? 'workbench.unavailable' : 'workbench.failed')}
        </div>
      ) : <>
      {toast && (
        <button type="button" className="wb-toast" role="status" onClick={() => setToast(null)}>
          {toast}
        </button>
      )}

      {error && (
        <div className="wb-alert wb-alert-danger" role="alert">
          <div className="wb-alert-body">
            <AlertTriangle size={16} aria-hidden="true" />
            <span>{error}</span>
          </div>
          <button
            type="button"
            className="wb-alert-close"
            aria-label="关闭错误提示"
            onClick={() => setError(null)}
          >
            ×
          </button>
        </div>
      )}

      {sseDisconnected && (
        <div className="wb-alert wb-alert-warn" role="status">
          <div className="wb-alert-body">
            <AlertTriangle size={16} aria-hidden="true" />
            <span>实时事件流已断开，正在等待重连或点击右上角刷新同步最新状态。</span>
          </div>
          <button
            type="button"
            className="wb-alert-close"
            aria-label="关闭重连提示"
            onClick={() => setSseDisconnected(false)}
          >
            ×
          </button>
        </div>
      )}

      <section className="wb-strip" aria-label="可用工作台">
        {workbenches.map((wb) => (
          <button
            key={wb.id}
            type="button"
            aria-pressed={currentPkg?.id === wb.id}
            className={`wb-card ${currentPkg?.id === wb.id ? 'active' : ''}`}
            onClick={() => {
              setSelectedPkgId(wb.id);
              setInputValues({});
            }}
          >
            <div className="wb-card-top">
              <strong className="wb-card-name">{wb.manifest?.name || wb.id}</strong>
              <span className="wb-pill wb-pill-ok">{wb.source === 'builtin' ? '内置' : wb.status}</span>
            </div>
            <p className="wb-card-desc">{wb.manifest?.description || ''}</p>
          </button>
        ))}
      </section>

      <div className="wb-grid">
        <section className="wb-panel">
          <h2 className="wb-sec-title">发起编排运行</h2>
          {currentPkg && (
            <form className="wb-form" onSubmit={handleStartRun}>
              <div className="wb-field">
                <span>目标工作区</span>
                <Button variant="secondary" icon={FolderOpen} className="wb-directory" disabled={busy} onClick={() => setBrowse(true)}>
                  <span>{projectDir || '选择文件夹'}</span>
                  {projectDir && <small>更换</small>}
                </Button>
              </div>
              {(currentPkg.manifest?.inputs || []).map((inp) => (
                <label className="wb-field" key={inp.key}>
                  <span>{inp.label}</span>
                  <input
                    type="text"
                    required={Boolean(inp.required)}
                    value={inputValues[inp.key] ?? inp.default ?? ''}
                    onChange={(e) => setInputValues((p) => ({ ...p, [inp.key]: e.target.value }))}
                    placeholder={String(inp.default ?? '')}
                  />
                </label>
              ))}
              <Button type="submit" disabled={busy || !projectDir}>
                <Play size={15} aria-hidden="true" />
                <span>启动 {currentPkg.manifest?.name || currentPkg.id}</span>
              </Button>
            </form>
          )}

          {/* 工作流请求使用默认宿主，目录选择也固定在同一台电脑。 */}
          {browse && <FolderPicker open existingOnly client={localApi} initial={projectDir} title="选择工作台所在电脑的文件夹"
            onClose={() => setBrowse(false)} onPick={setProjectDir} />}

          <h2 className="wb-sec-title wb-mt">最近运行</h2>
          <div className="wb-run-list">
            {runs.length === 0 && <p className="wb-muted">{t('workbench.empty')}</p>}
            {runs.map((r) => (
              <button
                key={r.id}
                type="button"
                aria-pressed={currentRun?.id === r.id}
                className={`wb-run-item ${currentRun?.id === r.id ? 'active' : ''}`}
                onClick={() => {
                  setSelectedRunId(r.id);
                  setSelectedNodeId(null);
                }}
              >
                <div className="wb-run-row">
                  <span className="wb-run-id">{r.package_id}</span>
                  <StateBadge state={r.state} />
                </div>
                <span className="wb-muted wb-small">
                  {r.project_dir}
                  {r.created_at ? ` · ${formatTs(r.created_at)}` : ''}
                </span>
              </button>
            ))}
          </div>
        </section>

        <section className="wb-panel wb-detail">
          {!currentRun ? (
            <div className="wb-empty">{currentPkg || runs.length ? '选择或发起一次工作流运行以查看 DAG 节点与审批进度。' : t('workbench.none')}</div>
          ) : (
            <>
              <div className="wb-detail-head">
                <div>
                  <h2 className="wb-sec-title">{currentRun.package_id}</h2>
                  <p className="wb-muted wb-small">
                    <GitBranch size={13} aria-hidden="true" /> {currentRun.project_dir} · 锁定哈希{' '}
                    <code>{String(currentRun.package_sha256 || '').slice(0, 10)}</code>
                    {currentRun.created_at ? ` · 启动 ${formatTs(currentRun.created_at)}` : ''}
                    {currentRun.created_at ? ` · 耗时 ${formatDuration(currentRun.created_at, currentRun.finished_at)}` : ''}
                  </p>
                </div>
                <div className="wb-approval-actions">
                  {currentRun.share_token && (
                    <Button variant="plain" onClick={handleCopyShareLink}>
                      <Link2 size={15} aria-hidden="true" />
                      <span>复制围观链接</span>
                    </Button>
                  )}
                  {!isTerminalRun && (
                    <Button variant="plain" disabled={busy} onClick={handleCancelRun}>
                      <XCircle size={15} aria-hidden="true" />
                      <span>取消运行</span>
                    </Button>
                  )}
                  <StateBadge state={currentRun.state} />
                </div>
              </div>

              {pendingApprovals.map((ap) => (
                <div className="wb-approval-bar" key={ap.id}>
                  <div className="wb-approval-info">
                    <ShieldCheck size={16} aria-hidden="true" />
                    <div>
                      <strong>{ap.payload?.title || (ap.kind === 'pre_tool' ? '工具调用前审批' : '等待人工审批')}</strong>
                      <p className="wb-muted wb-small">{formatApprovalDetail(ap)}</p>
                    </div>
                  </div>
                  <div className="wb-approval-actions">
                    <Button disabled={busy} onClick={() => handleApproval(ap.id, 'approved')}>
                      <CheckCircle2 size={15} aria-hidden="true" />
                      <span>批准</span>
                    </Button>
                    <Button variant="plain" disabled={busy} onClick={() => handleApproval(ap.id, 'rejected')}>
                      <XCircle size={15} aria-hidden="true" />
                      <span>拒绝</span>
                    </Button>
                  </div>
                </div>
              ))}

              <ol className="wb-timeline">
                {(currentRun.nodes || []).map((n) => (
                  <li key={n.id} className={`wb-node ${selectedNode?.id === n.id ? 'active' : ''}`}>
                    <button
                      type="button"
                      aria-expanded={selectedNode?.id === n.id}
                      className="wb-node-btn"
                      onClick={() => setSelectedNodeId(n.node_id)}
                    >
                      <div className="wb-node-top">
                        <strong>{n.node_id}</strong>
                        <StateBadge state={n.state} />
                      </div>
                      <div className="wb-node-meta">
                        <span>
                          <Clock size={12} aria-hidden="true" /> {n.driver_kind} · 第 {n.attempt_id} 次尝试
                          {n.started_at ? ` · ${formatDuration(n.started_at, n.finished_at)}` : ''}
                        </span>
                        {n.worktree_path && <code>{n.worktree_path}</code>}
                      </div>
                    </button>
                    {n.driver_kind === 'termd_pty' &&
                      (n.state === 'running' || n.state === 'reattaching') &&
                      !isTerminalRun && (
                        <div className="wb-reconcile-bar">
                          <span className="wb-small">交互式终端节点运行中，人工接管完成后请确认结果：</span>
                          <div className="wb-approval-actions">
                            <Button disabled={busy} onClick={() => handleCompleteManual(n.node_id, true)}>
                              完成人工接管
                            </Button>
                            <Button variant="plain" disabled={busy} onClick={() => handleCompleteManual(n.node_id, false)}>
                              标为失败
                            </Button>
                          </div>
                        </div>
                      )}
                    {n.state === 'needs_reconcile' && (
                      <div className="wb-reconcile-bar">
                        <span className="wb-small">{n.error_message || '进程重启于派发临界点，请人工对账'}</span>
                        <div className="wb-approval-actions">
                          <Button disabled={busy} onClick={() => handleReconcile(n.node_id, 'retry')}>
                            重试
                          </Button>
                          <Button variant="plain" disabled={busy} onClick={() => handleReconcile(n.node_id, 'mark_failed')}>
                            标为失败
                          </Button>
                        </div>
                      </div>
                    )}
                  </li>
                ))}
              </ol>

              {selectedNode && (
                <>
                  <div
                    className="wb-sheet-backdrop"
                    aria-hidden="true"
                    onClick={() => setSelectedNodeId(null)}
                  />
                  <div className="wb-sheet" role="dialog" aria-modal="true" aria-label="节点详情">
                    <div className="wb-sheet-head">
                      <strong>节点详情：{selectedNode.node_id}</strong>
                      <button
                        ref={sheetCloseRef}
                        type="button"
                        className="wb-sheet-close"
                        onClick={() => setSelectedNodeId(null)}
                      >
                        关闭
                      </button>
                    </div>
                    <pre className="wb-pre">
                      {JSON.stringify(
                        {
                          driver: selectedNode.driver_kind,
                          state: selectedNode.state,
                          attempt_id: selectedNode.attempt_id,
                          remote_run_id: selectedNode.remote_run_id,
                          started_at: selectedNode.started_at,
                          finished_at: selectedNode.finished_at,
                          output: selectedNode.output,
                          error_code: selectedNode.error_code,
                          error: selectedNode.error_message,
                        },
                        null,
                        2
                      )}
                    </pre>
                  </div>
                </>
              )}
            </>
          )}
        </section>
      </div>
      </>}
    </div>
  );
}

/** `/s/run/:token` 公开只读围观视图（脱敏 DTO，不含写操作与宿主路径，终态或 403/404 自动停止轮询）。 */
export function RunShareView({ token }) {
  const [run, setRun] = useState(null);
  const [error, setError] = useState(null);
  const [stopped, setStopped] = useState(false);

  const refresh = useCallback(async () => {
    try {
      const data = await workbenchApi.getPublicRun(token);
      const next = data.run || null;
      setRun(next);
      setError(null);
      if (next && TERMINAL_STATES.has(next.state)) {
        setStopped(true);
      }
    } catch (e) {
      setError(e.message || '未找到该运行围观链接');
      if (e.status === 403 || e.status === 404) {
        setStopped(true);
      }
    }
  }, [token]);

  useEffect(() => {
    setStopped(false);
    refresh();
  }, [refresh]);

  useEffect(() => {
    if (stopped) return undefined;
    const timer = setInterval(refresh, 5000);
    return () => clearInterval(timer);
  }, [refresh, stopped]);

  const waitingApprovals = useMemo(
    () => (run?.pending_approvals || []).filter((a) => !a.decision),
    [run]
  );

  return (
    <div className="wb-page">
      <header className="wb-head">
        <div className="wb-head-title">
          <Layers size={18} aria-hidden="true" />
          <h1>工作流只读围观</h1>
        </div>
        <Button variant="plain" onClick={refresh} aria-label="刷新围观状态">
          <RefreshCw size={15} aria-hidden="true" />
          <span>刷新</span>
        </Button>
      </header>
      {error && (
        <div className="wb-alert wb-alert-danger" role="alert">
          <div className="wb-alert-body">
            <AlertTriangle size={16} aria-hidden="true" />
            <span>{error}</span>
          </div>
        </div>
      )}
      {run && (
        <section className="wb-panel">
          <div className="wb-detail-head">
            <div>
              <h2 className="wb-sec-title">{run.package_id}</h2>
              <p className="wb-muted wb-small">
                只读围观 · 锁定哈希 <code>{String(run.package_sha256 || '').slice(0, 10)}</code>
                {run.created_at ? ` · 启动 ${formatTs(run.created_at)}` : ''}
                {run.created_at ? ` · 耗时 ${formatDuration(run.created_at, run.finished_at)}` : ''}
              </p>
            </div>
            <StateBadge state={run.state} />
          </div>
          {waitingApprovals.length > 0 && !TERMINAL_STATES.has(run.state) && (
            <div className="wb-approval-bar" role="status">
              <div className="wb-approval-info">
                <ShieldCheck size={16} aria-hidden="true" />
                <div>
                  <strong>当前有 {waitingApprovals.length} 项待审批（只读围观无法操作）</strong>
                  <p className="wb-muted wb-small">
                    {waitingApprovals.map((a) => a.title || a.kind).join('、')}
                  </p>
                </div>
              </div>
            </div>
          )}
          <ol className="wb-timeline">
            {(run.nodes || []).map((n) => (
              <li key={n.id} className="wb-node">
                <div className="wb-node-btn">
                  <div className="wb-node-top">
                    <strong>{n.node_id}</strong>
                    <StateBadge state={n.state} />
                  </div>
                  <div className="wb-node-meta">
                    <span>
                      <Clock size={12} aria-hidden="true" /> {n.driver_kind} · 第 {n.attempt_id} 次尝试
                      {n.started_at ? ` · ${formatDuration(n.started_at, n.finished_at)}` : ''}
                    </span>
                    {n.error_code && <code>{n.error_code}</code>}
                  </div>
                </div>
              </li>
            ))}
          </ol>
        </section>
      )}
    </div>
  );
}
