// 团队首页（/，当成员数 >= 2 时显示；1 人时保持原有单人开始页，见设计稿 §6.5、§10）。
// 上半区“我的”：指给我的任务、等我验收的任务、等我回答的业务问题（ask_human）、我的会话。
// 下半区“全部项目”：零填报事实表——正在跑几个会话、几个在等人（卡在谁手里多久）、今日提交数与活跃分支、预览链接。
import {
  AlertTriangle,
  Bot,
  CheckCircle2,
  ClipboardCheck,
  ExternalLink,
  FileText,
  Folder,
  GitBranch,
  GitCommitHorizontal,
  HelpCircle,
  Kanban,
  MessageSquare,
  Play,
  RefreshCw,
  Send,
  Users,
  XCircle,
} from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from '../shared/api.js';
import { errorText } from '../shared/i18n.js';
import { can, memberName, useMe } from '../shared/me.jsx';
import { Link, useRouter } from '../shared/router.jsx';
import { Spinner, useToast } from '../shared/ui.jsx';
import { Avatar } from './Members.jsx';
import './TeamHome.css';

const enc = encodeURIComponent;

function formatStuck(t, ms) {
  const mins = Math.max(1, Math.floor((Number(ms) || 0) / 60000));
  if (mins < 60) return t('team_home.stuck_min', { count: mins });
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return t('team_home.stuck_hour', { count: hrs });
  return t('team_home.stuck_day', { count: Math.floor(hrs / 24) });
}

export default function TeamHome() {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const me = useMe();
  const toast = useToast();
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [busyId, setBusyId] = useState(null);
  const [answers, setAnswers] = useState({});

  const load = useCallback(async (quiet = false) => {
    if (!quiet) setLoading(true);
    try {
      const r = await api.get('/home/summary');
      setData(r);
    } catch (e) {
      if (!quiet) toast(errorText(t, e), 'error');
    } finally {
      setLoading(false);
    }
  }, [t, toast]);

  useEffect(() => {
    load();
    const id = setInterval(() => load(true), 15000);
    return () => clearInterval(id);
  }, [load]);

  const startTask = async (task) => {
    setBusyId(task.id);
    try {
      const r = await api.post(`/tasks/${enc(task.id)}/start`, {});
      toast(t('team_home.started_toast'));
      if (r?.session_id) navigate(`/s/${r.session_id}`);
      else load(true);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusyId(null);
    }
  };

  const reviewTask = async (task, approve) => {
    let feedback;
    if (!approve) {
      feedback = window.prompt(t('team_home.reject_prompt')) || '';
      if (!feedback.trim()) return;
    }
    setBusyId(task.id);
    try {
      await api.post(`/tasks/${enc(task.id)}/review`, { approve, feedback });
      toast(approve ? t('team_home.approved_toast') : t('team_home.rejected_toast'));
      load(true);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusyId(null);
    }
  };

  const replyAsk = async (q, answer) => {
    const text = (answer ?? answers[q.id] ?? '').trim();
    if (!text) return;
    setBusyId(q.id);
    try {
      await api.post(`/ask-human/${enc(q.id)}/reply`, { answer: text });
      setAnswers((prev) => ({ ...prev, [q.id]: '' }));
      toast(t('team_home.replied_toast'));
      load(true);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusyId(null);
    }
  };

  const member = me.member;
  const roleLabel = t(`mem.role.${me.role || 'member'}`);
  const myTasks = data?.my_tasks ?? [];
  const myReviews = data?.my_reviews ?? [];
  const myAsks = data?.my_ask_human ?? [];
  const mySessions = data?.my_sessions ?? [];
  const projects = data?.projects ?? [];

  return (
    <div className="thome">
      <header className="thome-head">
        <div className="thome-who">
          {member && <Avatar member={member} size={36} />}
          <div>
            <h1>{t('team_home.title')}</h1>
            <p className="muted small">
              {member?.name || me.member?.id || ''}
              <span className="thome-role badge">{roleLabel}</span>
              <span>{t('team_home.members_count', { count: me.members?.length || 1 })}</span>
            </p>
          </div>
        </div>
        <div className="thome-acts">
          <Link to="/tasks" className="btn btn-ghost btn-sm">
            <Kanban size={15} aria-hidden="true" />
            {t('team_home.go_board')}
          </Link>
          <Link to="/assistant" className="btn btn-ghost btn-sm">
            <Bot size={15} aria-hidden="true" />
            {t('team_home.go_assistant')}
          </Link>
          {can(me, 'admin') && (
            <Link to="/members" className="btn btn-ghost btn-sm">
              <Users size={15} aria-hidden="true" />
              {t('mem.title')}
            </Link>
          )}
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => load()} aria-label={t('action.refresh')}>
            <RefreshCw size={14} aria-hidden="true" />
          </button>
        </div>
      </header>

      {loading && !data ? (
        <div className="thome-loading">
          <Spinner size={22} />
        </div>
      ) : (
        <>
          <section className="thome-grid" aria-label={t('team_home.mine_section')}>
            {/* 指给我的任务 */}
            <div className="thome-card">
              <div className="thome-card-head">
                <h2>
                  <Kanban size={16} aria-hidden="true" />
                  {t('team_home.my_tasks')}
                  <span className="thome-cnt">{myTasks.length}</span>
                </h2>
                <Link to="/tasks" className="small muted">{t('team_home.view_all')}</Link>
              </div>
              {myTasks.length === 0 ? (
                <p className="thome-empty">{t('team_home.my_tasks_empty')}</p>
              ) : (
                <ul className="thome-list">
                  {myTasks.map((task) => (
                    <li key={task.id} className="thome-item">
                      <div className="thome-item-main">
                        <Link to={`/project?w=${enc(task.project)}&tab=board`} className="thome-item-title ellipsis">
                          {task.title}
                        </Link>
                        <span className="small muted ellipsis">
                          {t(`team_home.status_${task.status}`, { defaultValue: task.status })} · {task.project.split('/').filter(Boolean).pop() || task.project}
                        </span>
                      </div>
                      {task.status === 'todo' && can(me, 'new_chat') && (
                        <button
                          type="button"
                          className="btn btn-primary btn-xs"
                          disabled={busyId === task.id}
                          onClick={() => startTask(task)}
                        >
                          <Play size={12} aria-hidden="true" />
                          {t('team_home.start_btn')}
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </div>

            {/* 等我验收 / 等我回答 */}
            <div className="thome-card">
              <div className="thome-card-head">
                <h2>
                  <ClipboardCheck size={16} aria-hidden="true" />
                  {t('team_home.waiting_me')}
                  <span className="thome-cnt">{myReviews.length + myAsks.length}</span>
                </h2>
              </div>
              {myReviews.length === 0 && myAsks.length === 0 ? (
                <p className="thome-empty">{t('team_home.waiting_me_empty')}</p>
              ) : (
                <ul className="thome-list">
                  {myAsks.map((q) => (
                    <li key={q.id} className="thome-item thome-ask">
                      <div className="thome-item-main">
                        <span className="thome-item-title">
                          <HelpCircle size={13} aria-hidden="true" /> {q.question}
                        </span>
                        <span className="small muted">{t('team_home.asked_by', { who: memberName(me, q.asked_by) })}</span>
                        {q.options?.length > 0 && (
                          <div className="thome-opts">
                            {q.options.map((opt) => (
                              <button
                                key={opt}
                                type="button"
                                className="btn btn-ghost btn-xs"
                                disabled={busyId === q.id}
                                onClick={() => replyAsk(q, opt)}
                              >
                                {opt}
                              </button>
                            ))}
                          </div>
                        )}
                        <div className="thome-reply">
                          <input
                            type="text"
                            value={answers[q.id] || ''}
                            onChange={(e) => setAnswers((p) => ({ ...p, [q.id]: e.target.value }))}
                            onKeyDown={(e) => e.key === 'Enter' && replyAsk(q)}
                            placeholder={t('team_home.reply_placeholder')}
                          />
                          <button
                            type="button"
                            className="btn btn-primary btn-xs"
                            disabled={busyId === q.id || !(answers[q.id] || '').trim()}
                            onClick={() => replyAsk(q)}
                            aria-label={t('tasks.comment_send')}
                          >
                            <Send size={12} aria-hidden="true" />
                          </button>
                        </div>
                      </div>
                    </li>
                  ))}
                  {myReviews.map((task) => (
                    <li key={task.id} className="thome-item">
                      <div className="thome-item-main">
                        <Link to={`/project?w=${enc(task.project)}&tab=board`} className="thome-item-title ellipsis">
                          {task.title}
                        </Link>
                        {task.summary && <span className="small muted ellipsis">{task.summary}</span>}
                        {task.preview_url && (
                          <a href={task.preview_url} target="_blank" rel="noreferrer" className="small thome-link">
                            <ExternalLink size={11} aria-hidden="true" /> {t('team_home.preview')}
                          </a>
                        )}
                      </div>
                      <div className="thome-review-acts">
                        <button type="button" className="btn btn-primary btn-xs" disabled={busyId === task.id} onClick={() => reviewTask(task, true)}>
                          <CheckCircle2 size={12} aria-hidden="true" />
                          {t('team_home.approve_btn')}
                        </button>
                        <button type="button" className="btn btn-ghost btn-xs" disabled={busyId === task.id} onClick={() => reviewTask(task, false)}>
                          <XCircle size={12} aria-hidden="true" />
                          {t('team_home.reject_btn')}
                        </button>
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </div>

            {/* 我的会话 */}
            <div className="thome-card">
              <div className="thome-card-head">
                <h2>
                  <MessageSquare size={16} aria-hidden="true" />
                  {t('team_home.my_sessions')}
                  <span className="thome-cnt">{mySessions.length}</span>
                </h2>
              </div>
              {mySessions.length === 0 ? (
                <p className="thome-empty">{t('team_home.my_sessions_empty')}</p>
              ) : (
                <ul className="thome-list">
                  {mySessions.slice(0, 8).map((s) => (
                    <li key={s.id} className="thome-item">
                      <Link to={`/s/${s.id}`} className="thome-item-main">
                        <span className="thome-item-title ellipsis">{s.name}</span>
                        <span className="small muted ellipsis">{s.workdir.split('/').filter(Boolean).pop() || s.workdir}</span>
                      </Link>
                      <span className={`badge ${s.state === 'attn' ? 'badge-warn' : s.running ? 'badge-brand' : ''}`}>
                        {t(`sess.state.${s.state}`, { defaultValue: s.state })}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </section>

          {/* 全部项目（零填报事实） */}
          <section className="thome-projects" aria-label={t('team_home.all_projects')}>
            <div className="thome-card-head">
              <h2>
                <Folder size={16} aria-hidden="true" />
                {t('team_home.all_projects')}
                <span className="thome-cnt">{projects.length}</span>
              </h2>
              <span className="small muted">{t('team_home.facts_hint')}</span>
            </div>

            {projects.length === 0 ? (
              <p className="thome-empty">{t('team_home.projects_empty')}</p>
            ) : (
              <div className="thome-proj-table">
                {projects.map((p) => (
                  <div key={p.path} className="thome-proj-row">
                    <Link to={`/project?w=${enc(p.path)}`} className="thome-proj-name">
                      {p.doc_mode ? <FileText size={16} aria-hidden="true" /> : <Folder size={16} aria-hidden="true" />}
                      <div className="ellipsis">
                        <strong className="ellipsis">{p.name}</strong>
                        <span className="mono small muted ellipsis">{p.path}</span>
                      </div>
                    </Link>

                    <div className="thome-proj-facts">
                      <span className="thome-fact" title={t('team_home.running_label')}>
                        <span className={`thome-dot ${p.running_sessions > 0 ? 'on' : ''}`} />
                        {t('team_home.running_count', { count: p.running_sessions })}
                      </span>

                      {p.waiting_sessions.length > 0 ? (
                        <Link
                          to={`/s/${p.waiting_sessions[0].session_id}`}
                          className="thome-fact thome-fact-warn"
                          title={p.waiting_sessions.map((w) => `${w.owner_name}: ${w.title}`).join('\n')}
                        >
                          <AlertTriangle size={13} aria-hidden="true" />
                          {t('team_home.waiting_stuck', {
                            count: p.waiting_sessions.length,
                            who: p.waiting_sessions[0].owner_name,
                            dur: formatStuck(t, p.waiting_sessions[0].stuck_ms),
                          })}
                        </Link>
                      ) : (
                        <span className="thome-fact muted">{t('team_home.waiting_zero')}</span>
                      )}

                      {p.active_branch && (
                        <span className="thome-fact">
                          <GitBranch size={13} aria-hidden="true" />
                          <span className="mono">{p.active_branch}</span>
                          <GitCommitHorizontal size={13} aria-hidden="true" />
                          {t('team_home.today_commits', { count: p.today_commits })}
                        </span>
                      )}

                      {p.preview_url && (
                        <a href={p.preview_url} target="_blank" rel="noreferrer" className="thome-fact thome-link">
                          <ExternalLink size={13} aria-hidden="true" />
                          {t('team_home.preview')}
                        </a>
                      )}
                    </div>

                    <div className="thome-proj-links">
                      <Link to={`/project?w=${enc(p.path)}&tab=board`} className="btn btn-plain btn-xs">
                        {t('proj.tab_board')}
                      </Link>
                      <Link to={`/project?w=${enc(p.path)}&tab=docs`} className="btn btn-plain btn-xs">
                        {t('proj.tab_docs')}
                      </Link>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </section>
        </>
      )}
    </div>
  );
}
