// 云端空间工作台（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md）：
// 统一承载项目、任务看板/我的待办、云端档案柜(文档/原型/AI 备忘录)、共享云机池、成员花名册与模型预算用量，以及跨项目搜索。
// 全程使用大白话，不出现 RLS / CAS / GUC / Drain / Taint 等内部术语；所有下拉复用 Select，确认用 useConfirm，复制失败走 showManualCopy。
import {
  BookOpen,
  Building2,
  CheckCircle2,
  Cloud,
  Copy,
  Download,
  ExternalLink,
  FileCode2,
  FileUp,
  FolderKanban,
  KeyRound,
  ListTodo,
  Lock,
  Play,
  Plug,
  Plus,
  RotateCcw,
  Search,
  Share2,
  Sparkles,
  Trash2,
  UserPlus,
  Users,
  Wallet,
} from 'lucide-react';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus } from '../App.jsx';
import { archiveSupported, artifactView, belongsToTeam, canPublish, privateWork, publishArtifact } from '../shared/artifactFlow.js';
import { copyText, showManualCopy } from '../shared/chatCopy.js';
import { consoleHost } from '../shared/consoleHost.js';
import { errorText } from '../shared/i18n.js';
import { Link, useRouter } from '../shared/router.jsx';
import Select from '../shared/Select.jsx';
import ShareModal from '../shared/ShareModal.jsx';
import { personalSpace, projectChoice, spaceApi, useSpace, validRevision } from '../shared/spaceApi.js';
import SpaceSwitcher from '../shared/SpaceSwitcher.jsx';
import { Button, Card, Empty, ErrorNote, Note, Skeleton, Switch, useConfirm, useToast } from '../shared/ui.jsx';

const TASK_COLS = ['todo', 'in_progress', 'in_review', 'done'];
const ARTIFACT_KINDS = ['all', 'doc', 'prototype', 'memory', 'file'];

function fmtUsd(micro) {
  const n = Number(micro || 0) / 1_000_000;
  return `$${n.toFixed(n >= 10 ? 2 : 3)}`;
}

async function copyOrFallback(text, toast, okMsg) {
  if (!text) return;
  if (await copyText(text)) toast(okMsg);
  else showManualCopy(text);
}

/** 未登录或尚未加入任何云端组织时的温和引导。 */
function SpaceOnboarding({ loggedIn, onCreated }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);

  const create = async (ev) => {
    ev.preventDefault();
    if (!name.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.createOrg({ name: name.trim() });
      setName('');
      toast(t('space.org_created'));
      onCreated?.();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  if (!loggedIn) {
    return (
      <div className="cloud-space shell stack">
        <Card title={t('space.title')} sub={t('space.guest_sub')}>
          <Note kind="info">{t('space.guest_note')}</Note>
          <div className="inline" style={{ marginTop: 12 }}>
            <Link to="/account" className="btn btn-primary">
              {t('space.go_login')}
            </Link>
          </div>
        </Card>
      </div>
    );
  }

  return (
    <div className="cloud-space shell stack">
      <Card title={t('space.create_org_title')} sub={t('space.create_org_sub')}>
        <form className="inline" onSubmit={create}>
          <input
            className="grow"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={t('space.org_name_placeholder')}
            maxLength={64}
          />
          <Button type="submit" icon={Plus} busy={busy} disabled={!name.trim()}>
            {t('space.create_org_btn')}
          </Button>
        </form>
        <ErrorNote error={error} />
      </Card>
    </div>
  );
}

/** 项目页：项目列表 + 新建项目 + 统一「分享与权限」弹窗入口。 */
function ProjectsTab({ orgKey, teamId, teams, readOnly, projects, loading, onReload, unavailable }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState('');
  const [vis, setVis] = useState('private');
  const [repo, setRepo] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const [sharing, setSharing] = useState(null);

  const create = async (ev) => {
    ev.preventDefault();
    if (busy || loading || unavailable || readOnly || !name.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.createProject(orgKey, {
        team_id: teamId,
        name: name.trim(),
        visibility: vis,
        repo_url: repo.trim() || undefined,
      });
      setName('');
      setVis('private');
      setRepo('');
      setCreating(false);
      toast(t('space.project_created'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  if (unavailable) return null;
  return (
    <div className="stack">
      <div className="between">
        <span className="small muted">{t('space.projects_hint')}</span>
        {!readOnly && (
          <Button variant="primary" icon={Plus} onClick={() => { setVis('private'); setCreating((v) => !v); }}>
            {t('space.new_project')}
          </Button>
        )}
      </div>

      {creating && !readOnly && (
        <Card title={t('space.new_project')}>
          <form className="stack" onSubmit={create}>
            <div className="space-form-grid">
              <input value={name} disabled={busy} onChange={(e) => setName(e.target.value)} placeholder={t('space.project_name_placeholder')} maxLength={80} autoFocus />
              <Select
                value={vis}
                disabled={busy}
                onChange={(e) => setVis(e.target.value)}
                aria-label={t('share_modal.scope_label')}
                options={[
                  ['private', t('share_modal.vis_private')],
                  ['team', t('share_modal.vis_team')],
                  ['org', t('share_modal.vis_org')],
                ]}
              />
              <input value={repo} disabled={busy} onChange={(e) => setRepo(e.target.value)} placeholder={t('space.project_repo_placeholder')} />
            </div>
            <ErrorNote error={error} />
            <div className="inline">
              <Button type="submit" busy={busy} disabled={!name.trim() || loading}>
                {t('action.save')}
              </Button>
              <Button variant="ghost" onClick={() => { setVis('private'); setCreating(false); }}>
                {t('action.cancel')}
              </Button>
            </div>
          </form>
        </Card>
      )}

      {loading ? (
        <Skeleton height={110} />
      ) : !projects.length ? (
        <Empty icon={FolderKanban} title={t('space.projects_empty')}>
          <p className="small muted">{t('space.projects_empty_hint')}</p>
        </Empty>
      ) : (
        <div className="space-card-grid">
          {projects.map((p) => (
            <section key={p.public_id || p.id} className="card space-item-card">
              <div className="between" style={{ gap: 8 }}>
                <b className="ellipsis">{p.name}</b>
                <span className="badge">
                  {p.visibility === 'private' && <Lock size={11} aria-hidden="true" />}
                  {t(`share_modal.vis_${p.visibility || 'private'}`)}
                </span>
              </div>
              {p.repo_url && <div className="small muted ellipsis">{p.repo_url}</div>}
              <div className="between" style={{ marginTop: 10 }}>
                <span className="small muted">
                  {p.doc_mode === 'git' ? t('space.doc_git') : t('space.doc_cloud')}
                </span>
                {!personalSpace && !readOnly && <Button variant="ghost" icon={Share2} onClick={() => setSharing(p)}>
                  {t('space.share_btn')}
                </Button>}
              </div>
            </section>
          ))}
        </div>
      )}

      <ShareModal
        open={!readOnly && Boolean(sharing)}
        onClose={() => setSharing(null)}
        orgKey={orgKey}
        project={sharing}
        teams={teams}
        currentTeamId={teamId}
        onSaved={onReload}
      />
    </div>
  );
}

/** 任务看板与全公司「我的待办」：新建、派发执行、验收通过、打回修改。 */
function TasksTab({ orgKey, teamId, teamName, isTodos, readOnly, projects, nodes, tasks, loading, onReload, unavailable }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const [title, setTitle] = useState('');
  const [selection, setSelection] = useState('');
  const [nodeId, setNodeId] = useState('');
  const [busyId, setBusyId] = useState('');
  const [error, setError] = useState(null);

  useEffect(() => { setSelection(''); }, [orgKey, teamId]);
  // A missing selection means private work. A stale, non-empty reference
  // must be resolved explicitly, never silently reassigned to another scope.
  const project = projects.find((p) => projectChoice(p) === selection);
  const projectReady = !selection || validRevision(project?.version);
  const online = nodes.filter((n) => n.online && !n.draining);
  const targetReady = !nodeId || online.some((n) => String(n.public_id || n.id) === nodeId);
  const dispatchState = useRef(null);
  useLayoutEffect(() => {
    dispatchState.current = readOnly || loading || unavailable || !targetReady ? null : { tasks, nodeId };
    return () => { dispatchState.current = null; };
  }, [readOnly, loading, unavailable, tasks, nodeId, targetReady]);

  const create = async (ev) => {
    ev.preventDefault();
    if (!title.trim() || !projectReady || loading || busyId || readOnly || unavailable) return;
    setBusyId('new');
    setError(null);
    try {
      await spaceApi.createTask(orgKey, {
        team_id: teamId,
        project_id: project?.public_id || project?.id,
        project_version: project?.version,
        title: title.trim(),
      });
      setTitle('');
      setSelection('');
      toast(t('space.task_created'));
      onReload();
    } catch (e) {
      setError(e);
      if (e.code === 'WORK_CHANGED') onReload();
    } finally {
      setBusyId('');
    }
  };

  const act = async (id, fn, okMsg) => {
    if (busyId || loading || readOnly || unavailable || consoleHost.access?.blocked()) return;
    setBusyId(String(id));
    setError(null);
    try {
      await fn();
      toast(okMsg);
      onReload();
    } catch (e) {
      setError(e);
      toast(errorText(t, e), 'error');
    } finally {
      setBusyId('');
    }
  };

  const dispatch = async (task) => {
    if (busyId || !dispatchState.current || personalSpace || isTodos) return;
    const id = task.public_id || task.id;
    const lease = consoleHost.mutationLease?.() ?? (() => true);
    const current = () => {
      const state = dispatchState.current;
      return state?.nodeId === nodeId && lease() && state.tasks.some((row) =>
        (row.public_id || row.id) === id && row.status === 'todo' &&
        row.version === task.version && row.project_version === task.project_version);
    };
    if (!current()) return;
    setBusyId(String(id));
    setError(null);
    try {
      const target = await spaceApi.taskTarget(orgKey, id, nodeId);
      if (!current()) return setError({ code: 'WORK_CHANGED' });
      const ok = await confirm({
        title: t('space.dispatch_confirm'),
        body: t('space.dispatch_body', {
          team: teamName, task: task.title,
          device: target.name ? target.name + ' (' + target.device_public_id + ')' : target.device_public_id,
        }),
        confirm: t('space.dispatch_send'),
      });
      if (!ok) return;
      if (!current()) return setError({ code: 'WORK_CHANGED' });
      await spaceApi.dispatchTask(orgKey, id, {
        device_id: target.device_public_id, task_version: task.version, project_version: task.project_version,
      });
      if (lease()) toast(t('space.task_dispatched'));
      onReload();
    } catch (e) {
      setError(e);
      if (e.code !== 'WORK_NO_DEVICE') onReload();
    } finally {
      setBusyId('');
    }
  };

  const reject = async (task) => {
    const note = await confirm({
      title: t('space.reject_title'),
      body: t('space.reject_body', { title: task.title }),
      input: { placeholder: t('space.reject_placeholder'), required: true },
      confirm: t('space.reject_btn'),
      danger: true,
    });
    if (!note) return;
    await act(task.public_id || task.id, () => spaceApi.rejectTask(orgKey, task.public_id || task.id, { note }), t('space.task_rejected'));
  };

  const grouped = useMemo(() => {
    const map = Object.fromEntries(TASK_COLS.map((c) => [c, []]));
    for (const item of tasks) {
      const col = map[item.status] ? item.status : 'todo';
      map[col].push(item);
    }
    return map;
  }, [tasks]);

  if (unavailable) return null;
  return (
    <div className="stack">
      {!isTodos && !readOnly && (
        <form className="card space-inline-form" onSubmit={create}>
          <input className="grow" value={title} disabled={busyId === 'new'} onChange={(e) => setTitle(e.target.value)} placeholder={t('space.task_placeholder')} maxLength={160} />
          <Select
            value={selection}
            disabled={busyId === 'new' || loading}
            onChange={(e) => setSelection(e.target.value)}
            aria-label={t('space.tab_projects')}
            options={[
              ...(!projectReady ? [[selection, t('space.project_unavailable'), { disabled: true }]] : []),
              ['', t('share_modal.vis_private')],
              ...projects.map((p) => [projectChoice(p), p.name + ' · ' + t(`share_modal.vis_${p.visibility || 'private'}`),
                { disabled: !validRevision(p.version) }]),
            ]}
          />
          <Button type="submit" icon={Plus} busy={busyId === 'new'} disabled={!title.trim() || !projectReady || loading || !!busyId}>
            {t('space.new_task')}
          </Button>
        </form>
      )}

      {!personalSpace && (nodes.length > 0 || nodeId) && !readOnly && (
        <div className="inline small muted">
          <span>{t('space.dispatch_node_label')}</span>
          <Select
            value={nodeId}
            disabled={!!busyId}
            onChange={(e) => setNodeId(e.target.value)}
            aria-label={t('space.dispatch_node_label')}
            options={[
              ...(!targetReady ? [[nodeId, t('space.device_unavailable'), { disabled: true }]] : []),
              ['', t('space.dispatch_auto')],
              ...online.map((n) => [String(n.public_id || n.id), `☁️ ${n.name}`]),
            ]}
          />
        </div>
      )}

      <ErrorNote error={error} />

      {loading ? (
        <Skeleton height={160} />
      ) : !tasks.length ? (
        <Empty icon={ListTodo} title={isTodos ? t('space.todos_empty') : t('space.tasks_empty')}>
          {isTodos ? <p className="small muted">{t('space.todos_empty_hint')}</p> :
            !readOnly && projects.length > 0 && <p className="small muted">{t(personalSpace ? 'space.personal_tasks_hint' : 'space.tasks_empty_hint')}</p>}
        </Empty>
      ) : (
        <div className="space-kanban">
          {TASK_COLS.map((col) => (
            <section key={col} className="space-col">
              <header className="space-col-head">
                <b>{t(`space.task_status.${col}`)}</b>
                <span className="badge">{grouped[col].length}</span>
              </header>
              <div className="space-col-list">
                {grouped[col].map((task) => {
                  const tid = task.public_id || task.id;
                  const working = busyId === String(tid);
                  return (
                    <article key={tid} className="space-task-card">
                      <div className="space-task-title">{task.title}</div>
                      {(task.project_name || task.visibility) && <div className="small muted">
                        {[task.project_name, task.visibility && t(`share_modal.vis_${task.visibility}`)].filter(Boolean).join(' · ')}
                      </div>}
                      <div className="space-task-acts">
                        {!personalSpace && !readOnly && col === 'todo' && (
                          <Button
                            variant="ghost"
                            icon={Play}
                            busy={working}
                            disabled={!!busyId || !targetReady || !validRevision(task.version) || !validRevision(task.project_version)}
                            onClick={() => dispatch(task)}
                          >
                            {t('space.dispatch_btn')}
                          </Button>
                        )}
                        {!personalSpace && !readOnly && col === 'in_review' && (
                          <>
                            <Button
                              variant="primary"
                              icon={CheckCircle2}
                              busy={working}
                              onClick={() => act(tid, () => spaceApi.approveTask(orgKey, tid, {}), t('space.task_approved'))}
                            >
                              {t('space.approve_btn')}
                            </Button>
                            <Button variant="ghost" icon={RotateCcw} busy={working} onClick={() => reject(task)}>
                              {t('space.reject_btn')}
                            </Button>
                          </>
                        )}
                      </div>
                    </article>
                  );
                })}
              </div>
            </section>
          ))}
        </div>
      )}
    </div>
  );
}

/** 统一内容成果（文档 / 可点击原型 / AI 备忘录 / 文件）。 */
function ArtifactsTab({ orgKey, teamId, team, readOnly, artifacts, archive, loading, listError, onReload }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [kind, setKind] = useState('all');
  const [creating, setCreating] = useState(false);
  const [title, setTitle] = useState('');
  const [newKind, setNewKind] = useState('doc');
  const [content, setContent] = useState('');
  const [busy, setBusy] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [receipts, setReceipts] = useState({});
  const [notice, setNotice] = useState('');
  const [chosen, setChosen] = useState(null);
  const [picking, setPicking] = useState(false);
  const [preview, setPreview] = useState(null);
  const closePreview = useCallback(() => setPreview(null), []);
  const stillListed = preview && !listError && artifacts.some((art) => {
    if ((art.public_id || art.id) !== preview.id || art.version_no !== preview.number) return false;
    const view = artifactView(art);
    return view.staticVersion === preview.version && view.preview === preview.link;
  });
  useLayoutEffect(() => {
    if (preview && !stillListed) {
      setPreview(null);
      setNotice(t('space.preview_changed'));
    }
  }, [preview, stillListed, t]);
  const fileInputRef = useRef(null);
  const pending = useRef(null);
  const picker = useRef(null);
  const writable = !readOnly && !!teamId && canPublish(team);
  const supported = !!archive && archiveSupported(spaceApi.base, archive.capabilities);
  const ready = writable && supported && !loading && !listError;
  const available = useRef(false);
  useLayoutEffect(() => { available.current = writable && supported; }, [writable, supported]);
  // A late response may belong to a different account or team. Unmounting
  // invalidates any remaining steps, including a native file picker.
  useLayoutEffect(() => () => {
    pending.current = null;
    picker.current = null;
  }, []);

  const list = useMemo(() => (kind === 'all' ? artifacts : artifacts.filter((a) => a.kind === kind)), [artifacts, kind]);

  const publish = async (draft) => {
    if (!ready || pending.current || !draft.title) return;
    const valid = consoleHost.mutationLease?.() ?? (() => true);
    if (!valid()) return;
    const request = {};
    pending.current = request;
    const current = () => request === pending.current && valid() && available.current;
    const progress = draft.file ? setUploading : setBusy;
    progress(true);
    setNotice('');
    if (draft.file) setChosen(null);
    const result = await publishArtifact(spaceApi, { ...draft, org: orgKey, teamId, capabilities: archive.capabilities }, current);
    if (pending.current !== request) return;
    pending.current = null;
    progress(false);
    if (!valid()) {
      setNotice(t('space.art_check'));
      return;
    }
    if (result.failed) {
      const { error, failed } = result;
      const rejectedSize = error?.status === 413 || (error?.params?.field === 'body' &&
        ['too_large', 'too_long'].includes(error.params.rule));
      if (failed === 'empty') return setNotice(t('space.art_empty_file'));
      if (failed === 'textSize') return setNotice(t('space.art_text_size'));
      if (failed === 'size') {
        const bytes = spaceApi.base === '/api/cloud' ? archive.capabilities.device_max_upload_bytes : archive.capabilities.max_upload_bytes;
        const limit = bytes % 1048576 === 0 ? (bytes / 1048576) + ' MiB' : bytes.toLocaleString() + ' B';
        return setNotice(t('space.art_size_limit', { limit }));
      }
      if (failed === 'upload' && rejectedSize) return setNotice(t('space.art_size'));
      if (failed === 'version') setNotice(t('space.art_version_failed'));
      else if (error?.status === 403) setNotice(t('space.art_denied'));
      else setNotice(t('space.art_check'));
      onReload();
      return;
    }
    if (result.version) setReceipts((prev) => ({ ...prev, [result.id]: result.version }));
    if (!draft.file) {
      setTitle('');
      setContent('');
      setCreating(false);
    }
    setKind('all');
    toast(t(draft.file ? 'space.file_uploaded' : 'space.artifact_created'));
    onReload();
  };

  const create = (ev) => {
    ev.preventDefault();
    void publish({ kind: newKind, title: title.trim(), content });
  };

  const handleUpload = (ev) => {
    const file = ev.target.files?.[0];
    ev.target.value = '';
    const valid = picker.current;
    picker.current = null;
    setPicking(false);
    if (!file || !valid) return;
    const draft = { file, kind: /\.html?$/i.test(file.name) ? 'prototype' : 'file', title: file.name };
    // Mobile pickers can hide the page. Wait for a fresh manual action in
    // this same account and team instead of reopening the picker in a loop.
    if (!valid() || !ready) return setChosen(draft);
    void publish(draft);
  };

  return (
    <div className="stack">
      <div className="between" style={{ gap: 8, flexWrap: 'wrap' }}>
        <div className="space-chips" role="tablist" aria-label={t('space.tab_artifacts')}>
          {ARTIFACT_KINDS.map((k) => (
            <button key={k} type="button" className={`space-chip ${kind === k ? 'active' : ''}`} onClick={() => setKind(k)}>
              {t(`space.art_kind.${k}`)}
            </button>
          ))}
        </div>
        {/* Keep the chooser attached while returning to a covered page. */}
        {writable && (supported || picking) && (
          <input
            ref={fileInputRef}
            type="file"
            hidden
            onChange={handleUpload}
            onCancel={() => { picker.current = null; setPicking(false); }}
          />
        )}
        {writable && supported && (
          <span className="inline space-archive-actions">
            <Button variant="secondary" icon={FileUp} busy={uploading} disabled={busy || !ready || !!chosen} onClick={() => {
              setPicking(true);
              picker.current = consoleHost.mutationLease?.() ?? (() => true);
              fileInputRef.current?.click();
            }}>
              {t('space.upload_file_btn')}
            </Button>
            <Button variant="primary" icon={Plus} disabled={busy || uploading || !ready} onClick={() => setCreating((v) => !v)}>
              {t('space.new_artifact')}
            </Button>
          </span>
        )}
      </div>

      {!readOnly && !writable && <Note>{t(teamId ? 'space.art_view_only' : 'space.art_select_team')}</Note>}
      {archive && !supported && <Note>{t('space.art_legacy')} <Button variant="ghost" onClick={onReload}>{t('space.reload')}</Button></Note>}
      {writable && supported && <span className="small muted"><Lock size={12} aria-hidden="true" /> {t('space.private_archive')}</span>}
      {chosen && writable && supported && (
        <Note>
          <p style={{ overflowWrap: 'anywhere' }}>{t('space.art_confirm', { name: chosen.title, team: team.name || team.slug })}</p>
          <div className="inline">
            <Button disabled={!ready || busy || uploading} onClick={() => void publish(chosen)}>{t('space.art_upload')}</Button>
            <Button variant="ghost" onClick={() => setChosen(null)}>{t('action.cancel')}</Button>
          </div>
        </Note>
      )}
      {(notice || listError) && (
        <Note kind="error">
          <div>{notice}</div>
          {listError && <div>{t('space.art_list_failed')} {errorText(t, listError)}</div>}
          <Button variant="ghost" size="sm" busy={loading} onClick={() => { setNotice(''); onReload(); }}>
            {t('space.art_reload')}
          </Button>
        </Note>
      )}

      {creating && writable && (
        <Card title={t('space.new_artifact')}>
          <form className="stack" onSubmit={create}>
            <div className="space-form-grid">
              <input value={title} disabled={busy} onChange={(e) => setTitle(e.target.value)} placeholder={t('space.art_title_placeholder')} maxLength={120} autoFocus />
              <Select
                value={newKind}
                disabled={busy}
                onChange={(e) => setNewKind(e.target.value)}
                aria-label={t('space.art_kind_label')}
                options={[
                  ['doc', t('space.art_kind.doc')],
                  ['prototype', t('space.art_kind.prototype')],
                  ['memory', t('space.art_kind.memory')],
                  ['file', t('space.art_kind.file')],
                ]}
              />
            </div>
            <textarea rows={4} value={content} disabled={busy} onChange={(e) => setContent(e.target.value)} placeholder={t('space.art_content_placeholder')} />
            <div className="inline">
              <Button type="submit" busy={busy} disabled={!ready || uploading || !title.trim()}>
                {t('action.save')}
              </Button>
              <Button variant="ghost" disabled={busy} onClick={() => setCreating(false)}>
                {t('action.cancel')}
              </Button>
            </div>
          </form>
        </Card>
      )}

      {listError ? null : loading ? (
        <Skeleton height={120} />
      ) : !list.length ? (
        <Empty icon={BookOpen} title={t('space.artifacts_empty')}>
          <p className="small muted">{t('space.artifacts_empty_hint')}</p>
        </Empty>
      ) : (
        <div className="space-card-grid">
          {list.map((art) => {
            const aid = art.public_id || art.id;
            const { preview: previewUrl, staticVersion, sha: blobSha, filename: dlName, versionNo, original, unavailable } = artifactView(art, receipts[aid]);
            const dlUrl = supported && blobSha ? spaceApi.blobUrl(orgKey, blobSha, dlName, spaceApi.base, art) : '';
            return (
              <section key={aid} className="card space-item-card space-archive-card">
                <div className="between" style={{ gap: 8 }}>
                  <span className="inline">
                    {art.kind === 'prototype' ? <FileCode2 size={15} aria-hidden="true" /> : art.kind === 'memory' ? <Sparkles size={15} aria-hidden="true" /> : <BookOpen size={15} aria-hidden="true" />}
                    <b className="ellipsis" title={art.title}>{art.title}</b>
                  </span>
                  <span className="badge">
                    {art.visibility === 'private' && <Lock size={12} aria-label={t('share_modal.vis_private')} />}
                    {t(`space.art_kind.${art.kind || 'doc'}`)}
                    {versionNo && <span>v{versionNo}</span>}
                  </span>
                </div>
                {art.summary && <p className="small muted" style={{ margin: '6px 0 0' }}>{art.summary}</p>}
                <div className="between" style={{ marginTop: 10, gap: 6, flexWrap: 'wrap' }}>
                  {!versionNo && <span className="small muted">{unavailable ? t('space.art_unavailable') :
                    art.current_version_id === null && blobSha ? t('space.art_unpublished') : t('space.art_ready')}</span>}
                  <span className="inline space-archive-links" style={{ gap: 6 }}>
                    {supported && staticVersion && consoleHost.ArtifactPreview && (
                      <Button variant="secondary" size="sm" onClick={() => setPreview({
                        id: aid, version: staticVersion, number: versionNo, title: art.title, link: previewUrl,
                      })}>{t('space.static_preview')}</Button>
                    )}
                    {previewUrl && (
                      <a className="btn btn-ghost" href={previewUrl} target="_blank" rel="noopener noreferrer">
                        <ExternalLink size={14} aria-hidden="true" />
                        {t('space.open_preview')}
                      </a>
                    )}
                    {dlUrl && (
                      <a className="btn btn-ghost" href={dlUrl} download={dlName}>
                        <Download size={14} aria-hidden="true" />
                        {t(original ? 'space.art_original' : 'space.download_file')}
                      </a>
                    )}
                  </span>
                </div>
              </section>
            );
          })}
        </div>
      )}
      {stillListed && consoleHost.ArtifactPreview && (
        <consoleHost.ArtifactPreview org={orgKey} item={preview} close={closePreview} reload={onReload} />
      )}
    </div>
  );
}

/** 共享云机池管理：生成 LLS- 密钥、看在线云机、打标签、授权团队、空闲后自动更新。 */
function NodesTab({ orgKey, orgSlug, teams, readOnly, nodes, loading, onReload }) {
  const { t } = useTranslation();
  const toast = useToast();
  const [newKey, setNewKey] = useState('');
  const [keyLabel, setKeyLabel] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);

  const makeKey = async (ev) => {
    ev.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const r = await spaceApi.createNodeKey(orgKey, { label: keyLabel.trim() || undefined });
      const key = r?.key || r?.token || '';
      setNewKey(key);
      setKeyLabel('');
      if (key) await copyOrFallback(key, toast, t('space.key_created_copied'));
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  const patchNode = async (node, patch, msg) => {
    setBusy(true);
    setError(null);
    try {
      await spaceApi.updateNode(orgKey, node.public_id || node.id, patch);
      toast(msg);
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      {!readOnly && (
        <Card title={t('space.nodes_key_title')} sub={t('space.nodes_key_sub')}>
          <form className="inline" onSubmit={makeKey}>
            <input className="grow" value={keyLabel} onChange={(e) => setKeyLabel(e.target.value)} placeholder={t('space.nodes_key_placeholder')} maxLength={64} />
            <Button type="submit" icon={KeyRound} busy={busy}>
              {t('space.nodes_key_btn')}
            </Button>
          </form>
          {newKey && (
            <Note kind="ok">
              <div className="between" style={{ gap: 8 }}>
                <code className="ellipsis">{newKey}</code>
                <Button variant="ghost" icon={Copy} onClick={() => copyOrFallback(newKey, toast, t('action.copied'))}>
                  {t('action.copy')}
                </Button>
              </div>
              <div className="small muted" style={{ marginTop: 4 }}>{t('space.nodes_key_usage')}</div>
            </Note>
          )}
          <ErrorNote error={error} />
        </Card>
      )}

      {loading ? (
        <Skeleton height={120} />
      ) : !nodes.length ? (
        <Empty icon={Cloud} title={t('space.nodes_empty')}>
          <p className="small muted">{t('space.nodes_empty_hint')}</p>
        </Empty>
      ) : (
        <div className="stack">
          {nodes.map((node) => {
            const nid = node.public_id || node.id;
            const hostUrl = node.org_host_url || (orgSlug && location.hostname ? `https://org--${orgSlug}.${location.hostname.replace(/^[^.]+\./, '')}` : '');
            const allowedIds = Array.isArray(node.allowed_team_ids) ? node.allowed_team_ids.map(String) : [];
            const labels = Array.isArray(node.labels) ? node.labels : [];
            return (
              <section key={nid} className="card space-node-row">
                <div className="between" style={{ gap: 10 }}>
                  <span className="inline">
                    <span className={`dot ${node.online ? 'on' : ''}`} aria-hidden="true" />
                    <b>☁️ {node.name || nid}</b>
                    <span className="badge">{node.isolation_mode === 'docker' ? t('space.iso_docker') : t('space.iso_native')}</span>
                    {node.draining && <span className="badge">{t('space.node_update_idle')}</span>}
                  </span>
                  {hostUrl && node.online && (
                    <a className="btn btn-ghost" href={hostUrl} target="_blank" rel="noopener noreferrer">
                      <ExternalLink size={14} aria-hidden="true" />
                      {t('space.open_cloud_node')}
                    </a>
                  )}
                </div>
                <div className="small muted" style={{ marginTop: 6 }}>
                  {[
                    node.online ? t('devices.online') : t('devices.offline'),
                    t('space.node_runs', { count: (node.running_runs || []).length }),
                    labels.length ? labels.join(' · ') : null,
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </div>
                {!readOnly && (
                  <div className="space-node-controls">
                    {teams.length > 0 && (
                      <Select
                        value=""
                        placeholder={t('space.node_authorize_team')}
                        aria-label={t('space.node_authorize_team')}
                        onChange={(e) => {
                          const v = Number(e.target.value);
                          if (!Number.isFinite(v)) return;
                          const cur = allowedIds.map(Number).filter(Number.isFinite);
                          const next = cur.includes(v) ? cur.filter((x) => x !== v) : [...cur, v];
                          patchNode(node, { allowed_team_ids: next }, t('common.saved'));
                        }}
                        options={teams.map((tm) => {
                          const tid = String(tm.numeric_id ?? tm.id);
                          return [tid, `${allowedIds.includes(tid) ? '✓ ' : ''}${tm.name || tm.slug}`];
                        })}
                      />
                    )}
                    <label className="inline small">
                      <Switch
                        checked={Boolean(node.draining)}
                        disabled={busy}
                        label={t('space.node_update_idle')}
                        onChange={(on) => patchNode(node, { draining: on }, t(on ? 'space.node_update_idle_on' : 'space.node_update_idle_off'))}
                      />
                      <span>{t('space.node_update_idle')}</span>
                    </label>
                  </div>
                )}
              </section>
            );
          })}
        </div>
      )}
    </div>
  );
}

/** 组织成员花名册与 AI 预算用量对账。 */
function MembersBudgetTab({ orgKey, readOnly, membersData, usageData, loading, onReload }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const [inviteRole, setInviteRole] = useState('member');
  const [inviteUrl, setInviteUrl] = useState('');
  const [budgetUsd, setBudgetUsd] = useState('');
  const [blockFast, setBlockFast] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);

  useEffect(() => {
    if (usageData?.budget_microusd != null) {
      setBudgetUsd(String((usageData.budget_microusd / 1_000_000).toFixed(2)));
    }
    if (usageData?.block_fast_mode != null) {
      setBlockFast(Boolean(usageData.block_fast_mode));
    }
  }, [usageData?.budget_microusd, usageData?.block_fast_mode]);

  const members = Array.isArray(membersData?.items) ? membersData.items : [];
  const spent = Number(usageData?.spent_microusd || 0);
  const limit = Number(usageData?.budget_microusd || 0);
  const pct = limit > 0 ? Math.min(100, Math.round((spent / limit) * 100)) : 0;

  const createInvite = async () => {
    setBusy(true);
    setError(null);
    try {
      const r = await spaceApi.createInvite(orgKey, { role: inviteRole });
      const url = r?.invite_url || r?.url || (r?.token ? `${location.origin}/invite/${r.token}` : '');
      setInviteUrl(url);
      if (url) await copyOrFallback(url, toast, t('space.invite_copied'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  const removeMember = async (m) => {
    const ok = await confirm({
      title: t('space.remove_member_title', { name: m.nickname || m.name || m.email }),
      body: t('space.remove_member_body'),
      confirm: t('space.remove_member_btn'),
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.removeMember(orgKey, m.user_id || m.id);
      toast(t('space.member_removed'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  const saveBudget = async (ev) => {
    ev.preventDefault();
    const n = Number(budgetUsd);
    if (!Number.isFinite(n) || n < 0) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.updateBudget(orgKey, {
        monthly_limit_microusd: Math.round(n * 1_000_000),
        block_fast_mode: blockFast,
      });
      toast(t('common.saved'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      <Card title={t('space.members_title')} sub={t('space.members_sub')}>
        {!readOnly && (
          <div className="inline" style={{ marginBottom: 12 }}>
            <Select
              value={inviteRole}
              onChange={(e) => setInviteRole(e.target.value)}
              aria-label={t('space.invite_role')}
              options={[
                ['member', t('space.org_role.member')],
                ['admin', t('space.org_role.admin')],
              ]}
            />
            <Button icon={UserPlus} busy={busy} onClick={createInvite}>
              {t('space.invite_btn')}
            </Button>
          </div>
        )}
        {inviteUrl && (
          <Note kind="ok">
            <div className="between" style={{ gap: 8 }}>
              <code className="ellipsis">{inviteUrl}</code>
              <Button variant="ghost" icon={Copy} onClick={() => copyOrFallback(inviteUrl, toast, t('action.copied'))}>
                {t('action.copy')}
              </Button>
            </div>
          </Note>
        )}
        {loading ? (
          <Skeleton height={80} />
        ) : (
          <ul className="mem-list">
            {members.map((m) => (
              <li key={m.user_id || m.id} className="mem-row">
                <span className="mem-name">
                  <span className="ellipsis">{m.nickname || m.name || m.email || m.user_id}</span>
                  {m.email && <span className="small muted">{m.email}</span>}
                </span>
                {!readOnly && m.role !== 'owner' ? (
                  <Select
                    value={m.role || 'member'}
                    disabled={busy}
                    aria-label={t('space.invite_role')}
                    onChange={(e) =>
                      spaceApi
                        .updateMemberRole(orgKey, m.user_id || m.id, e.target.value)
                        .then(() => {
                          toast(t('common.saved'));
                          onReload();
                        })
                        .catch((err) => setError(err))
                    }
                    options={[
                      ['member', t('space.org_role.member')],
                      ['admin', t('space.org_role.admin')],
                    ]}
                  />
                ) : (
                  <span className="badge">{t(`space.org_role.${m.role || 'member'}`)}</span>
                )}
                {!readOnly && m.role !== 'owner' && (
                  <button type="button" className="btn btn-plain btn-icon" disabled={busy} onClick={() => removeMember(m)} aria-label={t('space.remove_member_btn')}>
                    <Trash2 size={15} aria-hidden="true" />
                  </button>
                )}
              </li>
            ))}
          </ul>
        )}
      </Card>

      <Card title={t('space.budget_title')} sub={t('space.budget_sub')}>
        <div className="between" style={{ marginBottom: 8 }}>
          <b>{t('space.budget_spent', { spent: fmtUsd(spent) })}</b>
          <span className="small muted">{limit > 0 ? t('space.budget_limit', { limit: fmtUsd(limit) }) : t('space.budget_unlimited')}</span>
        </div>
        {limit > 0 && (
          <div className="space-meter" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
            <span className={`space-meter-fill ${pct >= 90 ? 'warn' : ''}`} style={{ width: `${pct}%` }} />
          </div>
        )}
        {!readOnly && (
          <form className="space-budget-form" onSubmit={saveBudget}>
            <input
              type="number"
              min="0"
              step="1"
              value={budgetUsd}
              onChange={(e) => setBudgetUsd(e.target.value)}
              placeholder={t('space.budget_input_placeholder')}
              aria-label={t('space.budget_input_placeholder')}
            />
            <label className="inline small">
              <Switch checked={blockFast} onChange={setBlockFast} label={t('space.block_fast_mode')} />
              <span>{t('space.block_fast_mode')}</span>
            </label>
            <Button type="submit" busy={busy}>
              {t('action.save')}
            </Button>
          </form>
        )}
        {Array.isArray(usageData?.by_team) && usageData.by_team.length > 0 && (
          <ul className="mem-list" style={{ marginTop: 12 }}>
            {usageData.by_team.map((row) => (
              <li key={row.team_id || row.name} className="mem-row">
                <span className="grow ellipsis">{row.name || row.team_id}</span>
                <b>{fmtUsd(row.cost_microusd)}</b>
              </li>
            ))}
          </ul>
        )}
        <ErrorNote error={error} />
      </Card>
    </div>
  );
}

/** 组织 AI 模型密钥池与外部渠道集成（飞书企业应用 / GitHub / GitLab Webhook）。 */
function AssetsIntegrationsTab({ orgKey, orgPub, serverOrigin, teams, readOnly, resources, integrations, integrationsForbidden, loading, onReload }) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();

  const [provider, setProvider] = useState('anthropic');
  const [name, setName] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [apiKey, setApiKey] = useState('');

  const [feishuAppId, setFeishuAppId] = useState('');
  const [feishuAppSecret, setFeishuAppSecret] = useState('');
  const [feishuVerifyToken, setFeishuVerifyToken] = useState('');
  const [feishuEncryptKey, setFeishuEncryptKey] = useState('');

  const [gitProvider, setGitProvider] = useState('github');
  const [gitLabel, setGitLabel] = useState('');
  const [gitSecret, setGitSecret] = useState('');

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);

  const origin = (serverOrigin || (typeof location !== 'undefined' ? location.origin : '')).replace(/\/$/, '');
  const feishuWebhookUrl = `${origin}/api/webhooks/feishu/${orgPub}`;
  const feishuOauthUrl = `${origin}/api/feishu/oauth/callback`;
  const gitWebhookUrl = `${origin}/api/webhooks/git/${gitProvider}/${orgPub}`;
  const teamNameById = useMemo(
    () => Object.fromEntries((teams || []).map((tm) => [String(tm.numeric_id ?? tm.id), tm.name || tm.slug])),
    [teams],
  );

  const addModelKey = async (ev) => {
    ev.preventDefault();
    if (!name.trim() || !apiKey.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const config = { provider };
      if (baseUrl.trim()) config.base_url = baseUrl.trim();
      await spaceApi.createResource(orgKey, {
        kind: 'model',
        name: name.trim(),
        config,
        secret: apiKey.trim(),
      });
      setName('');
      setBaseUrl('');
      setApiKey('');
      toast(t('space.model_key_added'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  const deleteModelKey = async (res) => {
    const ok = await confirm({
      title: t('space.delete_resource_title', { name: res.name }),
      body: t('space.delete_resource_body'),
      confirm: t('action.delete'),
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.deleteResource(orgKey, res.id);
      toast(t('space.model_key_deleted'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  const addFeishu = async (ev) => {
    ev.preventDefault();
    if (!feishuAppId.trim() || !feishuAppSecret.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const config = {};
      if (feishuVerifyToken.trim()) config.verification_token = feishuVerifyToken.trim();
      if (feishuEncryptKey.trim()) config.encrypt_key = feishuEncryptKey.trim();
      await spaceApi.createIntegration(orgKey, {
        kind: 'feishu_app',
        external_id: feishuAppId.trim(),
        config,
        secret: feishuAppSecret.trim(),
      });
      setFeishuAppId('');
      setFeishuAppSecret('');
      setFeishuVerifyToken('');
      setFeishuEncryptKey('');
      toast(t('space.integration_added'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  const addGit = async (ev) => {
    ev.preventDefault();
    if (!gitSecret.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.createIntegration(orgKey, {
        kind: gitProvider,
        external_id: gitLabel.trim(),
        config: {},
        secret: gitSecret.trim(),
      });
      setGitLabel('');
      setGitSecret('');
      toast(t('space.integration_added'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  const deleteInt = async (item) => {
    const label = item.external_id || t(`space.int_kind.${item.kind}`, { defaultValue: item.kind });
    const ok = await confirm({
      title: t('space.delete_integration_title', { name: label }),
      body: t('space.delete_integration_body'),
      confirm: t('action.delete'),
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    setError(null);
    try {
      await spaceApi.deleteIntegration(orgKey, item.id);
      toast(t('space.integration_deleted'));
      onReload();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      <ErrorNote error={error} />

      <Card title={t('space.model_keys_title')} sub={t('space.model_keys_sub')}>
        {!readOnly && (
          <form className="stack" style={{ marginBottom: 14 }} onSubmit={addModelKey}>
            <div className="space-form-grid">
              <Select
                value={provider}
                onChange={(e) => setProvider(e.target.value)}
                aria-label={t('space.model_provider_label')}
                options={[
                  ['anthropic', 'Anthropic'],
                  ['openai', 'OpenAI'],
                ]}
              />
              <input value={name} onChange={(e) => setName(e.target.value)} placeholder={t('space.model_name_placeholder')} maxLength={100} />
              <input value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} placeholder={t('space.model_base_url_placeholder')} />
              <input
                type="password"
                autoComplete="new-password"
                value={apiKey}
                onChange={(e) => setApiKey(e.target.value)}
                placeholder={t('space.model_api_key_placeholder')}
              />
            </div>
            <div>
              <Button type="submit" icon={Plus} busy={busy} disabled={!name.trim() || !apiKey.trim()}>
                {t('space.model_key_add_btn')}
              </Button>
            </div>
          </form>
        )}
        {loading ? (
          <Skeleton height={72} />
        ) : !resources.length ? (
          <div className="small muted">{t('space.model_keys_empty')}</div>
        ) : (
          <ul className="mem-list">
            {resources.map((res) => {
              const prov = res.config?.provider || 'anthropic';
              const teamLabel = res.team_id ? teamNameById[String(res.team_id)] || res.team_id : null;
              return (
                <li key={res.id} className="mem-row">
                  <span className="mem-name">
                    <span className="inline" style={{ gap: 6, flexWrap: 'wrap' }}>
                      <b>{res.name}</b>
                      <span className="badge">{prov}</span>
                      {teamLabel && <span className="badge">{teamLabel}</span>}
                      {res.has_secret && <span className="badge">{t('space.secret_configured')}</span>}
                    </span>
                    <span className="small muted">{res.updated_at ? res.updated_at.slice(0, 16).replace('T', ' ') : ''}</span>
                  </span>
                  {!readOnly && (
                    <button type="button" className="btn btn-plain btn-icon" disabled={busy} onClick={() => deleteModelKey(res)} aria-label={t('action.delete')}>
                      <Trash2 size={15} aria-hidden="true" />
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </Card>

      <Card title={t('space.integrations_title')} sub={t('space.integrations_sub')}>
        {integrationsForbidden ? (
          <Note kind="info">{t('space.integrations_admin_only')}</Note>
        ) : (
          <div className="stack">
            {!readOnly && (
              <>
                <section className="card space-item-card">
                  <b style={{ marginBottom: 6 }}>{t('space.feishu_title')}</b>
                  <div className="stack small" style={{ marginBottom: 10 }}>
                    <div className="between" style={{ gap: 8, flexWrap: 'wrap' }}>
                      <span className="muted">{t('space.feishu_webhook_url')}</span>
                      <span className="inline" style={{ gap: 6 }}>
                        <code className="ellipsis">{feishuWebhookUrl}</code>
                        <Button variant="ghost" icon={Copy} onClick={() => copyOrFallback(feishuWebhookUrl, toast, t('action.copied'))}>
                          {t('action.copy')}
                        </Button>
                      </span>
                    </div>
                    <div className="between" style={{ gap: 8, flexWrap: 'wrap' }}>
                      <span className="muted">{t('space.feishu_oauth_url')}</span>
                      <span className="inline" style={{ gap: 6 }}>
                        <code className="ellipsis">{feishuOauthUrl}</code>
                        <Button variant="ghost" icon={Copy} onClick={() => copyOrFallback(feishuOauthUrl, toast, t('action.copied'))}>
                          {t('action.copy')}
                        </Button>
                      </span>
                    </div>
                  </div>
                  <form className="stack" onSubmit={addFeishu}>
                    <div className="space-form-grid">
                      <input value={feishuAppId} onChange={(e) => setFeishuAppId(e.target.value)} placeholder={t('space.feishu_app_id')} />
                      <input type="password" autoComplete="new-password" value={feishuAppSecret} onChange={(e) => setFeishuAppSecret(e.target.value)} placeholder={t('space.feishu_app_secret')} />
                      <input value={feishuVerifyToken} onChange={(e) => setFeishuVerifyToken(e.target.value)} placeholder={t('space.feishu_verify_token')} />
                      <input value={feishuEncryptKey} onChange={(e) => setFeishuEncryptKey(e.target.value)} placeholder={t('space.feishu_encrypt_key')} />
                    </div>
                    <div>
                      <Button type="submit" icon={Plus} busy={busy} disabled={!feishuAppId.trim() || !feishuAppSecret.trim()}>
                        {t('space.feishu_add_btn')}
                      </Button>
                    </div>
                  </form>
                </section>

                <section className="card space-item-card">
                  <b style={{ marginBottom: 6 }}>{t('space.git_title')}</b>
                  <div className="between small" style={{ gap: 8, flexWrap: 'wrap', marginBottom: 10 }}>
                    <span className="muted">{t('space.git_webhook_url')}</span>
                    <span className="inline" style={{ gap: 6 }}>
                      <code className="ellipsis">{gitWebhookUrl}</code>
                      <Button variant="ghost" icon={Copy} onClick={() => copyOrFallback(gitWebhookUrl, toast, t('action.copied'))}>
                        {t('action.copy')}
                      </Button>
                    </span>
                  </div>
                  <form className="stack" onSubmit={addGit}>
                    <div className="space-form-grid">
                      <Select
                        value={gitProvider}
                        onChange={(e) => setGitProvider(e.target.value)}
                        aria-label={t('space.git_provider_label')}
                        options={[
                          ['github', 'GitHub'],
                          ['gitlab', 'GitLab'],
                        ]}
                      />
                      <input value={gitLabel} onChange={(e) => setGitLabel(e.target.value)} placeholder={t('space.git_label_placeholder')} />
                      <input type="password" autoComplete="new-password" value={gitSecret} onChange={(e) => setGitSecret(e.target.value)} placeholder={t('space.git_secret_placeholder')} />
                    </div>
                    <div>
                      <Button type="submit" icon={Plus} busy={busy} disabled={!gitSecret.trim()}>
                        {t('space.git_add_btn')}
                      </Button>
                    </div>
                  </form>
                </section>
              </>
            )}

            {loading ? (
              <Skeleton height={64} />
            ) : !integrations.length ? (
              <div className="small muted">{t('space.integrations_empty')}</div>
            ) : (
              <ul className="mem-list">
                {integrations.map((item) => (
                  <li key={item.id} className="mem-row">
                    <span className="mem-name">
                      <span className="inline" style={{ gap: 6, flexWrap: 'wrap' }}>
                        <b>{item.external_id || t(`space.int_kind.${item.kind}`, { defaultValue: item.kind })}</b>
                        <span className="badge">{t(`space.int_kind.${item.kind}`, { defaultValue: item.kind })}</span>
                        {item.has_secret && <span className="badge">{t('space.secret_configured')}</span>}
                      </span>
                      <span className="small muted">{item.updated_at ? item.updated_at.slice(0, 16).replace('T', ' ') : ''}</span>
                    </span>
                    {!readOnly && (
                      <button type="button" className="btn btn-plain btn-icon" disabled={busy} onClick={() => deleteInt(item)} aria-label={t('action.delete')}>
                        <Trash2 size={15} aria-hidden="true" />
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
      </Card>
    </div>
  );
}

// Administration and task dispatch stay on the authenticated main site.
// Preserve the selected organization and team without forwarding a ticket.
function MainSpaceLink({ href }) {
  const { t } = useTranslation();
  if (!href) return null;
  return (
    <a className="btn btn-ghost" target="_blank" rel="noopener noreferrer" href={href}>
      <ExternalLink size={14} aria-hidden="true" />{t('space.main_workspace')}
    </a>
  );
}

export default function CloudSpace() {
  const { t } = useTranslation();
  const { status } = useStatus();
  const space = useSpace();
  if (!space.ready) return <Skeleton height={120} />;
  if (space.error) {
    return (
      <div className="cloud-space shell stack">
        <Note kind="error">
          {space.error.status === 404 ? t('space.service_missing') : errorText(t, space.error)}
        </Note>
        <div><Button variant="secondary" busy={space.loading} onClick={space.reload}>{t('space.reload')}</Button></div>
      </div>
    );
  }
  if (space.unavailable) {
    return (
      <div className="cloud-space shell stack">
        <Note kind="warn">{t('space.team_unavailable')}</Note>
        <SpaceSwitcher label={t('space.change_team')} compact />
      </div>
    );
  }
  if (!space.currentOrg) {
    if (personalSpace) return (
      <div className="cloud-space shell stack">
        <Note>{t('space.create_on_main')}</Note>
        <MainSpaceLink href={space.mainLink} />
        <div><Button variant="secondary" busy={space.loading} onClick={space.reload}>{t('space.reload')}</Button></div>
      </div>
    );
    return <SpaceOnboarding loggedIn={Boolean(status?.account?.logged_in)} onCreated={space.reload} />;
  }
  const org = space.currentOrg;
  const team = space.mode === 'todos' ? null : space.currentTeam;
  // Never display a previous team's rows or apply its in-flight form to a new team.
  const scope = JSON.stringify([org.public_id ?? org.id ?? org.slug, team?.public_id ?? team?.id ?? team?.slug, space.mode]);
  return <TeamSpace key={scope} />;
}

function TeamSpace() {
  const { t } = useTranslation();
  const { status } = useStatus();
  const { path, search, navigate } = useRouter();
  const space = useSpace();
  const selected = new URLSearchParams(search).get('tab');
  const dataTabs = ['projects', 'tasks', 'artifacts'];
  const allowed = personalSpace ? dataTabs : [...dataTabs, 'nodes', 'members', 'assets'];
  const initTab = allowed.includes(selected)
    ? selected : space.mode === 'todos' ? 'tasks' : 'projects';
  const [localTab, setLocalTab] = useState(initTab);
  const linked = consoleHost.base && path === '/space';
  const tab = linked ? initTab : localTab;
  const setTab = (value) => {
    if (!linked) return setLocalTab(value);
    const query = new URLSearchParams(search);
    query.set('tab', value);
    navigate('/space?' + query, { replace: true });
  };
  const [queryText, setQueryText] = useState('');
  const [searchData, setSearchData] = useState(null);
  const [projects, setProjects] = useState([]);
  const [tasks, setTasks] = useState([]);
  const [projectError, setProjectError] = useState(null);
  const [taskError, setTaskError] = useState(null);
  const [archive, setArchive] = useState(null);
  const [listError, setListError] = useState(null);
  const generation = useRef(0);
  const [membersData, setMembersData] = useState(null);
  const [usageData, setUsageData] = useState(null);
  const [resources, setResources] = useState([]);
  const [integrations, setIntegrations] = useState([]);
  const [integrationsForbidden, setIntegrationsForbidden] = useState(false);
  const [loading, setLoading] = useState(false);

  const org = space.currentOrg;
  const team = space.currentTeam;
  const orgKey = org?.slug || org?.public_id || org?.id || '';
  const orgPub = org?.public_id || org?.id || org?.slug || '';
  const teamId = space.mode === 'todos' ? '' : team?.public_id || team?.id || '';
  const readOnly = Boolean(org?.status && org.status !== 'active');
  const privateReady = privateWork(archive?.capabilities);
  const teamReadOnly = readOnly || !teamId || !canPublish(team) || !privateReady;
  const workError = tab === 'projects' ? projectError :
    tab === 'tasks' ? taskError || (!teamReadOnly && projectError) : null;

  const loadAll = useCallback(() => {
    if (!orgKey || consoleHost.access?.blocked()) return;
    const issued = ++generation.current;
    setLoading(true);
    const params = teamId ? { team_id: teamId } : {};
    Promise.all([
      spaceApi.listProjects(orgKey, params).catch((error) => ({ error })),
      (space.mode === 'todos' ? spaceApi.listMyTodos(orgKey) : spaceApi.listTasks(orgKey, params)).catch((error) => ({ error })),
      spaceApi.listArtifacts(orgKey, params).catch((error) => ({ error })),
      personalSpace ? null : spaceApi.listMembers(orgKey).catch(() => ({ items: [] })),
      personalSpace ? null : spaceApi.getUsage(orgKey, params).catch(() => null),
      personalSpace ? null : spaceApi.listResources(orgKey, { kind: 'model' }).catch(() => ({ items: [] })),
      personalSpace ? {items: [], forbidden: true} : spaceApi
        .listIntegrations(orgKey)
        .then((r) => ({ items: Array.isArray(r?.items) ? r.items : [], forbidden: false }))
        .catch((err) => ({ items: [], forbidden: err?.status === 403 })),
    ])
      .then(([p, tk, a, m, u, rs, ig]) => {
        if (issued !== generation.current) return;
        setProjectError(Array.isArray(p?.items) ? null : p?.error || { code: 'INTERNAL' });
        setTaskError(Array.isArray(tk?.items) ? null : tk?.error || { code: 'INTERNAL' });
        setProjects(Array.isArray(p?.items) ? p.items : []);
        setTasks(Array.isArray(tk?.items) ? tk.items : []);
        setArchive(Array.isArray(a?.items) ? a : null);
        setListError(Array.isArray(a?.items) ? null : a?.error || { code: 'INTERNAL' });
        setMembersData(m);
        setUsageData(u);
        setResources(Array.isArray(rs?.items) ? rs.items : []);
        setIntegrations(Array.isArray(ig?.items) ? ig.items : []);
        setIntegrationsForbidden(Boolean(ig?.forbidden));
      })
      .finally(() => { if (issued === generation.current) setLoading(false); });
  }, [orgKey, teamId, space.mode]);

  useEffect(() => {
    loadAll();
    const onCover = () => {
      if (consoleHost.access?.blocked()) {
        generation.current++;
        setArchive(null);
      } else loadAll();
    };
    document.addEventListener('ll-cover', onCover);
    return () => {
      document.removeEventListener('ll-cover', onCover);
      generation.current++;
    };
  }, [loadAll]);

  // Refetch on an empty, authenticated invalidation signal. Unsupported
  // services have no safe browser stream and keep their read-only lists.
  useEffect(() => {
    if (!orgKey || !privateReady) return undefined;
    return spaceApi.subscribeEvents(orgKey, {
      teamId: teamId || undefined,
      onEvent: () => {
        if (personalSpace && !consoleHost.access?.blocked()) space.reload();
        loadAll();
      },
    });
  }, [orgKey, teamId, loadAll, space.reload, privateReady]);

  // 跨项目搜索防抖
  useEffect(() => {
    const q = queryText.trim();
    if (!q || !orgKey) {
      setSearchData(null);
      return;
    }
    let timer, controller;
    const cancel = () => { controller?.abort(); clearTimeout(timer); };
    const refresh = () => {
      cancel();
      setSearchData(null);
      if (consoleHost.access?.blocked()) return;
      controller = new AbortController();
      const { signal } = controller;
      timer = setTimeout(() => {
        spaceApi.search(orgKey, q, teamId ? { team_id: teamId } : {}, { signal })
          .then((r) => { if (!signal.aborted) setSearchData(r); })
          .catch(() => { if (!signal.aborted) setSearchData({ error: true }); });
      }, 260);
    };
    refresh();
    document.addEventListener('ll-cover', refresh);
    return () => { cancel(); document.removeEventListener('ll-cover', refresh); };
  }, [queryText, orgKey, teamId]);

  const visibleArtifacts = useMemo(() => (archive?.items ?? []).filter((a) => belongsToTeam(a, teamId ? team : null)), [archive, teamId, team]);
  const visibleTasks = useMemo(() => tasks.filter((task) => belongsToTeam(task, teamId ? team : null)), [tasks, teamId, team]);
  const searchRes = useMemo(() => {
    if (!searchData || searchData.error || archiveSupported(spaceApi.base, archive?.capabilities)) return searchData;
    // A legacy device may search the whole org even with a team_id. Its
    // results lack team ids, so match only rows in this team's visible lists.
    const known = (hits, rows) => {
      const ids = new Set(rows.map((row) => row.public_id || row.id));
      return (hits ?? []).filter((row) => row.id && ids.has(row.id));
    };
    return {
      projects: known(searchData.projects, projects),
      tasks: known(searchData.tasks, visibleTasks),
      artifacts: known(searchData.artifacts, visibleArtifacts),
    };
  }, [searchData, archive, projects, visibleTasks, visibleArtifacts]);

  const tabs = [
    { id: 'projects', icon: FolderKanban, label: t('space.tab_projects') },
    { id: 'tasks', icon: ListTodo, label: space.mode === 'todos' ? t('space.my_todos_short') : t('space.tab_tasks') },
    { id: 'artifacts', icon: BookOpen, label: t('space.tab_artifacts') },
    { id: 'nodes', icon: Cloud, label: t('space.tab_nodes') },
    { id: 'members', icon: Wallet, label: t('space.tab_members_budget') },
    { id: 'assets', icon: Plug, label: t('space.tab_assets') },
  ];

  return (
    <div className="cloud-space shell stack">
      <header className="space-head">
        <div className="grow">
          <div className="inline">
            <Building2 size={18} aria-hidden="true" className="muted" />
            <h1 style={{ margin: 0, fontSize: 20 }}>
              {org.name || org.slug}
              <span className="muted" style={{ fontWeight: 400 }}>
                <span className="space-team-separator">{' '}· </span>
                {space.mode === 'todos' ? t('space.my_todos_org') : team?.name || team?.slug || t('space.default_team')}
              </span>
            </h1>
          </div>
        </div>
        {consoleHost.base && <SpaceSwitcher label={t('space.change_team')} compact />}
        <label className="space-search">
          <Search size={15} aria-hidden="true" className="muted" />
          <input
            type="search"
            value={queryText}
            onChange={(e) => setQueryText(e.target.value)}
            placeholder={t('space.search_placeholder')}
            aria-label={t('space.search_placeholder')}
          />
        </label>
      </header>

      {readOnly && <Note kind="warn">{t('space.read_only_banner')}</Note>}

      {searchRes && (
        <Card title={t('space.search_results', { q: queryText.trim() })} actions={<Button variant="ghost" onClick={() => setQueryText('')}>{t('action.close')}</Button>}>
          <div className="stack small">
            {searchRes.error ? <Note kind="error">{t('space.search_failed')}</Note> :
              !(searchRes.projects?.length || searchRes.tasks?.length || searchRes.artifacts?.length) ? (
              <span className="muted">{t('space.search_empty')}</span>
            ) : (
              <>
                {searchRes.projects?.map((p) => (
                  <div key={`p-${p.id}`} className="between">
                    <span>📁 {p.name}</span>
                    <button type="button" className="btn btn-plain btn-sm" onClick={() => (setTab('projects'), setQueryText(''))}>
                      {t('space.jump')}
                    </button>
                  </div>
                ))}
                {searchRes.tasks?.map((tk) => (
                  <div key={`t-${tk.id}`} className="between">
                    <span>☑ {tk.title}</span>
                    <button type="button" className="btn btn-plain btn-sm" onClick={() => (setTab('tasks'), setQueryText(''))}>
                      {t('space.jump')}
                    </button>
                  </div>
                ))}
                {searchRes.artifacts?.map((a) => (
                  <div key={`a-${a.id}`} className="between">
                    <span>📄 {a.title}</span>
                    <button type="button" className="btn btn-plain btn-sm" onClick={() => (setTab('artifacts'), setQueryText(''))}>
                      {t('space.jump')}
                    </button>
                  </div>
                ))}
              </>
            )}
          </div>
        </Card>
      )}

      <nav className="space-tabs" aria-label={t('space.title')}>
        {tabs.filter((x) => allowed.includes(x.id)).map((x) => (
          <button
            key={x.id}
            type="button"
            className={`space-tab ${tab === x.id ? 'active' : ''}`}
            aria-current={tab === x.id ? 'page' : undefined}
            onClick={() => setTab(x.id)}
          >
            <x.icon size={15} aria-hidden="true" />
            <span>{x.label}</span>
          </button>
        ))}
        {personalSpace && <MainSpaceLink href={space.mainLink} />}
      </nav>

      {!readOnly && teamId && (tab === 'projects' || tab === 'tasks') && !loading && !privateReady && (
        <Note kind="warn">{t('space.private_unconfirmed')} <Button variant="ghost" onClick={loadAll}>{t('space.reload')}</Button></Note>
      )}
      {workError && (
        <Note kind="error">
          {errorText(t, workError)}
          <Button variant="ghost" busy={loading} onClick={loadAll}>{t('space.reload')}</Button>
        </Note>
      )}
      {tab === 'projects' && (
        <ProjectsTab
          unavailable={!!workError}
          orgKey={orgKey}
          teamId={teamId}
          teams={org.teams || []}
          readOnly={teamReadOnly}
          projects={projects}
          loading={loading}
          onReload={loadAll}
        />
      )}
      {tab === 'tasks' && (
        <TasksTab
          unavailable={!!workError}
          orgKey={orgKey}
          teamId={teamId}
          teamName={team?.name || team?.slug || teamId}
          isTodos={space.mode === 'todos'}
          readOnly={teamReadOnly}
          projects={projects}
          nodes={space.nodes}
          tasks={visibleTasks}
          loading={loading}
          onReload={loadAll}
        />
      )}
      {tab === 'artifacts' && (
        <ArtifactsTab
          key={JSON.stringify([readOnly, team?.my_role])}
          orgKey={orgKey}
          teamId={teamId}
          team={team}
          readOnly={readOnly}
          artifacts={visibleArtifacts}
          archive={archive}
          listError={listError}
          loading={loading || space.loading || (!archive && !listError)}
          onReload={loadAll}
        />
      )}
      {tab === 'nodes' && (
        <NodesTab
          orgKey={orgKey}
          orgSlug={org.slug}
          teams={org.teams || []}
          readOnly={readOnly}
          nodes={space.nodes}
          loading={loading}
          onReload={space.reloadNodes}
        />
      )}
      {tab === 'members' && (
        <MembersBudgetTab
          orgKey={orgKey}
          readOnly={readOnly}
          membersData={membersData}
          usageData={usageData}
          loading={loading}
          onReload={loadAll}
        />
      )}
      {tab === 'assets' && (
        <AssetsIntegrationsTab
          orgKey={orgKey}
          orgPub={orgPub}
          serverOrigin={status?.account?.server}
          teams={org.teams || []}
          readOnly={readOnly}
          resources={resources}
          integrations={integrations}
          integrationsForbidden={integrationsForbidden}
          loading={loading}
          onReload={loadAll}
        />
      )}
    </div>
  );
}
