// 团队任务看板（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §6、§10）：
// 四列看板（待开始 / 进行中 / 待验收 / 已完成）+ 按人过滤 + 等人处理角标 + 新建任务弹窗 + 详情抽屉（开跑 / 交接 / 提交验收 / 通过 / 打回 / 合入 / 评论 / 关联会话）。
// 导出 TasksBoard（整页）和 ProjectTasksTab（单项目标签页，供项目页复用）。
import { touchUi, useLayer } from '../shared/layers.js';
import Select from '../shared/Select.jsx';
import {
  AlertTriangle,
  ArrowRightLeft,
  CheckCircle2,
  Clock,
  Edit3,
  ExternalLink,
  Folder,
  GitBranch,
  GitMerge,
  Inbox,
  Link2,
  MessageSquare,
  Play,
  Plus,
  RefreshCw,
  Send,
  Trash2,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api, deviceApi } from '../shared/api.js';
import { SessionIcon } from '../shared/brands.jsx';
import { errorText } from '../shared/i18n.js';
import { OWNER, useMe } from '../shared/me.jsx';
import { PageHead } from '../shared/page.jsx';
import { baseName, useSessions } from '../shared/sessions.jsx';
import { Button, Drawer, Empty, Field, Modal, Note, Skeleton, Time, useConfirm, useToast } from '../shared/ui.jsx';
import { Avatar } from './Members.jsx';
import { useSessionUi } from './Sessions.jsx';
import { useNarrow } from './TerminalView.jsx';
import './TasksBoard.css';

const COLUMNS = ['todo', 'in_progress', 'pending_review', 'done'];
const ENGINES = [
  ['claude', 'Claude'],
  ['codex', 'Codex'],
  ['agy', 'Antigravity'],
];

function memberDisplay(t, members, id, fallbackName) {
  if (!id) return t('tasks.unassigned');
  if (fallbackName) return fallbackName;
  const m = (members ?? []).find((x) => x.id === id);
  if (m?.name) return m.name;
  if (id === OWNER) return t('mem.owner_unnamed');
  return id;
}

function memberObj(members, id, fallbackName, fallbackAvatar) {
  const m = (members ?? []).find((x) => x.id === id);
  if (m) return m;
  return { id, name: fallbackName || '', avatar: fallbackAvatar || '' };
}

function formatDueDate(ms) {
  if (!ms) return '';
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleDateString([], { month: 'numeric', day: 'numeric' });
}

function toDateInput(ms) {
  if (!ms) return '';
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return '';
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

function fromDateInput(s) {
  if (!s) return null;
  const ms = Date.parse(`${s}T23:59:59`);
  return Number.isNaN(ms) ? null : ms;
}

/** 看板上的一张任务卡（或多人模式下的随手会话虚拟卡） */
function TaskCardItem({ card, members, showProject, onOpenTask, onOpenSession }) {
  const { t } = useTranslation();
  const isVirtual = Boolean(card.virtual_session_id);
  const assignee = memberObj(members, card.assignee, card.assignee_name, card.assignee_avatar);
  const assigneeLabel = memberDisplay(t, members, card.assignee, card.assignee_name);
  const onClick = () => {
    if (isVirtual) onOpenSession(card.virtual_session_id);
    else onOpenTask(card.id);
  };

  return (
    <button
      type="button"
      className={`tk-card ${card.needs_human ? 'tk-card-attn' : ''} ${isVirtual ? 'tk-card-virtual' : ''}`}
      onClick={onClick}
    >
      <div className="tk-card-top">
        <span className="tk-card-title">{card.title}</span>
        {card.needs_human && (
          <span className="tk-badge tk-badge-attn">
            <AlertTriangle size={12} aria-hidden="true" />
            {t('tasks.needs_human')}
          </span>
        )}
      </div>

      {card.needs_human && card.attn_detail && <div className="tk-card-attn-text">{card.attn_detail}</div>}

      {!card.needs_human && (card.summary || card.description) && (
        <div className="tk-card-sum">{card.summary || card.description}</div>
      )}

      <div className="tk-card-tags">
        {isVirtual && <span className="tk-badge tk-badge-virtual">{t('tasks.virtual_session')}</span>}
        {showProject && card.project && (
          <span className="tk-badge tk-badge-wt">
            <Folder size={11} aria-hidden="true" />
            {baseName(card.project)}
          </span>
        )}
        {card.active_sessions > 0 && (
          <span className="tk-badge tk-badge-run">
            {t('tasks.active_sessions', { n: card.active_sessions })}
          </span>
        )}
        {card.worktree_branch && (
          <span className="tk-badge tk-badge-wt">
            <GitBranch size={11} aria-hidden="true" />
            {card.worktree_branch}
          </span>
        )}
        {card.preview_url && (
          <span className="tk-badge tk-badge-virtual">
            <Link2 size={11} aria-hidden="true" />
            {t('tasks.preview')}
          </span>
        )}
      </div>

      <div className="tk-card-foot">
        <span className="tk-person">
          {card.assignee ? <Avatar m={assignee} size={20} /> : null}
          <span className="ellipsis">{assigneeLabel}</span>
        </span>
        <span className="tk-card-meta">
          {card.due_at ? (
            <span className="tk-meta-item" title={t('tasks.due_at')}>
              <Clock size={12} aria-hidden="true" />
              {formatDueDate(card.due_at)}
            </span>
          ) : null}
          {card.comment_count > 0 && (
            <span className="tk-meta-item">
              <MessageSquare size={12} aria-hidden="true" />
              {card.comment_count}
            </span>
          )}
        </span>
      </div>
    </button>
  );
}

/** 新建任务弹窗 */
function CreateTaskModal({ open, onClose, fixedProject, projects, members, me, client, onCreated }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [title, setTitle] = useState('');
  const [project, setProject] = useState(fixedProject ?? '');
  const [description, setDescription] = useState('');
  const [acceptance, setAcceptance] = useState('');
  const [assignee, setAssignee] = useState('');
  const [reviewers, setReviewers] = useState([]);
  const [due, setDue] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setTitle('');
    setProject(fixedProject ?? projects[0] ?? '');
    setDescription('');
    setAcceptance('');
    setAssignee(me?.member?.id ?? '');
    setReviewers(me?.member?.id ? [me.member.id] : []);
    setDue('');
  }, [open, fixedProject, projects, me?.member?.id]);

  const toggleReviewer = (id) => {
    setReviewers((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const submit = async (e) => {
    e.preventDefault();
    if (!title.trim()) return;
    setBusy(true);
    try {
      const created = await client.post('/tasks', {
        title: title.trim(),
        project: (fixedProject ?? project).trim(),
        description: description.trim() || undefined,
        acceptance: acceptance.trim() || undefined,
        assignee: assignee || undefined,
        reviewers: reviewers.length > 0 ? reviewers : undefined,
        due_at: fromDateInput(due) ?? undefined,
      });
      toast(t('tasks.created'));
      onCreated(created);
      onClose();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setBusy(false);
    }
  };

  const memberList = members.length > 0 ? members : me?.member ? [me.member] : [];

  return (
    <Modal open={open} onClose={onClose} title={t('tasks.new_title')} wide>
      <form className="stack" onSubmit={submit}>
        <Field label={t('tasks.field_title')}>
          <input
            className="tk-input"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder={t('tasks.title_placeholder')}
            maxLength={200}
            required
            autoFocus
          />
        </Field>

        {!fixedProject && (
          <Field label={t('tasks.field_project')}>
            {projects.length > 0 ? (
              <div className="stack">
                <Select className="tk-input" value={projects.includes(project) ? project : '__custom__'} onChange={(e) => setProject(e.target.value === '__custom__' ? '' : e.target.value)}>
                  {projects.map((p) => (
                    <option key={p} value={p}>
                      {baseName(p)} — {p}
                    </option>
                  ))}
                  <option value="__custom__">{t('tasks.project_custom')}</option>
                </Select>
                {!projects.includes(project) && (
                  <input className="tk-input" value={project} onChange={(e) => setProject(e.target.value)} placeholder={t('tasks.project_placeholder')} />
                )}
              </div>
            ) : (
              <input className="tk-input" value={project} onChange={(e) => setProject(e.target.value)} placeholder={t('tasks.project_placeholder')} />
            )}
          </Field>
        )}

        <Field label={t('tasks.field_description')}>
          <textarea
            className="tk-textarea"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder={t('tasks.description_placeholder')}
          />
        </Field>

        <Field label={t('tasks.field_acceptance')}>
          <textarea
            className="tk-textarea"
            value={acceptance}
            onChange={(e) => setAcceptance(e.target.value)}
            placeholder={t('tasks.acceptance_placeholder')}
          />
        </Field>

        <div className="tk-meta-grid">
          <Field label={t('tasks.field_assignee')}>
            <Select className="tk-input" value={assignee} onChange={(e) => setAssignee(e.target.value)}>
              <option value="">{t('tasks.unassigned')}</option>
              {memberList.map((m) => (
                <option key={m.id} value={m.id}>
                  {memberDisplay(t, memberList, m.id, m.name)}
                </option>
              ))}
            </Select>
          </Field>
          <Field label={t('tasks.field_due')}>
            <input className="tk-input" type="date" value={due} onChange={(e) => setDue(e.target.value)} />
          </Field>
        </div>

        {memberList.length > 1 && (
          <Field label={t('tasks.field_reviewers')}>
            <div className="tk-reviewer-picks">
              {memberList.map((m) => {
                const on = reviewers.includes(m.id);
                return (
                  <button
                    key={m.id}
                    type="button"
                    className={`tk-chip ${on ? 'active' : ''}`}
                    onClick={() => toggleReviewer(m.id)}
                  >
                    <Avatar m={m} size={18} />
                    <span>{memberDisplay(t, memberList, m.id, m.name)}</span>
                  </button>
                );
              })}
            </div>
          </Field>
        )}

        <div className="inline" style={{ justifyContent: 'flex-end' }}>
          <Button type="button" variant="ghost" onClick={onClose} disabled={busy}>
            {t('action.cancel')}
          </Button>
          <Button type="submit" busy={busy} disabled={!title.trim()}>
            {t('tasks.create_submit')}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

/** 任务详情抽屉 */
function TaskDetailDrawer({ taskId, open, onClose, members, me, client, onChanged, onOpenSession }) {
  useLayer(open, onClose, { history: touchUi });
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const [detail, setDetail] = useState(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState('');
  const [engine, setEngine] = useState('claude');
  const [panel, setPanel] = useState(null); // 'handoff' | 'submit' | 'reject' | 'edit' | null
  const [handoffTo, setHandoffTo] = useState('');
  const [handoffNote, setHandoffNote] = useState('');
  const [handoffNewSession, setHandoffNewSession] = useState(true);
  const [submitSummary, setSubmitSummary] = useState('');
  const [submitUrl, setSubmitUrl] = useState('');
  const [rejectFeedback, setRejectFeedback] = useState('');
  const [commentBody, setCommentBody] = useState('');
  const [mergeConflict, setMergeConflict] = useState(null);
  const [editForm, setEditForm] = useState({ title: '', description: '', acceptance: '', assignee: '', status: 'todo', due: '' });

  // 关闭或切换任务后，旧请求不能重新填充抽屉，也不能把用户带离新任务。
  const drawerEpoch = useRef(0);
  const activeAction = useRef(null);
  const load = useCallback(async () => {
    if (!taskId) return;
    const epoch = drawerEpoch.current;
    setLoading(true);
    try {
      const d = await client.get(`/tasks/${encodeURIComponent(taskId)}`);
      if (drawerEpoch.current === epoch) setDetail(d);
    } catch (err) {
      if (drawerEpoch.current === epoch) toast(errorText(t, err), 'error');
    } finally {
      if (drawerEpoch.current === epoch) setLoading(false);
    }
  }, [taskId, client, toast, t]);

  useEffect(() => {
    setBusy('');
    setDetail(null);
    if (open && taskId) {
      setPanel(null);
      setMergeConflict(null);
      load();
    }
    return () => {
      drawerEpoch.current++;
      activeAction.current = null;
    };
  }, [open, taskId, load]);

  const task = detail?.task;
  const perms = detail?.permissions ?? {};
  const memberList = members.length > 0 ? members : me?.member ? [me.member] : [];

  const runAction = async (key, fn, okMsg) => {
    if (activeAction.current !== null) return null;
    const epoch = drawerEpoch.current;
    activeAction.current = epoch;
    setBusy(key);
    try {
      const res = await fn();
      if (okMsg) toast(okMsg);
      if (drawerEpoch.current !== epoch) return null;
      if (res?.session?.id && (key === 'start' || key === 'handoff')) {
        // 已经拿到完整会话，不再等抽屉的 Git 差异、评论和会话列表。
        onOpenSession(res.session.id, res.session);
      } else {
        await load();
        if (drawerEpoch.current !== epoch) return null;
      }
      onChanged();
      return res;
    } catch (err) {
      toast(errorText(t, err), 'error');
      return null;
    } finally {
      if (drawerEpoch.current === epoch) {
        activeAction.current = null;
        setBusy('');
      }
    }
  };

  const handleStart = () =>
    runAction('start', () => client.post(`/tasks/${encodeURIComponent(task.id)}/start`, { engine }), t('tasks.started'));

  const openHandoff = () => {
    const other = memberList.find((m) => m.id !== task?.assignee)?.id ?? memberList[0]?.id ?? '';
    setHandoffTo(other);
    setHandoffNote('');
    setHandoffNewSession(true);
    setPanel(panel === 'handoff' ? null : 'handoff');
  };

  const handleHandoff = async (e) => {
    e.preventDefault();
    if (!handoffTo) return;
    const res = await runAction(
      'handoff',
      () => client.post(`/tasks/${encodeURIComponent(task.id)}/handoff`, { assignee: handoffTo, new_session: handoffNewSession, note: handoffNote.trim() || undefined }),
      t('tasks.handed_off'),
    );
    if (res) setPanel(null);
  };

  const openSubmit = () => {
    setSubmitSummary(task?.summary ?? '');
    setSubmitUrl(task?.preview_url ?? '');
    setPanel(panel === 'submit' ? null : 'submit');
  };

  const handleSubmit = async (e) => {
    e.preventDefault();
    const res = await runAction(
      'submit',
      () => client.post(`/tasks/${encodeURIComponent(task.id)}/submit`, { summary: submitSummary.trim() || undefined, preview_url: submitUrl.trim() || undefined }),
      t('tasks.submitted_review'),
    );
    if (res) setPanel(null);
  };

  const handleApprove = () =>
    runAction('approve', () => client.post(`/tasks/${encodeURIComponent(task.id)}/review`, { approve: true }), t('tasks.approved'));

  const handleReject = async (e) => {
    e.preventDefault();
    const res = await runAction(
      'reject',
      () => client.post(`/tasks/${encodeURIComponent(task.id)}/review`, { approve: false, feedback: rejectFeedback.trim() || undefined }),
      t('tasks.rejected'),
    );
    if (res) {
      setRejectFeedback('');
      setPanel(null);
    }
  };

  const handleMerge = async (aiResolve = false) => {
    setBusy(aiResolve ? 'merge_ai' : 'merge');
    setMergeConflict(null);
    try {
      const res = await client.post(`/tasks/${encodeURIComponent(task.id)}/merge`, { ai_resolve: aiResolve });
      if (res.merged) {
        toast(t('tasks.merged', { branch: res.base_branch }));
      } else if (res.ai_notified) {
        toast(t('tasks.merge_ai_sent'));
      }
      await load();
      onChanged();
    } catch (err) {
      if (err?.code === 'TASK_MERGE_CONFLICT') {
        setMergeConflict(err.params ?? {});
      } else {
        toast(errorText(t, err), 'error');
      }
    } finally {
      setBusy('');
    }
  };

  const openEdit = () => {
    if (!task) return;
    setEditForm({
      title: task.title,
      description: task.description ?? '',
      acceptance: task.acceptance ?? '',
      assignee: task.assignee ?? '',
      status: task.status,
      due: toDateInput(task.due_at),
    });
    setPanel(panel === 'edit' ? null : 'edit');
  };

  const handleEdit = async (e) => {
    e.preventDefault();
    const res = await runAction(
      'edit',
      () =>
        client.patch(`/tasks/${encodeURIComponent(task.id)}`, {
          title: editForm.title.trim(),
          description: editForm.description,
          acceptance: editForm.acceptance,
          assignee: editForm.assignee,
          status: editForm.status,
          due_at: fromDateInput(editForm.due),
        }),
      t('common.saved'),
    );
    if (res) setPanel(null);
  };

  const handleDelete = async () => {
    if (!(await confirm({ title: t('tasks.delete_title'), body: t('tasks.delete_body', { title: task.title }), confirm: t('action.delete'), danger: true }))) return;
    setBusy('delete');
    try {
      await client.del(`/tasks/${encodeURIComponent(task.id)}`);
      toast(t('tasks.deleted'));
      onChanged();
      onClose();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setBusy('');
    }
  };

  const handleComment = async (e) => {
    e.preventDefault();
    if (!commentBody.trim()) return;
    const res = await runAction(
      'comment',
      () => client.post(`/tasks/${encodeURIComponent(task.id)}/comments`, { body: commentBody.trim() }),
      null,
    );
    if (res) setCommentBody('');
  };

  return (
    <Drawer open={open} onClose={onClose} title={task?.title ?? t('tasks.detail_title')} wide>
      {loading && !detail ? (
        <div className="stack">
          <Skeleton height={40} />
          <Skeleton height={120} />
        </div>
      ) : !task ? null : (
        <div className="tk-detail">
          <div className="tk-status-row">
            <span className="tk-status-pill">
              <span className={`tk-dot tk-dot-${task.status}`} />
              {t(`tasks.status_${task.status}`)}
            </span>
            {detail.needs_human && (
              <span className="tk-badge tk-badge-attn">
                <AlertTriangle size={12} aria-hidden="true" />
                {t('tasks.needs_human')}
              </span>
            )}
            {task.worktree_branch && (
              <span className="tk-badge tk-badge-wt">
                <GitBranch size={12} aria-hidden="true" />
                {task.worktree_branch}
              </span>
            )}
            <span className="small muted">{task.id}</span>
          </div>

          {detail.needs_human && detail.attn_detail && <Note kind="warn">{detail.attn_detail}</Note>}

          {/* 操作栏 */}
          <div className="tk-actions">
            {perms.can_start && (
              <>
                <Select className="tk-select-proj" value={engine} onChange={(e) => setEngine(e.target.value)} aria-label={t('tasks.engine')}>
                  {ENGINES.map(([v, label]) => (
                    <option key={v} value={v}>
                      {label}
                    </option>
                  ))}
                </Select>
                <Button icon={Play} busy={busy === 'start'} disabled={Boolean(busy)} onClick={handleStart}>
                  {t('tasks.action_start')}
                </Button>
              </>
            )}
            {perms.can_submit && task.status !== 'pending_review' && (
              <Button variant="ghost" icon={Send} disabled={Boolean(busy)} onClick={openSubmit}>
                {t('tasks.action_submit')}
              </Button>
            )}
            {perms.can_review && task.status === 'pending_review' && (
              <>
                <Button icon={CheckCircle2} busy={busy === 'approve'} disabled={Boolean(busy)} onClick={handleApprove}>
                  {t('tasks.action_approve')}
                </Button>
                <Button variant="danger" icon={X} disabled={Boolean(busy)} onClick={() => setPanel(panel === 'reject' ? null : 'reject')}>
                  {t('tasks.action_reject')}
                </Button>
              </>
            )}
            {perms.can_merge && (
              <Button variant="primary" icon={GitMerge} busy={busy === 'merge'} disabled={Boolean(busy)} onClick={() => handleMerge(false)}>
                {t('tasks.action_merge')}
              </Button>
            )}
            {perms.can_handoff && (
              <Button variant="ghost" icon={ArrowRightLeft} disabled={Boolean(busy)} onClick={openHandoff}>
                {t('tasks.action_handoff')}
              </Button>
            )}
            {perms.can_edit && (
              <Button variant="ghost" icon={Edit3} disabled={Boolean(busy)} onClick={openEdit}>
                {t('tasks.action_edit')}
              </Button>
            )}
            {perms.can_delete && (
              <Button variant="ghost" icon={Trash2} busy={busy === 'delete'} disabled={Boolean(busy)} onClick={handleDelete}>
                {t('action.delete')}
              </Button>
            )}
          </div>

          {/* 冲突提示 + 交给 AI 解决 */}
          {mergeConflict && (
            <div className="tk-inline-panel">
              <Note kind="warn">
                {t('tasks.merge_conflict_hint', {
                  branch: mergeConflict.base_branch ?? 'main',
                  files: (mergeConflict.conflicts ?? []).join(', ') || '-',
                })}
              </Note>
              <div className="inline">
                <Button icon={GitMerge} busy={busy === 'merge_ai'} disabled={Boolean(busy)} onClick={() => handleMerge(true)}>
                  {t('tasks.merge_ai_resolve')}
                </Button>
                <Button variant="ghost" onClick={() => setMergeConflict(null)}>
                  {t('action.close')}
                </Button>
              </div>
            </div>
          )}

          {/* 交接面板 */}
          {panel === 'handoff' && (
            <form className="tk-inline-panel" onSubmit={handleHandoff}>
              <Field label={t('tasks.handoff_to')}>
                <Select className="tk-input" value={handoffTo} onChange={(e) => setHandoffTo(e.target.value)} required>
                  {memberList.map((m) => (
                    <option key={m.id} value={m.id}>
                      {memberDisplay(t, memberList, m.id, m.name)}
                    </option>
                  ))}
                </Select>
              </Field>
              <Field label={t('tasks.handoff_note')}>
                <textarea className="tk-textarea" value={handoffNote} onChange={(e) => setHandoffNote(e.target.value)} placeholder={t('tasks.handoff_note_placeholder')} />
              </Field>
              <label className="tk-check">
                <input type="checkbox" checked={handoffNewSession} onChange={(e) => setHandoffNewSession(e.target.checked)} />
                <span>{t('tasks.handoff_new_session')}</span>
              </label>
              <div className="inline">
                <Button type="submit" busy={busy === 'handoff'} disabled={!handoffTo || Boolean(busy)}>
                  {t('tasks.action_handoff')}
                </Button>
                <Button type="button" variant="ghost" onClick={() => setPanel(null)}>
                  {t('action.cancel')}
                </Button>
              </div>
            </form>
          )}

          {/* 提交验收面板 */}
          {panel === 'submit' && (
            <form className="tk-inline-panel" onSubmit={handleSubmit}>
              <Field label={t('tasks.field_summary')}>
                <textarea className="tk-textarea" value={submitSummary} onChange={(e) => setSubmitSummary(e.target.value)} placeholder={t('tasks.summary_placeholder')} />
              </Field>
              <Field label={t('tasks.field_preview_url')}>
                <input className="tk-input" value={submitUrl} onChange={(e) => setSubmitUrl(e.target.value)} placeholder="https://…" />
              </Field>
              <div className="inline">
                <Button type="submit" busy={busy === 'submit'} disabled={Boolean(busy)}>
                  {t('tasks.action_submit')}
                </Button>
                <Button type="button" variant="ghost" onClick={() => setPanel(null)}>
                  {t('action.cancel')}
                </Button>
              </div>
            </form>
          )}

          {/* 打回面板 */}
          {panel === 'reject' && (
            <form className="tk-inline-panel" onSubmit={handleReject}>
              <Field label={t('tasks.reject_reason')} hint={t('tasks.reject_hint')}>
                <textarea
                  className="tk-textarea"
                  value={rejectFeedback}
                  onChange={(e) => setRejectFeedback(e.target.value)}
                  placeholder={t('tasks.reject_placeholder')}
                  autoFocus
                />
              </Field>
              <div className="inline">
                <Button type="submit" variant="danger" busy={busy === 'reject'} disabled={Boolean(busy)}>
                  {t('tasks.action_reject')}
                </Button>
                <Button type="button" variant="ghost" onClick={() => setPanel(null)}>
                  {t('action.cancel')}
                </Button>
              </div>
            </form>
          )}

          {/* 编辑面板 */}
          {panel === 'edit' && (
            <form className="tk-inline-panel" onSubmit={handleEdit}>
              <Field label={t('tasks.field_title')}>
                <input className="tk-input" value={editForm.title} onChange={(e) => setEditForm((f) => ({ ...f, title: e.target.value }))} required />
              </Field>
              <Field label={t('tasks.field_description')}>
                <textarea className="tk-textarea" value={editForm.description} onChange={(e) => setEditForm((f) => ({ ...f, description: e.target.value }))} />
              </Field>
              <Field label={t('tasks.field_acceptance')}>
                <textarea className="tk-textarea" value={editForm.acceptance} onChange={(e) => setEditForm((f) => ({ ...f, acceptance: e.target.value }))} />
              </Field>
              <div className="tk-meta-grid">
                <Field label={t('tasks.field_assignee')}>
                  <Select className="tk-input" value={editForm.assignee} onChange={(e) => setEditForm((f) => ({ ...f, assignee: e.target.value }))}>
                    <option value="">{t('tasks.unassigned')}</option>
                    {memberList.map((m) => (
                      <option key={m.id} value={m.id}>
                        {memberDisplay(t, memberList, m.id, m.name)}
                      </option>
                    ))}
                  </Select>
                </Field>
                <Field label={t('tasks.field_status')}>
                  <Select className="tk-input" value={editForm.status} onChange={(e) => setEditForm((f) => ({ ...f, status: e.target.value }))}>
                    {COLUMNS.map((c) => (
                      <option key={c} value={c}>
                        {t(`tasks.status_${c}`)}
                      </option>
                    ))}
                  </Select>
                </Field>
                <Field label={t('tasks.field_due')}>
                  <input className="tk-input" type="date" value={editForm.due} onChange={(e) => setEditForm((f) => ({ ...f, due: e.target.value }))} />
                </Field>
              </div>
              <div className="inline">
                <Button type="submit" busy={busy === 'edit'} disabled={Boolean(busy)}>
                  {t('action.save')}
                </Button>
                <Button type="button" variant="ghost" onClick={() => setPanel(null)}>
                  {t('action.cancel')}
                </Button>
              </div>
            </form>
          )}

          {/* 基本信息 */}
          <div className="tk-meta-grid">
            <div>
              <span className="tk-meta-label">{t('tasks.field_assignee')}</span>
              <span className="tk-person">
                {task.assignee ? <Avatar m={memberObj(memberList, task.assignee, detail.assignee_name, detail.assignee_avatar)} size={20} /> : null}
                <span>{memberDisplay(t, memberList, task.assignee, detail.assignee_name)}</span>
              </span>
            </div>
            <div>
              <span className="tk-meta-label">{t('tasks.field_creator')}</span>
              <span>{memberDisplay(t, memberList, task.creator, detail.creator_name)}</span>
            </div>
            {task.project && (
              <div>
                <span className="tk-meta-label">{t('tasks.field_project')}</span>
                <span className="mono small">{task.project}</span>
              </div>
            )}
            {task.due_at ? (
              <div>
                <span className="tk-meta-label">{t('tasks.field_due')}</span>
                <span>{formatDueDate(task.due_at)}</span>
              </div>
            ) : null}
          </div>

          {task.preview_url && (
            <div className="tk-section">
              <div className="tk-section-title">{t('tasks.field_preview_url')}</div>
              <a href={task.preview_url} target="_blank" rel="noreferrer" className="inline">
                <ExternalLink size={14} aria-hidden="true" />
                <span className="ellipsis">{task.preview_url}</span>
              </a>
            </div>
          )}

          {task.summary && (
            <div className="tk-section">
              <div className="tk-section-title">{t('tasks.field_summary')}</div>
              <pre className="tk-pre">{task.summary}</pre>
            </div>
          )}

          {task.description && (
            <div className="tk-section">
              <div className="tk-section-title">{t('tasks.field_description')}</div>
              <pre className="tk-pre">{task.description}</pre>
            </div>
          )}

          {task.acceptance && (
            <div className="tk-section">
              <div className="tk-section-title">{t('tasks.field_acceptance')}</div>
              <pre className="tk-pre">{task.acceptance}</pre>
            </div>
          )}

          {/* Worktree 改动 */}
          {detail.diff_stat && (
            <div className="tk-section">
              <div className="tk-section-title">
                <span>{t('tasks.worktree_changes')}</span>
                <span className="small">
                  {t('tasks.commits_ahead', { n: detail.diff_stat.ahead })}
                  {detail.diff_stat.dirty ? ` · ${t('tasks.dirty')}` : ''}
                </span>
              </div>
              {detail.diff_stat.files?.length > 0 ? (
                <div className="tk-diff-files">
                  {detail.diff_stat.files.map((f) => (
                    <span key={f}>{f}</span>
                  ))}
                </div>
              ) : (
                <p className="small muted">{t('tasks.no_changes')}</p>
              )}
            </div>
          )}

          {/* 关联会话 */}
          <div className="tk-section">
            <div className="tk-section-title">
              <span>{t('tasks.sessions_title')}</span>
              <span>{detail.sessions.length}</span>
            </div>
            {detail.sessions.length === 0 ? (
              <p className="small muted">{t('tasks.sessions_empty')}</p>
            ) : (
              <div className="tk-sess-list">
                {detail.sessions.map((s) => (
                  <button key={s.id} type="button" className="tk-sess-row" onClick={() => onOpenSession(s.id)}>
                    <SessionIcon inst={s} size={18} />
                    <span className="grow ellipsis">{s.name || s.id}</span>
                    {s.needs_human && <span className="tk-badge tk-badge-attn">{t('tasks.needs_human')}</span>}
                    <span className="small muted">{s.running ? t('tasks.running') : t('tasks.stopped')}</span>
                    <ExternalLink size={14} className="muted" aria-hidden="true" />
                  </button>
                ))}
              </div>
            )}
          </div>

          {/* 评论与动态 */}
          <div className="tk-section">
            <div className="tk-section-title">
              <span>{t('tasks.comments_title')}</span>
              <span>{detail.comments.length}</span>
            </div>
            <div className="tk-comments">
              {detail.comments.map((c) => (
                <div key={c.id} className={`tk-comment tk-comment-${c.kind}`}>
                  <div className="tk-comment-head">
                    <span className="tk-person">
                      <Avatar m={{ name: c.author_name, avatar: c.author_avatar }} size={18} />
                      <strong>{c.author_name || c.author_id}</strong>
                      {c.kind !== 'comment' && <span className="tk-badge tk-badge-wt">{t(`tasks.kind_${c.kind}`)}</span>}
                    </span>
                    <Time value={c.created_at} relative />
                  </div>
                  <div className="tk-comment-body">{c.body}</div>
                </div>
              ))}
            </div>
            <form className="tk-comment-form" onSubmit={handleComment}>
              <textarea
                className="tk-textarea"
                value={commentBody}
                onChange={(e) => setCommentBody(e.target.value)}
                placeholder={t('tasks.comment_placeholder')}
                rows={2}
              />
              <Button type="submit" icon={Send} busy={busy === 'comment'} disabled={!commentBody.trim() || Boolean(busy)}>
                {t('tasks.comment_send')}
              </Button>
            </form>
          </div>
        </div>
      )}
    </Drawer>
  );
}

/** 团队任务看板主组件 */
export function TasksBoard({ project = null, device = null, embedded = false, modeSwitch = null }) {
  const { t } = useTranslation();
  const me = useMe();
  const sessions = useSessions();
  const ui = useSessionUi();
  const toast = useToast();
  const narrow = useNarrow('(max-width: 759px)');
  const client = useMemo(() => (device ? deviceApi(device) : api), [device]);

  const [board, setBoard] = useState(null);
  const [loading, setLoading] = useState(true);
  const loadedOnce = useRef(false);
  const [personFilter, setPersonFilter] = useState('all'); // 'all' | 'mine' | memberId
  const [projectFilter, setProjectFilter] = useState(project ?? '');
  const [onlyAttn, setOnlyAttn] = useState(false);
  const [mobileCol, setMobileCol] = useState('in_progress');
  const [createOpen, setCreateOpen] = useState(false);
  const [activeTaskId, setActiveTaskId] = useState(null);

  const effectiveProject = project ?? projectFilter;

  const fetchBoard = useCallback(async () => {
    try {
      const qs = new URLSearchParams();
      if (effectiveProject) qs.set('project', effectiveProject);
      const q = qs.toString();
      const data = await client.get(`/tasks${q ? `?${q}` : ''}`);
      loadedOnce.current = true;
      setBoard(data);
    } catch (err) {
      if (!loadedOnce.current) toast(errorText(t, err), 'error');
    } finally {
      setLoading(false);
    }
  }, [client, effectiveProject, t, toast]);

  useEffect(() => {
    setLoading(true);
    fetchBoard();
    const id = setInterval(() => {
      if (!document.hidden) fetchBoard();
    }, 5000);
    return () => clearInterval(id);
  }, [fetchBoard]);

  // 收集已知项目路径（供全局看板筛选 + 新建弹窗下拉选择）
  const knownProjects = useMemo(() => {
    const set = new Set();
    if (project) set.add(project);
    for (const s of sessions?.items ?? []) if (s.workdir) set.add(s.workdir);
    for (const item of board?.items ?? []) if (item.project) set.add(item.project);
    return [...set].sort();
  }, [project, sessions?.items, board?.items]);

  const members = me?.members ?? [];
  const myId = me?.member?.id ?? OWNER;

  const filteredItems = useMemo(() => {
    const items = board?.items ?? [];
    return items.filter((item) => {
      if (onlyAttn && !item.needs_human) return false;
      if (personFilter === 'mine') {
        return item.assignee === myId || item.creator === myId || (item.reviewers ?? []).includes(myId);
      }
      if (personFilter !== 'all') {
        return item.assignee === personFilter;
      }
      return true;
    });
  }, [board?.items, onlyAttn, personFilter, myId]);

  const columns = useMemo(() => {
    const map = { todo: [], in_progress: [], pending_review: [], done: [] };
    for (const item of filteredItems) {
      (map[item.status] ?? map.todo).push(item);
    }
    return map;
  }, [filteredItems]);

  const openSession = (id) => {
    if (ui?.openSession) ui.openSession(id);
  };

  const totalCount = filteredItems.length;
  const attnCount = board?.needs_human_count ?? 0;

  return (
    <div className={`tk-page ${embedded ? 'tk-embedded' : ''}`}>
      {!embedded && (
        <PageHead
          title={t('tasks.title')}
          sub={t('tasks.sub', { total: totalCount, review: columns.pending_review.length, attn: attnCount })}
          help="tasks"
        >
          {modeSwitch}
          <Button icon={Plus} onClick={() => setCreateOpen(true)}>
            {t('tasks.new_btn')}
          </Button>
        </PageHead>
      )}

      {/* 过滤栏 */}
      <div className="tk-toolbar">
        <div className="tk-filters">
          <button type="button" className={`tk-chip ${personFilter === 'all' ? 'active' : ''}`} onClick={() => setPersonFilter('all')}>
            {t('tasks.filter_all')}
          </button>
          <button type="button" className={`tk-chip ${personFilter === 'mine' ? 'active' : ''}`} onClick={() => setPersonFilter('mine')}>
            {t('tasks.filter_mine')}
          </button>
          {members.map((m) => (
            <button
              key={m.id}
              type="button"
              className={`tk-chip ${personFilter === m.id ? 'active' : ''}`}
              onClick={() => setPersonFilter(personFilter === m.id ? 'all' : m.id)}
            >
              <Avatar m={m} size={18} />
              <span>{memberDisplay(t, members, m.id, m.name)}</span>
            </button>
          ))}
          {attnCount > 0 && (
            <button
              type="button"
              className={`tk-chip tk-chip-attn ${onlyAttn ? 'active' : ''}`}
              onClick={() => setOnlyAttn((v) => !v)}
            >
              <AlertTriangle size={13} aria-hidden="true" />
              <span>{t('tasks.filter_attn', { n: attnCount })}</span>
            </button>
          )}
          {!project && knownProjects.length > 1 && (
            <Select
              className="tk-select-proj"
              value={projectFilter}
              onChange={(e) => setProjectFilter(e.target.value)}
              aria-label={t('tasks.field_project')}
            >
              <option value="">{t('tasks.all_projects')}</option>
              {knownProjects.map((p) => (
                <option key={p} value={p}>
                  {baseName(p)}
                </option>
              ))}
            </Select>
          )}
        </div>
        <div className="inline">
          <button type="button" className="btn btn-plain btn-icon" onClick={fetchBoard} aria-label={t('action.refresh')} title={t('action.refresh')}>
            <RefreshCw size={15} />
          </button>
          {embedded && (
            <Button size="sm" icon={Plus} onClick={() => setCreateOpen(true)}>
              {t('tasks.new_btn')}
            </Button>
          )}
        </div>
      </div>

      {loading && !board ? (
        <div className="tk-grid">
          {COLUMNS.map((c) => (
            <Skeleton key={c} height={180} />
          ))}
        </div>
      ) : totalCount === 0 && personFilter === 'all' && !onlyAttn ? (
        <Empty icon={Inbox} title={t('tasks.empty_title')}>
          <p>{t('tasks.empty_body')}</p>
          <Button icon={Plus} onClick={() => setCreateOpen(true)}>
            {t('tasks.new_btn')}
          </Button>
        </Empty>
      ) : (
        <>
          {/* 手机端四列切换标签 */}
          {narrow && (
            <div className="tk-col-tabs" role="tablist">
              {COLUMNS.map((col) => (
                <button
                  key={col}
                  type="button"
                  role="tab"
                  aria-selected={mobileCol === col}
                  className={`tk-col-tab ${mobileCol === col ? 'active' : ''}`}
                  onClick={() => setMobileCol(col)}
                >
                  <span>{t(`tasks.status_${col}`)}</span>
                  <span className="tk-col-tab-n">{columns[col].length}</span>
                </button>
              ))}
            </div>
          )}

          <div className="tk-grid">
            {COLUMNS.filter((col) => !narrow || col === mobileCol).map((col) => (
              <section key={col} className="tk-col" aria-label={t(`tasks.status_${col}`)}>
                <div className="tk-col-head">
                  <span className="tk-col-title">
                    <span className={`tk-dot tk-dot-${col}`} />
                    {t(`tasks.status_${col}`)}
                  </span>
                  <span className="tk-col-count">{columns[col].length}</span>
                </div>
                {columns[col].length === 0 ? (
                  <div className="tk-col-empty">{t('tasks.col_empty')}</div>
                ) : (
                  columns[col].map((card) => (
                    <TaskCardItem
                      key={card.id}
                      card={card}
                      members={members}
                      showProject={!project}
                      onOpenTask={(id) => setActiveTaskId(id)}
                      onOpenSession={openSession}
                    />
                  ))
                )}
              </section>
            ))}
          </div>
        </>
      )}

      <CreateTaskModal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        fixedProject={project}
        projects={knownProjects}
        members={members}
        me={me}
        client={client}
        onCreated={() => fetchBoard()}
      />

      <TaskDetailDrawer
        taskId={activeTaskId}
        open={Boolean(activeTaskId)}
        onClose={() => setActiveTaskId(null)}
        members={members}
        me={me}
        client={client}
        onChanged={() => fetchBoard()}
        onOpenSession={(sid, session) => {
          if (session) sessions?.rememberItem?.(session, device);
          setActiveTaskId(null);
          openSession(sid);
        }}
      />
    </div>
  );
}

/** 项目页“看板”标签（限定到单个项目目录，供 Wave 3 Project.jsx 直接挂载） */
export function ProjectTasksTab({ project, device }) {
  return <TasksBoard project={project} device={device} embedded />;
}

export default TasksBoard;
