// 团队共享助理视图、项目记忆标签页与项目置顶快捷技能条（Wave 2B；Wave 3 直接把 ProjectMemoryTab / ProjectSkillsBar 挂进 Project.jsx）
import Select from '../shared/Select.jsx';
import { AlertTriangle, BookOpen, Check, Folder, MessageSquare, Pencil, Pin, Plus, RefreshCw, Sparkles, Trash2, Undo2, Users, X } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceApi, rememberTerminals } from '../shared/api.js';
import { useAssistantDevice } from '../shared/assistantDevice.jsx';
import ErrorBoundary from '../shared/ErrorBoundary.jsx';
import { errorText } from '../shared/i18n.js';
import Markdown from '../shared/Markdown.jsx';
import { can, memberName, useMe } from '../shared/me.jsx';
import { baseName, useSessions } from '../shared/sessions.jsx';
import { relativeTime } from '../shared/time.js';
import { Button, Skeleton, useConfirm, useToast } from '../shared/ui.jsx';
import MemoryTab from './AssistantMemory.jsx';
import ChatView from './ChatView.jsx';
import './TeamAssistant.css';

/**
 * 协作者的提问框（团队助理只读）：协作者只能问、不能动手，问题不进全权的共享大脑，
 * 后端开一次性的只读会话回答（`POST /assistant/shared/threads/{id}/send` → `viewer_qa`），这里列出自己在这个线程问过的。
 */
function ViewerAsk({ dev, threadId }) {
  const { t } = useTranslation();
  const toast = useToast();
  const me = useMe();
  const [qa, setQa] = useState([]);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let alive = true;
    deviceApi(dev)
      .get(`/assistant/shared/threads/${encodeURIComponent(threadId)}`)
      .then((r) => alive && setQa(r.viewer_qa ?? []), () => {});
    return () => {
      alive = false;
    };
  }, [dev, threadId]);
  const mine = qa.filter((x) => x.by === me?.member?.id);
  const ask = async (ev) => {
    ev.preventDefault();
    const q = text.trim();
    if (!q || busy) return;
    setBusy(true);
    try {
      const r = await deviceApi(dev).post(`/assistant/shared/threads/${encodeURIComponent(threadId)}/send`, { text: q });
      if (r.viewer_qa) setQa((v) => [...v, r.viewer_qa]);
      setText('');
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="ta-viewer-ask">
      {mine.length > 0 && (
        <div className="ta-viewer-qa">
          {mine.slice(-5).map((x) => (
            <div key={x.at} className="ta-viewer-qa-item">
              <div className="ta-viewer-q">{x.q}</div>
              <div className="ta-viewer-a">
                <Markdown text={x.a} />
              </div>
            </div>
          ))}
        </div>
      )}
      <p className="ta-viewer-hint">{t('team_assistant.viewer_hint')}</p>
      <form className="ta-viewer-form" onSubmit={ask}>
        <textarea value={text} onChange={(e) => setText(e.target.value)} placeholder={t('team_assistant.viewer_placeholder')} rows={2} disabled={busy} />
        <Button type="submit" disabled={busy || !text.trim()}>
          {busy ? t('team_assistant.viewer_asking') : t('team_assistant.viewer_ask')}
        </Button>
      </form>
    </div>
  );
}

const POLL_MS = 5000;

function stripFrontmatter(text) {
  const s = String(text || '');
  const m = /^---\r?\n[\s\S]*?\r?\n---[^\n]*\n?/.exec(s);
  return m ? s.slice(m[0].length).trim() : s.trim();
}

function simpleLineDiff(before, after) {
  const a = stripFrontmatter(before || '').split('\n').filter((l) => l.trim());
  const b = stripFrontmatter(after || '').split('\n').filter((l) => l.trim());
  const left = new Map();
  for (const l of b) left.set(l, (left.get(l) || 0) + 1);
  const del = [];
  for (const l of a) {
    if (left.get(l)) left.set(l, left.get(l) - 1);
    else del.push(['del', l]);
  }
  const keep = new Map();
  for (const l of a) keep.set(l, (keep.get(l) || 0) + 1);
  const add = [];
  for (const l of b) {
    if (keep.get(l)) keep.set(l, keep.get(l) - 1);
    else add.push(['add', l]);
  }
  return [...del, ...add];
}

function ago(t, at) {
  return relativeTime(t, Math.min(Number(at) || 0, Date.now() - 1000) || 0);
}

/**
 * 团队共享助理视图：左侧线程列表（按项目/话题新建、飞书线程标识）+ 中间共享对话（ChatView，每轮附说话人身份）
 * + 右侧团队共享记忆与待确认审核抽屉（管理员或项目负责人可批准 / 拒绝 / 撤销）。
 */
export function TeamAssistantView({ active = true, engine = 'claude', touch = false, switcher = null, onPendingChange }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const me = useMe();
  const viewer = me?.role === 'viewer';
  const { selected: dev } = useAssistantDevice();
  const { list: sessions } = useSessions();
  const [data, setData] = useState(null);
  const [activeId, setActiveId] = useState(null);
  const [activeBrain, setActiveBrain] = useState(null);
  const [creating, setCreating] = useState(false);
  const [newTitle, setNewTitle] = useState('');
  const [newProject, setNewProject] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [memOpen, setMemOpen] = useState(false);

  const projects = useMemo(() => {
    const seen = new Set();
    const out = [];
    for (const s of sessions || []) {
      const p = s.workdir?.trim();
      if (p && !seen.has(p)) {
        seen.add(p);
        out.push(p);
      }
    }
    return out;
  }, [sessions]);

  const threadRequest = useRef(null);
  const loadThreads = useCallback(() => {
    threadRequest.current?.abort();
    const ctrl = new AbortController();
    threadRequest.current = ctrl;
    deviceApi(dev)
      .get('/assistant/shared/threads', { signal: ctrl.signal })
      .then(
        (d) => {
          if (ctrl.signal.aborted) return;
          setData(d);
          onPendingChange?.(d.pending_count || 0);
          if (dev && d.threads?.length) {
            rememberTerminals(
              dev,
              d.threads.map((x) => x.brain_session_id).filter(Boolean).map((id) => ({ id })),
            );
          }
          setActiveId((cur) => {
            if (cur && d.threads?.some((x) => x.id === cur)) return cur;
            return d.threads?.[0]?.id ?? null;
          });
        },
        (e) => !ctrl.signal.aborted && toast(errorText(t, e), 'error'),
      ).finally(() => {
        if (threadRequest.current === ctrl) threadRequest.current = null;
      });
  }, [dev, onPendingChange, t, toast]);

  useEffect(() => {
    if (!active) return undefined;
    loadThreads();
    const id = setInterval(() => {
      if (document.visibilityState === 'visible' && !threadRequest.current) loadThreads();
    }, POLL_MS);
    return () => {
      clearInterval(id);
      threadRequest.current?.abort();
    };
  }, [active, loadThreads]);

  const activeThread = useMemo(() => data?.threads?.find((x) => x.id === activeId) ?? null, [data, activeId]);

  useEffect(() => {
    if (!active) return undefined;
    if (!activeId) {
      setActiveBrain(null);
      return;
    }
    if (activeThread?.brain_session_id) {
      setActiveBrain(activeThread.brain_session_id);
      return;
    }
    let alive = true;
    deviceApi(dev)
      .get(`/assistant/shared/threads/${encodeURIComponent(activeId)}`)
      .then(
        (r) => {
          if (!alive) return;
          if (dev && r.brain) rememberTerminals(dev, [{ id: r.brain }]);
          setActiveBrain(r.brain);
        },
        (e) => alive && toast(errorText(t, e), 'error'),
      );
    return () => {
      alive = false;
    };
  }, [active, activeId, activeThread?.brain_session_id, dev, t, toast]);

  const createThread = async (ev) => {
    ev.preventDefault();
    if (submitting) return;
    setSubmitting(true);
    try {
      const r = await deviceApi(dev).post('/assistant/shared/threads', {
        title: newTitle.trim(),
        project: newProject || null,
      });
      if (dev && r.brain) rememberTerminals(dev, [{ id: r.brain }]);
      setNewTitle('');
      setNewProject('');
      setCreating(false);
      setActiveId(r.thread.id);
      setActiveBrain(r.brain);
      loadThreads();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setSubmitting(false);
    }
  };

  const deleteThread = async (th) => {
    const ok = await confirm({
      title: t('team_assistant.delete_thread_title', { title: th.title }),
      body: t('team_assistant.delete_thread_body'),
      confirm: t('team_assistant.delete'),
      danger: true,
    });
    if (!ok) return;
    try {
      await deviceApi(dev).del(`/assistant/shared/threads/${encodeURIComponent(th.id)}`);
      if (activeId === th.id) {
        setActiveId(null);
        setActiveBrain(null);
      }
      loadThreads();
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };

  const pendingCount = data?.pending_count ?? 0;

  return (
    <div className="asst" data-side={memOpen ? '' : undefined}>
      <div className="ta-shell">
        <aside className="ta-threads" aria-label={t('team_assistant.threads')}>
          <div className="ta-threads-head">
            <span className="ta-threads-title">
              <Users size={14} aria-hidden="true" />
              {t('team_assistant.threads')}
            </span>
            <Button variant="secondary" className="btn-sm" onClick={() => setCreating((v) => !v)}>
              <Plus size={13} aria-hidden="true" />
              {t('team_assistant.new_thread')}
            </Button>
          </div>
          {creating && (
            <form className="ta-new-form" onSubmit={createThread}>
              <input
                value={newTitle}
                onChange={(e) => setNewTitle(e.target.value)}
                placeholder={t('team_assistant.thread_title_ph')}
                maxLength={60}
                autoFocus
              />
              {projects.length > 0 && (
                <Select value={newProject} onChange={(e) => setNewProject(e.target.value)} aria-label={t('team_assistant.thread_project')}>
                  <option value="">{t('team_assistant.no_project')}</option>
                  {projects.map((p) => (
                    <option key={p} value={p}>
                      {baseName(p)}
                    </option>
                  ))}
                </Select>
              )}
              <div className="ta-new-acts">
                <Button variant="plain" className="btn-sm" type="button" onClick={() => setCreating(false)}>
                  {t('action.cancel')}
                </Button>
                <Button className="btn-sm" type="submit" busy={submitting}>
                  {t('team_assistant.create')}
                </Button>
              </div>
            </form>
          )}
          <ul className="ta-thread-list">
            {!data && (
              <li style={{ padding: 8 }}>
                <Skeleton height={80} />
              </li>
            )}
            {data && data.threads.length === 0 && (
              <li className="muted small" style={{ padding: 12 }}>
                {t('team_assistant.no_threads')}
              </li>
            )}
            {(data?.threads ?? []).map((th) => {
              const canDel = can(me, 'admin') || th.created_by === me?.member?.id;
              return (
                <li key={th.id} className="ta-thread-item" data-active={th.id === activeId ? '' : undefined}>
                  <button type="button" className="ta-thread-btn" onClick={() => setActiveId(th.id)}>
                    <span className="ta-thread-name">
                      <MessageSquare size={13} aria-hidden="true" />
                      <span className="ellipsis">{th.title}</span>
                    </span>
                    <span className="ta-thread-meta">
                      {th.kind === 'feishu' && <span>{t('team_assistant.feishu_tag')}</span>}
                      {th.project && <span className="ellipsis">{baseName(th.project)}</span>}
                      <span>{ago(t, th.last_active_at)}</span>
                    </span>
                  </button>
                  {canDel && (
                    <Button
                      variant="plain"
                      icon={Trash2}
                      className="btn-sm ta-thread-del"
                      aria-label={t('team_assistant.delete')}
                      onClick={() => deleteThread(th)}
                    />
                  )}
                </li>
              );
            })}
          </ul>
          {data && (
            <div className="ta-threads-foot">
              <span>{t('team_assistant.concurrency', { active: data.active_count ?? 0, max: data.max_concurrent ?? 4 })}</span>
            </div>
          )}
        </aside>

        <div className="ta-center">
          <div className="asst-head">
            {switcher}
            {activeThread && (
              <>
                <strong className="ellipsis" style={{ fontSize: 14 }}>
                  {activeThread.title}
                </strong>
                {activeThread.project && (
                  <span className="ta-pill" title={activeThread.project}>
                    <Folder size={11} aria-hidden="true" />
                    {baseName(activeThread.project)}
                  </span>
                )}
              </>
            )}
            <span className="grow" />
            <button
              type="button"
              className="btn btn-plain btn-sm asst-side-btn"
              onClick={() => setMemOpen((v) => !v)}
              aria-pressed={memOpen}
            >
              <BookOpen size={15} aria-hidden="true" />
              <span>{t('team_assistant.shared_memory')}</span>
              {pendingCount > 0 && <span className="ta-badge">{pendingCount}</span>}
            </button>
          </div>
          {activeBrain ? (
            <div className="asst-chat">
              <ErrorBoundary>
                <ChatView
                  key={activeBrain}
                  id={activeBrain}
                  device={dev}
                  launch={engine}
                  active={active}
                  touch={touch}
                  embedded
                  label={activeThread?.title || t('team_assistant.shared_assistant')}
                  readOnly={viewer}
                  footer={viewer ? <ViewerAsk dev={dev} threadId={activeId} /> : null}
                />
              </ErrorBoundary>
            </div>
          ) : (
            <div className="ta-empty">
              <Users size={28} aria-hidden="true" />
              <p>{t('team_assistant.empty_hint')}</p>
              <Button onClick={() => setCreating(true)}>
                <Plus size={14} aria-hidden="true" />
                {t('team_assistant.new_thread')}
              </Button>
            </div>
          )}
        </div>
      </div>

      <aside className="asst-side" data-open={memOpen ? '' : undefined} aria-label={t('team_assistant.shared_memory')}>
        <div className="asst-side-head">
          <span className="ta-threads-title">
            <BookOpen size={15} aria-hidden="true" />
            {t('team_assistant.shared_memory')}
            {pendingCount > 0 && <span className="ta-badge">{pendingCount}</span>}
          </span>
          <button type="button" className="btn btn-plain btn-icon asst-side-close" onClick={() => setMemOpen(false)} aria-label={t('asst.side_hide')}>
            <X size={18} aria-hidden="true" />
          </button>
        </div>
        <div className="asst-side-body">
          <MemoryTab space="shared" onChange={loadThreads} />
        </div>
      </aside>
    </div>
  );
}

/**
 * 项目页的“团队记忆”标签页（供 Wave 3 嵌入 Project.jsx）：
 * 展示本项目的共享记忆页 + 本项目待确认提案（支持批准/拒绝）+ 历史撤销 + 提案编辑。
 */
export function ProjectMemoryTab({ project, device }) {
  const { t } = useTranslation();
  const toast = useToast();
  const me = useMe();
  const api = useMemo(() => deviceApi(device), [device]);
  const [data, setData] = useState(null);
  const [pageDetail, setPageDetail] = useState(null);
  const [editing, setEditing] = useState(false);
  const [editDesc, setEditDesc] = useState('');
  const [editBody, setEditBody] = useState('');
  const [editWhy, setEditWhy] = useState('');
  const [busy, setBusy] = useState('');

  const projSlug = useMemo(() => baseName(project || ''), [project]);
  const defaultPageId = projSlug ? `projects/${projSlug}` : '';

  const load = useCallback(() => {
    if (!project) return;
    api
      .get(`/assistant/memory?space=shared&project=${encodeURIComponent(project)}`)
      .then((d) => {
        setData(d);
        const pageId = d.project_page?.id;
        if (pageId) {
          return api.get(`/assistant/memory/page?space=shared&id=${encodeURIComponent(pageId)}`).then(setPageDetail, () => setPageDetail(null));
        }
        setPageDetail(null);
        return undefined;
      })
      .catch((e) => toast(errorText(t, e), 'error'));
  }, [api, project, t, toast]);

  useEffect(() => {
    load();
  }, [load]);

  const page = pageDetail?.page ?? null;
  const pageId = data?.project_page?.id || defaultPageId;

  const projectPending = useMemo(() => {
    const all = data?.pending ?? [];
    return all.filter((p) => p.page === pageId || (p.project && project && p.project === project));
  }, [data, pageId, project]);

  const startEdit = () => {
    setEditDesc(page?.description || '');
    setEditBody(page ? stripFrontmatter(page.text) : '');
    setEditWhy('');
    setEditing(true);
  };

  const submitProposal = async (ev) => {
    ev.preventDefault();
    if (!pageId || !editBody.trim()) return;
    setBusy('save');
    try {
      await api.put('/assistant/memory/page', {
        id: pageId,
        space: 'shared',
        project,
        description: editDesc.trim(),
        aliases: page?.aliases ?? [],
        body: editBody,
        why: editWhy.trim() || t('team_assistant.propose_default_reason'),
        create: !page,
      });
      toast(t('team_assistant.proposal_submitted'), 'success');
      setEditing(false);
      load();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy('');
    }
  };

  const decide = async (pendId, action) => {
    setBusy(`${pendId}:${action}`);
    try {
      await api.post(`/assistant/memory/pending/${encodeURIComponent(pendId)}/${action}?space=shared`);
      toast(t(action === 'confirm' ? 'team_assistant.approved' : 'team_assistant.rejected'), 'success');
      load();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy('');
    }
  };

  const undoLatest = async (changeId) => {
    setBusy(`undo:${changeId}`);
    try {
      await api.post(`/assistant/memory/changes/${encodeURIComponent(changeId)}/undo?space=shared`);
      toast(t('team_assistant.undone'), 'success');
      load();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy('');
    }
  };

  if (!data) return <Skeleton height={160} />;

  const latestChange = (pageDetail?.history ?? []).find((c) => !c.undone && c.op !== 'undo' && !c.legacy);

  return (
    <section className="ta-proj-mem">
      {projectPending.length > 0 && (
        <div className="ta-card">
          <div className="ta-card-head">
            <span className="ta-card-title">
              <AlertTriangle size={15} aria-hidden="true" />
              {t('team_assistant.pending_title', { count: projectPending.length })}
            </span>
          </div>
          <div className="ta-pending-list">
            {projectPending.map((p) => {
              const rows = simpleLineDiff(p.base_text ?? page?.text ?? '', p.proposed);
              const proposer = p.proposed_by ? memberName(me, p.proposed_by) || p.proposed_by : t(`asst.mem.by.${p.by}`, { defaultValue: p.by });
              return (
                <div key={p.id} className="ta-pending-item">
                  <div className="ta-pending-top">
                    <span>
                      <b>{p.page}</b> · {t('team_assistant.proposed_by', { who: proposer })}
                    </span>
                    <span className="muted">{ago(t, p.at)}</span>
                  </div>
                  {p.why && <div className="small muted">{p.why}</div>}
                  {rows.length > 0 && (
                    <div className="ta-diff">
                      {rows.slice(0, 20).map(([k, line], idx) => (
                        <div key={idx} className={k === 'del' ? 'ta-diff-del' : 'ta-diff-add'}>
                          {k === 'del' ? '- ' : '+ '}
                          {line}
                        </div>
                      ))}
                    </div>
                  )}
                  <div className="ta-pending-acts">
                    {p.can_approve ? (
                      <>
                        <Button className="btn-sm" busy={busy === `${p.id}:confirm`} disabled={Boolean(busy)} onClick={() => decide(p.id, 'confirm')}>
                          <Check size={13} aria-hidden="true" />
                          {t('team_assistant.approve')}
                        </Button>
                        <Button variant="plain" className="btn-sm" busy={busy === `${p.id}:decline`} disabled={Boolean(busy)} onClick={() => decide(p.id, 'decline')}>
                          {t('team_assistant.reject')}
                        </Button>
                      </>
                    ) : (
                      <span className="small muted">{t('team_assistant.need_owner_approve')}</span>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      <div className="ta-card">
        <div className="ta-card-head">
          <span className="ta-card-title">
            <BookOpen size={15} aria-hidden="true" />
            {t('team_assistant.project_memory_title', { name: projSlug || t('team_assistant.shared_memory') })}
          </span>
          <div className="ta-pending-acts">
            {latestChange && pageDetail?.can_undo && (
              <Button variant="plain" className="btn-sm" busy={busy === `undo:${latestChange.id}`} onClick={() => undoLatest(latestChange.id)}>
                <Undo2 size={13} aria-hidden="true" />
                {t('team_assistant.undo_last')}
              </Button>
            )}
            <Button variant="secondary" className="btn-sm" onClick={startEdit}>
              <Pencil size={13} aria-hidden="true" />
              {page ? t('team_assistant.propose_edit') : t('team_assistant.create_project_memory')}
            </Button>
            <Button variant="plain" icon={RefreshCw} className="btn-sm" aria-label={t('action.refresh')} onClick={load} />
          </div>
        </div>

        {editing ? (
          <form className="ta-editor" onSubmit={submitProposal}>
            <input value={editDesc} onChange={(e) => setEditDesc(e.target.value)} placeholder={t('asst.mem.f_desc')} maxLength={200} />
            <textarea value={editBody} onChange={(e) => setEditBody(e.target.value)} placeholder={t('team_assistant.project_memory_ph')} />
            <input value={editWhy} onChange={(e) => setEditWhy(e.target.value)} placeholder={t('team_assistant.propose_reason_ph')} maxLength={200} />
            <div className="ta-pending-acts">
              <span className="small muted grow">{t('team_assistant.shared_write_note')}</span>
              <Button variant="plain" className="btn-sm" type="button" onClick={() => setEditing(false)}>
                {t('action.cancel')}
              </Button>
              <Button className="btn-sm" type="submit" busy={busy === 'save'} disabled={!editBody.trim()}>
                {t('team_assistant.submit_proposal')}
              </Button>
            </div>
          </form>
        ) : page ? (
          <Markdown text={stripFrontmatter(page.text)} />
        ) : (
          <p className="small muted">{t('team_assistant.project_memory_empty')}</p>
        )}
      </div>
    </section>
  );
}

/**
 * 项目页顶部的置顶快捷技能条（供 Wave 3 嵌入 Project.jsx）：
 * 展示本项目置顶的团队/项目技能快捷按钮，点击触发 `onRunSkill(skill)`；研发/负责人可管理置顶列表。
 */
export function ProjectSkillsBar({ project, device, onRunSkill }) {
  const { t } = useTranslation();
  const toast = useToast();
  const me = useMe();
  const api = useMemo(() => deviceApi(device), [device]);
  const [items, setItems] = useState([]);
  const [pins, setPins] = useState([]);
  const [editing, setEditing] = useState(false);
  const [saving, setSaving] = useState(false);

  const canPin = can(me, 'admin') || can(me, 'project_owner', project) || me?.role === 'member';

  useEffect(() => {
    let alive = true;
    setItems([]);
    setPins([]);
    if (!project) return;
    api.get(`/skills?project=${encodeURIComponent(project)}`).then((d) => {
      if (!alive) return;
      setItems(d.items ?? []);
      setPins(d.project_pins ?? []);
    }, () => {});
    return () => { alive = false; };
  }, [api, project]);

  const candidates = useMemo(() => items.filter((x) => x.source === 'team' || x.source === 'project' || x.source === 'user'), [items]);
  const pinnedItems = useMemo(() => {
    const byKey = new Map();
    for (const it of candidates) {
      byKey.set(it.id, it);
      if (!byKey.has(it.name)) byKey.set(it.name, it);
    }
    return pins.map((k) => byKey.get(k)).filter(Boolean);
  }, [candidates, pins]);

  const togglePin = async (skillKey) => {
    const next = pins.includes(skillKey) ? pins.filter((x) => x !== skillKey) : [...pins, skillKey].slice(0, 6);
    setSaving(true);
    try {
      const r = await api.put('/skills/project-pins', { project, skills: next });
      setPins(r.skills ?? next);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setSaving(false);
    }
  };

  const showPin = canPin && candidates.length > 0;
  if (pinnedItems.length === 0 && !showPin) return null;

  return (
    <div>
      <div className="ta-skills-bar">
        {pinnedItems.map((sk) => (
          <button
            key={sk.id}
            type="button"
            className="ta-skill-btn"
            title={sk.description || sk.name}
            onClick={() => onRunSkill?.(sk)}
          >
            <Sparkles size={12} aria-hidden="true" />
            <span>{sk.name}</span>
          </button>
        ))}
        {showPin && (
          <Button variant="plain" className="btn-sm" onClick={() => setEditing((v) => !v)}>
            <Pin size={12} aria-hidden="true" />
            {t('team_assistant.pin_skills')}
          </Button>
        )}
      </div>
      {editing && (
        <div className="ta-pins-pop">
          <div className="ta-card-head">
            <span className="small muted">{t('team_assistant.pin_skills_hint')}</span>
            <Button variant="plain" className="btn-sm" onClick={() => setEditing(false)}>
              {t('action.close', { defaultValue: '×' })}
            </Button>
          </div>
          <div className="ta-pins-grid">
            {candidates.map((sk) => {
              const active = pins.includes(sk.id) || pins.includes(sk.name);
              const key = pins.includes(sk.name) ? sk.name : sk.id;
              return (
                <button
                  key={sk.id}
                  type="button"
                  className="ta-pin-opt"
                  aria-pressed={active}
                  disabled={saving || (!active && pins.length >= 6)}
                  title={sk.description || sk.name}
                  onClick={() => togglePin(key)}
                >
                  <Sparkles size={12} aria-hidden="true" />
                  <span>{sk.name}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}

export default TeamAssistantView;
