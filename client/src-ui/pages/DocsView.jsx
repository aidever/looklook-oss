// 文档三栏视图（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §5）：
// 左栏：项目文档树（.md / .txt，搜索过滤、新建文档）；
// 中栏：渲染好的 Markdown + Mermaid，AI 改完自动刷新并高亮改动的段落，顶部“谁让哪个 AI 改了几处 · 时间 · 撤销”，
//      工具栏带手改、版本（历史/对比/回退）、分享（实时只读链接）；
// 右栏：内嵌 AI 对话会话（cwd = 项目），每轮自动带上“用户正在查看文档 <rel_path>”，支持拖入 Word/PDF/PPT/截图交给 AI 整理。
// 手机宽度（<768px）切换为“文档 | 对话”两个顶标签，文件树收进侧滑抽屉。
import Select from '../shared/Select.jsx';
import {
  ChevronDown,
  ChevronRight,
  Copy,
  ExternalLink,
  FilePlus,
  FileText,
  Folder,
  FolderOpen,
  History,
  Menu,
  MessageSquare,
  PenLine,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Share2,
  Sparkles,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { apiFetch, deviceApi, deviceUrlWith } from '../shared/api.js';
import { copyText } from '../shared/chatCopy.js';
import { chatEventsMode, onChatEventsMode, openChatEventSource } from '../shared/chatEvents.js';
import { sendToChat } from '../shared/chatInsert.js';
import { errorText } from '../shared/i18n.js';
import Markdown from '../shared/Markdown.jsx';
import { can, useMe } from '../shared/me.jsx';
import { usePathDevice } from '../shared/devices.jsx';
import { query, useRouter } from '../shared/router.jsx';
import { buildShareUrl } from '../shared/shareOrigin.js';
import ShareOriginPicker, { useShareOrigins } from '../shared/ShareOriginPicker.jsx';
import { AGENTS, baseName, sessionTitle, useSessions } from '../shared/sessions.jsx';
import { relativeTime } from '../shared/time.js';
import { Button, Field, Modal, Spinner, useConfirm, useToast } from '../shared/ui.jsx';
import { pickDroppedFiles } from '../shared/uploader.js';
import ChatView from './ChatView.jsx';
import './DocsView.css';

const enc = encodeURIComponent;

function engineLabel(engine, t) {
  switch ((engine || '').toLowerCase()) {
    case 'claude':
      return 'Claude';
    case 'codex':
      return 'Codex';
    case 'agy':
      return 'Antigravity';
    case 'manual':
      return t('docs_view.engine_manual');
    case 'rollback':
      return t('docs_view.engine_rollback');
    case 'init':
      return t('docs_view.engine_init');
    default:
      return engine || 'AI';
  }
}

/** 把后端返回的扁平列表整理成带缩进的有序树节点 */
function buildTreeRows(items, filter, collapsed) {
  const q = filter.trim().toLowerCase();
  if (q) {
    return items
      .filter((x) => !x.is_dir && x.path.toLowerCase().includes(q))
      .map((x) => ({ ...x, depth: 0 }));
  }
  const byParent = new Map();
  for (const item of items) {
    const idx = item.path.lastIndexOf('/');
    const parent = idx >= 0 ? item.path.slice(0, idx) : '';
    if (!byParent.has(parent)) byParent.set(parent, []);
    byParent.get(parent).push(item);
  }
  for (const list of byParent.values()) {
    list.sort((a, b) => (a.is_dir === b.is_dir ? a.name.localeCompare(b.name) : a.is_dir ? -1 : 1));
  }
  const rows = [];
  const walk = (parent, depth) => {
    for (const item of byParent.get(parent) ?? []) {
      rows.push({ ...item, depth });
      if (item.is_dir && !collapsed.has(item.path)) {
        walk(item.path, depth + 1);
      }
    }
  };
  walk('', 0);
  return rows;
}

/** 独立页面入口（/docs?w=<项目路径>&d=<电脑>） */
export function DocsPage() {
  const { t } = useTranslation();
  const { search } = useRouter();
  const w = query(search, 'w') ?? '';
  const { device: d, notice } = usePathDevice();
  if (notice) return notice;
  if (!w) {
    return (
      <div className="docs-empty">
        <FileText size={32} aria-hidden="true" />
        <p>{t('docs_view.no_project')}</p>
      </div>
    );
  }
  return <DocsView project={w} device={d} />;
}

/**
 * 项目文档三栏视图：可独立挂在 `/docs?w=...`，也可直接嵌进 `Project.jsx` 的“文档”标签。
 */
export function DocsView({ project, device = null }) {
  return <ProjectDocs key={JSON.stringify([device, project])} project={project} device={device} />;
}

function ProjectDocs({ project, device }) {
  const { t } = useTranslation();
  const me = useMe();
  const toast = useToast();
  const confirm = useConfirm();
  const sessions = useSessions();
  const client = useMemo(() => deviceApi(device), [device]);

  // 树与项目状态
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [tree, setTree] = useState({ items: [], doc_mode: false, viewer_can_edit: false, can_edit: false, can_rollback: false, loading: true });
  const [filter, setFilter] = useState('');
  const [collapsed, setCollapsed] = useState(() => new Set());
  const [selected, setSelected] = useState('');

  // 当前打开文档
  const [doc, setDoc] = useState({ content: '', mtime_ms: 0, last_edit: null, changed_paragraphs: [], loading: false });
  const [showHighlights, setShowHighlights] = useState(true);
  const [editing, setEditing] = useState(false);
  const [draftContent, setDraftContent] = useState('');
  const [saving, setSaving] = useState(false);

  // 版本抽屉
  const [histOpen, setHistOpen] = useState(false);
  const [histItems, setHistItems] = useState([]);
  const [histLoading, setHistLoading] = useState(false);
  const [activeCommit, setActiveCommit] = useState(null);
  const [diffData, setDiffData] = useState(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [rollingBack, setRollingBack] = useState(false);

  // 分享弹窗
  const [shareOpen, setShareOpen] = useState(false);
  const [shares, setShares] = useState([]);
  const [shareBusy, setShareBusy] = useState(false);
  const [latestShareUrl, setLatestShareUrl] = useState('');

  // 新建文档弹窗
  const [newDocOpen, setNewDocOpen] = useState(false);
  const [newDocName, setNewDocName] = useState('');
  const [newDocBusy, setNewDocBusy] = useState(false);

  // 手机分栏 & 侧滑文件抽屉
  const [mobileTab, setMobileTab] = useState('docs');
  const [mobileFilesOpen, setMobileFilesOpen] = useState(false);

  // 拖入导入
  const [dragging, setDragging] = useState(false);
  const [importing, setImporting] = useState(false);
  const dragDepth = useRef(0);
  const fileInputRef = useRef(null);
  const readerRef = useRef(null);

  // 权限：结合前端 can() 与后端回传
  const canEdit = can(me, 'edit_docs', project);
  const canRollback = tree.can_rollback || me?.member?.role === 'admin' || me?.member?.role === 'member';

  // 项目内的对话会话列表
  const projectChats = useMemo(() => {
    const norm = (s) => (s || '').replace(/[\\/]+$/, '');
    const target = norm(project);
    const list = (sessions?.items ?? []).filter(
      (i) => (i.device ?? null) === (device ?? null) && norm(i.workdir) === target && AGENTS.includes(i.launch),
    );
    return list.sort((a, b) => (b.running ? 1 : 0) - (a.running ? 1 : 0) || (b.updated_at || '').localeCompare(a.updated_at || ''));
  }, [sessions?.items, project, device]);

  const [sessionId, setSessionId] = useState('');
  const activeSession = useMemo(
    () => projectChats.find((x) => x.id === sessionId) ?? projectChats[0] ?? null,
    [projectChats, sessionId],
  );
  const [creatingChat, setCreatingChat] = useState(false);

  // 加载文档树
  const loadTree = useCallback(
    async (keepSelection = true) => {
      if (!project) return;
      if (!keepSelection) setTree((s) => ({ ...s, loading: true }));
      try {
        const r = await client.get(`/docs/tree?project=${enc(project)}`);
        const items = Array.isArray(r?.items) ? r.items : [];
        setTree({
          items,
          doc_mode: Boolean(r?.doc_mode),
          viewer_can_edit: Boolean(r?.viewer_can_edit),
          can_edit: Boolean(r?.can_edit),
          can_rollback: Boolean(r?.can_rollback),
          loading: false,
        });
        setSelected((prev) => {
          if (keepSelection && prev && items.some((x) => !x.is_dir && x.path === prev)) return prev;
          const first = items.find((x) => !x.is_dir);
          return first ? first.path : '';
        });
      } catch (err) {
        // 添加项目允许先填路径。仅首次加载失败时替换工作区，后台刷新失败要保留编辑中的草稿。
        if (keepSelection) toast(errorText(t, err), 'error');
        else setTree((s) => ({ ...s, loading: false, error: err }));
      }
    },
    [client, project, t, toast],
  );

  // 加载当前文档内容
  const loadFile = useCallback(
    async (relPath, silent = false) => {
      if (!project || !relPath) return;
      if (!silent) setDoc((d) => ({ ...d, loading: true }));
      try {
        const r = await client.get(`/docs/file?project=${enc(project)}&path=${enc(relPath)}`);
        setDoc({
          content: r?.content ?? '',
          mtime_ms: r?.mtime_ms ?? 0,
          last_edit: r?.last_edit ?? null,
          changed_paragraphs: Array.isArray(r?.changed_paragraphs) ? r.changed_paragraphs : [],
          loading: false,
        });
        setShowHighlights(true);
      } catch (err) {
        setDoc((d) => ({ ...d, loading: false }));
        if (!silent) toast(errorText(t, err), 'error');
      }
    },
    [client, project, t, toast],
  );

  useEffect(() => {
    setSelected('');
    setEditing(false);
    setHistOpen(false);
    loadTree(false);
  }, [project, device, loadTree]);

  useEffect(() => {
    if (!selected) {
      setDoc({ content: '', mtime_ms: 0, last_edit: null, changed_paragraphs: [], loading: false });
      return;
    }
    setEditing(false);
    setActiveCommit(null);
    setDiffData(null);
    loadFile(selected);
  }, [selected, loadFile]);

  // 同步当前打开文档路径给右侧 AI 会话（每轮注入“用户正在查看文档 <rel_path>”）
  useEffect(() => {
    if (!activeSession?.id) return;
    client.post('/docs/context', { instance_id: activeSession.id, path: selected || null, project }).catch(() => {});
  }, [client, activeSession?.id, selected, project]);

  // 监听右侧 AI 会话状态：一轮刚结束时自动刷新文档树和正文（带轻微延迟等自动提交落盘）
  const [chatMode, setChatMode] = useState(chatEventsMode);
  useEffect(() => onChatEventsMode(setChatMode), []);
  const lastPhaseRef = useRef(null);
  useEffect(() => {
    const id = activeSession?.id;
    if (!id) return undefined;
    lastPhaseRef.current = null;
    const timers = [];
    const onStatus = (st) => {
      const next = st?.phase;
      const prev = lastPhaseRef.current;
      lastPhaseRef.current = next;
      if ((prev === 'running' || prev === 'approval') && next === 'idle') {
        timers.push(
          setTimeout(() => {
            loadTree(true);
            if (selected) loadFile(selected, true);
          }, 400),
          setTimeout(() => {
            loadTree(true);
            if (selected) loadFile(selected, true);
          }, 1300),
        );
      }
    };
    const es = openChatEventSource(deviceUrlWith(`/api/instances/${id}/chat/events?view=phase`, device));
    es.addEventListener('snapshot', (e) => {
      try {
        onStatus(JSON.parse(e.data)?.status);
      } catch {}
    });
    es.addEventListener('status', (e) => {
      try {
        onStatus(JSON.parse(e.data));
      } catch {}
    });
    return () => {
      es.close();
      for (const tm of timers) clearTimeout(tm);
    };
  }, [activeSession?.id, device, loadTree, loadFile, selected, chatMode]);

  // 给渲染后的 Markdown 段落标上 `.doc-changed-block` 高亮
  useEffect(() => {
    const box = readerRef.current;
    if (!box) return undefined;
    const apply = () => {
      const article = box.querySelector('article.md');
      if (!article) return;
      const set = showHighlights ? new Set(doc.changed_paragraphs) : new Set();
      Array.from(article.children).forEach((el, idx) => {
        el.classList.toggle('doc-changed-block', set.has(idx));
      });
    };
    apply();
    const mo = new MutationObserver(apply);
    mo.observe(box, { childList: true, subtree: true });
    return () => mo.disconnect();
  }, [doc.content, doc.changed_paragraphs, showHighlights, editing]);

  // 加载版本历史
  const loadHistory = useCallback(async () => {
    if (!project || !selected) return;
    setHistLoading(true);
    try {
      const r = await client.get(`/docs/history?project=${enc(project)}&path=${enc(selected)}&limit=30`);
      setHistItems(Array.isArray(r?.items) ? r.items : []);
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setHistLoading(false);
    }
  }, [client, project, selected, t, toast]);

  useEffect(() => {
    if (histOpen) loadHistory();
  }, [histOpen, selected, loadHistory]);

  const openDiff = async (commit) => {
    setActiveCommit(commit);
    setDiffLoading(true);
    try {
      const r = await client.get(`/docs/diff?project=${enc(project)}&path=${enc(selected)}&commit=${enc(commit)}`);
      setDiffData(r);
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setDiffLoading(false);
    }
  };

  const doRollback = async (commit, label) => {
    if (!canRollback || !selected) return;
    const ok = await confirm({
      title: t('docs_view.rollback_confirm_title'),
      body: t('docs_view.rollback_confirm_body', { target: label || commit.slice(0, 8) }),
      confirm: t('docs_view.rollback_btn'),
    });
    if (!ok) return;
    setRollingBack(true);
    try {
      await client.post('/docs/rollback', { project, path: selected, commit });
      toast(t('docs_view.rollback_done'));
      await loadFile(selected);
      if (histOpen) await loadHistory();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setRollingBack(false);
    }
  };

  // 顶部提示条上的“撤销”：回到最近一次提交的上一版（commit^）
  const undoLastEdit = () => {
    if (!doc.last_edit?.commit) return;
    doRollback(`${doc.last_edit.commit}^`, doc.last_edit.short || doc.last_edit.commit.slice(0, 8));
  };

  // 手改保存
  const startEdit = () => {
    if (!canEdit || !selected) return;
    setDraftContent(doc.content);
    setEditing(true);
  };

  const saveEdit = async () => {
    if (!canEdit || !selected || saving) return;
    setSaving(true);
    try {
      const r = await client.put('/docs/file', { project, path: selected, content: draftContent });
      setDoc({
        content: draftContent,
        mtime_ms: r?.mtime_ms ?? Date.now(),
        last_edit: r?.last_edit ?? doc.last_edit,
        changed_paragraphs: Array.isArray(r?.changed_paragraphs) ? r.changed_paragraphs : [],
        loading: false,
      });
      setEditing(false);
      setShowHighlights(true);
      toast(t('common.saved'));
      if (histOpen) loadHistory();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setSaving(false);
    }
  };

  // 新建空白文档
  const createBlankDoc = async (e) => {
    e.preventDefault();
    let name = newDocName.trim();
    if (!name) return;
    if (!/\.(md|markdown|txt)$/i.test(name)) name = `${name}.md`;
    setNewDocBusy(true);
    try {
      const heading = name.replace(/^.*\//, '').replace(/\.(md|markdown|txt)$/i, '');
      await client.put('/docs/file', { project, path: name, content: `# ${heading}\n\n` });
      setNewDocOpen(false);
      setNewDocName('');
      await loadTree(true);
      setSelected(name);
      toast(t('docs_view.created'));
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setNewDocBusy(false);
    }
  };

  // 新建项目对话会话（没有时一键起一个）
  const createChatSession = async (launch = 'claude') => {
    setCreatingChat(true);
    try {
      const projName = project.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || 'Docs';
      const r = await client.post('/instances', {
        name: `${projName} · ${t('docs_view.chat_tab')}`,
        workdir: project,
        launch,
        start: true,
      });
      const id = r?.id || r?.row?.id;
      if (id) {
        setSessionId(id);
        sessions?.reload?.();
        return id;
      }
      return null;
    } catch (err) {
      toast(errorText(t, err), 'error');
      return null;
    } finally {
      setCreatingChat(false);
    }
  };

  // 分享弹窗
  const loadShares = useCallback(async () => {
    if (!project || !selected) return;
    try {
      const r = await client.get(`/docs/shares?project=${enc(project)}&path=${enc(selected)}`);
      setShares(Array.isArray(r?.items) ? r.items : []);
    } catch {}
  }, [client, project, selected]);

  const shareOrigin = useShareOrigins(device);

  const openShareModal = () => {
    setLatestShareUrl('');
    setShareOpen(true);
    loadShares();
  };

  const makeShare = async () => {
    if (!selected || !shareOrigin.origin) return;
    setShareBusy(true);
    try {
      const r = await client.post('/docs/share', { project, path: selected });
      const url = buildShareUrl(shareOrigin.origin, r.path);
      setLatestShareUrl(url);
      await loadShares();
      if (await copyText(url)) toast(t('docs_view.share_copied'));
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setShareBusy(false);
    }
  };

  const removeShare = async (token) => {
    try {
      await client.del(`/docs/share/${enc(token)}`);
      await loadShares();
      toast(t('docs_view.share_revoked'));
    } catch (err) {
      toast(errorText(t, err), 'error');
    }
  };

  // 拖入 Word / PDF / PPT / 截图 -> 调用 /api/docs/import 并送进右侧 AI 对话
  const handleImportFiles = async (fileList) => {
    const files = Array.from(fileList || []);
    if (!files.length) return;
    if (!canEdit) {
      toast(t('docs_view.readonly_hint'), 'error');
      return;
    }
    setImporting(true);
    try {
      let sid = activeSession?.id;
      if (!sid) {
        sid = await createChatSession('claude');
      }
      for (const file of files) {
        const fd = new FormData();
        fd.append('project', project);
        if (sid) fd.append('instance_id', sid);
        fd.append('file', file, file.name);
        const resp = await apiFetch('/api/docs/import', { method: 'POST', headers: { 'X-Looklook-Client': '1' }, body: fd, device });
        const data = await resp.json().catch(() => ({}));
        if (!resp.ok) {
          throw { code: data?.error?.code || 'INTERNAL', params: data?.error?.params || {} };
        }
        const prompt = data.prompt_suggestion || `请把文件 ${file.name} 整理成文档。`;
        if (sid) {
          const images = data.is_image && data.saved_path ? [data.saved_path] : [];
          await client.post(`/instances/${sid}/chat/input`, { text: prompt, images });
          setMobileTab('chat');
        }
      }
      toast(t('docs_view.import_sent', { count: files.length }));
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setImporting(false);
    }
  };

  const onDragEnter = (e) => {
    if (!e.dataTransfer?.types?.includes('Files')) return;
    e.preventDefault();
    dragDepth.current += 1;
    setDragging(true);
  };
  const onDragLeave = (e) => {
    if (!e.dataTransfer?.types?.includes('Files')) return;
    e.preventDefault();
    dragDepth.current = Math.max(0, dragDepth.current - 1);
    if (dragDepth.current === 0) setDragging(false);
  };
  const onDragOver = (e) => {
    if (!e.dataTransfer?.types?.includes('Files')) return;
    e.preventDefault();
  };
  const onDrop = (e) => {
    if (!e.dataTransfer?.files?.length) return;
    e.preventDefault();
    dragDepth.current = 0;
    setDragging(false);
    const { files, skippedFolders } = pickDroppedFiles(e.dataTransfer);
    if (skippedFolders) toast(t('files.folder_not_allowed'), 'error');
    if (files.length) handleImportFiles(files);
  };

  const askAiDraft = async () => {
    let sid = activeSession?.id;
    if (!sid) sid = await createChatSession('claude');
    if (sid) {
      sendToChat(sid, t('docs_view.ai_draft_prompt'));
      setMobileTab('chat');
    }
  };

  const rows = useMemo(() => buildTreeRows(tree.items, filter, collapsed), [tree.items, filter, collapsed]);
  const toggleDir = (p) =>
    setCollapsed((s) => {
      const n = new Set(s);
      n.has(p) ? n.delete(p) : n.add(p);
      return n;
    });

  // 相对路径图片解析成 /api/fs/raw
  const imageUrl = useCallback(
    (relImg) => {
      if (!selected || !project) return null;
      const dir = selected.includes('/') ? selected.slice(0, selected.lastIndexOf('/')) : '';
      const full = dir ? `${project.replace(/[\\/]+$/, '')}/${dir}/${relImg}` : `${project.replace(/[\\/]+$/, '')}/${relImg}`;
      return deviceUrlWith(`/api/fs/raw?path=${enc(full)}`, device);
    },
    [project, selected, device],
  );

  if (tree.loading) return <div className="docs-empty"><Spinner size={24} /></div>;
  if (tree.error) {
    // 保留父目录末尾的分隔符，兼容 / 和 Windows 盘符根目录。
    const path = project.trim().replace(/[\\/]+$/, '');
    const name = baseName(path);
    const parent = path.slice(0, -name.length);
    const missing = tree.error.code === 'NOT_FOUND' && tree.error.params?.path === project.trim();
    const createFolder = async () => {
      setCreatingFolder(true);
      try {
        await client.post('/fs/mkdir', { path: parent, name });
        await loadTree(false);
      } catch (err) {
        toast(errorText(t, err), 'error');
      } finally {
        setCreatingFolder(false);
      }
    };
    return (
      <div className="docs-empty">
        <FolderOpen size={32} aria-hidden="true" />
        <strong role="alert">{missing ? t('docs_view.folder_unavailable') : errorText(t, tree.error)}</strong>
        <span className="mono" style={{ overflowWrap: 'anywhere' }}>{project}</span>
        {missing && parent && name && canEdit && can(me, 'write_files') && (
          <Button busy={creatingFolder} onClick={createFolder}>{t('docs_view.create_folder')}</Button>
        )}
        <Button variant="ghost" icon={RefreshCw} disabled={creatingFolder} onClick={() => loadTree(false)}>{t('action.refresh')}</Button>
      </div>
    );
  }

  const lastEdit = doc.last_edit;

  return (
    <div
      className="docs-view"
      data-tab={mobileTab}
      onDragEnter={onDragEnter}
      onDragLeave={onDragLeave}
      onDragOver={onDragOver}
      onDrop={onDrop}
    >
      {/* 手机顶部两标签：文档 | 对话 */}
      <div className="docs-mobile-tabs" role="tablist">
        <button type="button" role="tab" className="docs-mobile-tab" aria-selected={mobileTab === 'docs'} data-on={mobileTab === 'docs' ? '' : undefined} onClick={() => setMobileTab('docs')}>
          <FileText size={15} aria-hidden="true" />
          {t('docs_view.docs_tab')}
        </button>
        <button type="button" role="tab" className="docs-mobile-tab" aria-selected={mobileTab === 'chat'} data-on={mobileTab === 'chat' ? '' : undefined} onClick={() => setMobileTab('chat')}>
          <MessageSquare size={15} aria-hidden="true" />
          {t('docs_view.chat_tab')}
        </button>
      </div>

      <div className="docs-grid">
        <div className="docs-drawer-backdrop" data-open={mobileFilesOpen ? '' : undefined} onClick={() => setMobileFilesOpen(false)} />

        {/* ---------------- 左栏：文档树 ---------------- */}
        <aside className="docs-tree-pane" data-mobile-open={mobileFilesOpen ? '' : undefined}>
          <div className="docs-tree-head">
            <span className="docs-tree-title">{t('docs_view.files_title')}</span>
            <div className="inline" style={{ gap: 4 }}>
              {canEdit && (
                <button type="button" className="btn btn-plain btn-sm" onClick={() => setNewDocOpen(true)} title={t('docs_view.new_doc')}>
                  <FilePlus size={14} aria-hidden="true" />
                  {t('docs_view.new_short')}
                </button>
              )}
              <button type="button" className="btn btn-plain btn-sm docs-mobile-files-btn" onClick={() => setMobileFilesOpen(false)} aria-label={t('action.close')}>
                <X size={14} aria-hidden="true" />
              </button>
            </div>
          </div>

          <label className="docs-tree-search">
            <Search size={14} aria-hidden="true" />
            <input value={filter} onChange={(e) => setFilter(e.target.value)} placeholder={t('docs_view.search')} />
          </label>

          <div className="docs-tree-list">
            {rows.length === 0 ? (
              <div className="muted small center" style={{ padding: '20px 10px' }}>
                {t('docs_view.empty_tree')}
              </div>
            ) : (
              rows.map((item) =>
                item.is_dir ? (
                  <button
                    key={item.path}
                    type="button"
                    className="docs-tree-item docs-tree-dir"
                    style={{ paddingLeft: 8 + item.depth * 14 }}
                    onClick={() => toggleDir(item.path)}
                  >
                    {collapsed.has(item.path) ? <ChevronRight size={14} aria-hidden="true" /> : <ChevronDown size={14} aria-hidden="true" />}
                    {collapsed.has(item.path) ? <Folder size={14} aria-hidden="true" /> : <FolderOpen size={14} aria-hidden="true" />}
                    <span className="ellipsis">{item.name}</span>
                  </button>
                ) : (
                  <button
                    key={item.path}
                    type="button"
                    className="docs-tree-item"
                    data-active={selected === item.path ? '' : undefined}
                    style={{ paddingLeft: 12 + item.depth * 14 }}
                    onClick={() => {
                      setSelected(item.path);
                      setMobileFilesOpen(false);
                    }}
                  >
                    <FileText size={14} aria-hidden="true" />
                    <span className="ellipsis">{item.name}</span>
                  </button>
                ),
              )
            )}
          </div>

          <div className="docs-tree-foot">
            <span className="docs-mode-pill" data-off={!tree.doc_mode ? '' : undefined}>
              {tree.doc_mode ? t('docs_view.auto_commit_on') : t('docs_view.auto_commit_off')}
            </span>
            <button type="button" className="btn btn-plain btn-sm" onClick={() => loadTree(true)} title={t('action.refresh')}>
              <RefreshCw size={13} aria-hidden="true" />
            </button>
          </div>
        </aside>

        {/* ---------------- 中栏：文档阅读 ---------------- */}
        <section className="docs-reader-pane">
          <div className="docs-toolbar">
            <div className="docs-toolbar-left">
              <button type="button" className="btn btn-ghost btn-sm docs-mobile-files-btn" onClick={() => setMobileFilesOpen(true)}>
                <Menu size={15} aria-hidden="true" />
                {t('docs_view.files_btn')}
              </button>
              <span className="docs-filepath ellipsis" title={selected}>
                {selected || t('docs_view.select_doc')}
              </span>
            </div>
            <div className="docs-toolbar-acts">
              {selected && canEdit && !editing && (
                <button type="button" className="btn btn-ghost btn-sm" onClick={startEdit}>
                  <PenLine size={14} aria-hidden="true" />
                  {t('docs_view.manual_edit')}
                </button>
              )}
              {selected && (
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => setHistOpen((v) => !v)}>
                  <History size={14} aria-hidden="true" />
                  {t('docs_view.versions')}
                </button>
              )}
              {selected && canEdit && (
                <button type="button" className="btn btn-ghost btn-sm" onClick={openShareModal}>
                  <Share2 size={14} aria-hidden="true" />
                  {t('docs_view.share')}
                </button>
              )}
              {selected && (
                <button type="button" className="btn btn-plain btn-sm" onClick={() => loadFile(selected)} title={t('action.refresh')}>
                  <RefreshCw size={14} aria-hidden="true" />
                </button>
              )}
            </div>
          </div>

          {!canEdit && (
            <div className="docs-readonly-banner">
              <span>{t('docs_view.readonly_hint')}</span>
            </div>
          )}

          {selected && !editing && lastEdit && (
            <div className="docs-edit-banner">
              <div className="docs-edit-banner-main">
                <Sparkles size={14} aria-hidden="true" />
                <span>
                  {lastEdit.engine === 'manual'
                    ? t('docs_view.banner_manual', {
                        author: lastEdit.author_name || t('mem.owner_unnamed'),
                        count: Math.max(1, lastEdit.changed_blocks || 1),
                        time: relativeTime(t, lastEdit.timestamp_ms),
                      })
                    : lastEdit.engine === 'rollback'
                      ? t('docs_view.banner_rollback', {
                          author: lastEdit.author_name || t('mem.owner_unnamed'),
                          time: relativeTime(t, lastEdit.timestamp_ms),
                        })
                      : t('docs_view.banner_ai', {
                          author: lastEdit.author_name || t('mem.owner_unnamed'),
                          engine: engineLabel(lastEdit.engine, t),
                          count: Math.max(1, lastEdit.changed_blocks || 1),
                          time: relativeTime(t, lastEdit.timestamp_ms),
                        })}
                </span>
              </div>
              <div className="docs-edit-banner-acts">
                {doc.changed_paragraphs.length > 0 && showHighlights && (
                  <button type="button" className="btn btn-plain btn-sm" onClick={() => setShowHighlights(false)}>
                    {t('docs_view.clear_highlight')}
                  </button>
                )}
                {canRollback && lastEdit.commit && lastEdit.engine !== 'init' && (
                  <button type="button" className="btn btn-ghost btn-sm" disabled={rollingBack} onClick={undoLastEdit}>
                    <RotateCcw size={13} aria-hidden="true" />
                    {t('docs_view.undo')}
                  </button>
                )}
              </div>
            </div>
          )}

          {!selected ? (
            <div className="docs-empty">
              <FileText size={34} aria-hidden="true" />
              <p>{t('docs_view.empty_hint')}</p>
              {canEdit && (
                <div className="inline">
                  <Button onClick={askAiDraft}>
                    <Sparkles size={15} aria-hidden="true" />
                    {t('docs_view.draft_with_ai')}
                  </Button>
                  <Button variant="ghost" onClick={() => setNewDocOpen(true)}>
                    <FilePlus size={15} aria-hidden="true" />
                    {t('docs_view.new_blank')}
                  </Button>
                </div>
              )}
            </div>
          ) : editing ? (
            <div className="docs-editor-wrap">
              <textarea
                className="docs-editor-textarea"
                value={draftContent}
                onChange={(e) => setDraftContent(e.target.value)}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
                    e.preventDefault();
                    saveEdit();
                  }
                }}
              />
              <div className="docs-editor-bar">
                <span className="muted small">{t('docs_view.manual_edit_tip')}</span>
                <div className="inline">
                  <Button variant="ghost" onClick={() => setEditing(false)}>
                    {t('action.cancel')}
                  </Button>
                  <Button busy={saving} onClick={saveEdit}>
                    {t('action.save')}
                  </Button>
                </div>
              </div>
            </div>
          ) : (
            <div className="docs-reader-body" ref={readerRef}>
              {doc.loading ? (
                <div className="center" style={{ padding: 48 }}>
                  <Spinner size={22} />
                </div>
              ) : (
                <div className="docs-reader-inner">
                  <Markdown text={doc.content} imageUrl={imageUrl} />
                </div>
              )}
            </div>
          )}

          {/* 版本历史抽屉 */}
          {histOpen && (
            <div className="docs-history-drawer">
              <div className="docs-history-head">
                <strong>{t('docs_view.versions')}</strong>
                <button type="button" className="btn btn-plain btn-sm" onClick={() => setHistOpen(false)} aria-label={t('action.close')}>
                  <X size={16} aria-hidden="true" />
                </button>
              </div>
              <div className="docs-history-list">
                {histLoading ? (
                  <div className="center" style={{ padding: 24 }}>
                    <Spinner size={18} />
                  </div>
                ) : histItems.length === 0 ? (
                  <p className="muted small center" style={{ padding: 20 }}>
                    {t('docs_view.no_history')}
                  </p>
                ) : (
                  histItems.map((h) => (
                    <div
                      key={h.commit}
                      className="docs-hist-item"
                      data-active={activeCommit === h.commit ? '' : undefined}
                      onClick={() => openDiff(h.commit)}
                      role="button"
                      tabIndex={0}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') openDiff(h.commit);
                      }}
                    >
                      <div className="docs-hist-top">
                        <span className="docs-hist-who">
                          {h.author_name || t('mem.owner_unnamed')}
                          <span className="docs-engine-tag">{engineLabel(h.engine, t)}</span>
                        </span>
                        <span className="muted">{relativeTime(t, h.timestamp_ms)}</span>
                      </div>
                      <div className="docs-hist-prompt">{h.prompt}</div>
                      <div className="between small muted">
                        <span>{t('docs_view.changed_blocks', { count: Math.max(1, h.changed_blocks || 1) })}</span>
                        {canRollback && (
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm"
                            disabled={rollingBack}
                            onClick={(e) => {
                              e.stopPropagation();
                              doRollback(h.commit, h.short);
                            }}
                          >
                            <RotateCcw size={12} aria-hidden="true" />
                            {t('docs_view.rollback_to')}
                          </button>
                        )}
                      </div>
                    </div>
                  ))
                )}
              </div>

              {activeCommit && (
                <div className="docs-diff-box">
                  <div className="between small">
                    <strong>{t('docs_view.diff_preview')}</strong>
                    <span className="mono muted">{activeCommit.slice(0, 8)}</span>
                  </div>
                  {diffLoading ? (
                    <div className="center" style={{ padding: 12 }}>
                      <Spinner size={16} />
                    </div>
                  ) : diffData?.diff ? (
                    <pre className="docs-diff-pre">
                      {diffData.diff.split('\n').map((line, i) => {
                        const cls = line.startsWith('+') && !line.startsWith('+++')
                          ? 'add'
                          : line.startsWith('-') && !line.startsWith('---')
                            ? 'del'
                            : line.startsWith('@@')
                              ? 'hunk'
                              : '';
                        return (
                          <span key={i} className={`docs-diff-line ${cls}`}>
                            {line}
                          </span>
                        );
                      })}
                    </pre>
                  ) : (
                    <span className="muted small">{t('docs_view.no_diff')}</span>
                  )}
                </div>
              )}
            </div>
          )}
        </section>

        {/* ---------------- 右栏：AI 对话 ---------------- */}
        <section className="docs-chat-pane">
          <div className="docs-chat-head">
            <Select
              className="docs-chat-select"
              value={activeSession?.id ?? ''}
              onChange={(e) => setSessionId(e.target.value)}
              aria-label={t('docs_view.select_chat')}
            >
              {projectChats.length === 0 ? (
                <option value="">{t('docs_view.no_chat')}</option>
              ) : (
                projectChats.map((c) => (
                  <option key={c.id} value={c.id}>
                    {sessionTitle(c)} ({c.launch})
                  </option>
                ))
              )}
            </Select>
            {canEdit && (
              <>
                <input
                  ref={fileInputRef}
                  type="file"
                  multiple
                  accept=".doc,.docx,.pdf,.ppt,.pptx,.xls,.xlsx,.png,.jpg,.jpeg,.webp,.gif,.txt,.md"
                  style={{ display: 'none' }}
                  onChange={(e) => {
                    handleImportFiles(e.target.files);
                    e.target.value = '';
                  }}
                />
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  disabled={importing}
                  onClick={() => fileInputRef.current?.click()}
                  title={t('docs_view.import_btn_tip')}
                >
                  <Upload size={14} aria-hidden="true" />
                </button>
              </>
            )}
            {can(me, 'new_chat') && (
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                disabled={creatingChat}
                onClick={() => createChatSession('claude')}
                title={t('docs_view.new_chat')}
              >
                <Plus size={14} aria-hidden="true" />
              </button>
            )}
          </div>

          {selected && (
            <div className="docs-chat-context-pill">
              <span className="ellipsis">{t('docs_view.viewing_context', { path: selected })}</span>
              {!canEdit && <span>{t('docs_view.readonly_tag')}</span>}
            </div>
          )}

          <div className="docs-chat-body">
            {activeSession ? (
              <ChatView
                key={activeSession.id}
                id={activeSession.id}
                launch={activeSession.launch}
                workdir={project}
                active
                readOnly={!can(me, 'write_session', activeSession)}
                footer={<p className="docs-readonly-banner">{t('docs_view.viewer_chat_hint')}</p>}
              />
            ) : (
              <div className="docs-chat-empty">
                <Sparkles size={28} aria-hidden="true" />
                <p>{t('docs_view.start_chat_hint')}</p>
                <div className="inline">
                  <Button busy={creatingChat} onClick={() => createChatSession('claude')}>
                    Claude
                  </Button>
                  <Button variant="ghost" busy={creatingChat} onClick={() => createChatSession('codex')}>
                    Codex
                  </Button>
                  <Button variant="ghost" busy={creatingChat} onClick={() => createChatSession('agy')}>
                    Antigravity
                  </Button>
                </div>
              </div>
            )}
          </div>
        </section>
      </div>

      {/* 拖入导入浮层 */}
      {dragging && (
        <div className="docs-drop-overlay">
          <Upload size={34} aria-hidden="true" />
          <strong>{t('docs_view.drop_title')}</strong>
          <span className="small muted">{t('docs_view.drop_sub')}</span>
        </div>
      )}

      {/* 新建文档弹窗 */}
      <Modal open={newDocOpen} onClose={() => setNewDocOpen(false)} title={t('docs_view.new_doc')}>
        <form onSubmit={createBlankDoc} className="stack">
          <Field label={t('docs_view.doc_name_label')}>
            <input
              value={newDocName}
              onChange={(e) => setNewDocName(e.target.value)}
              placeholder={t('docs_view.doc_name_placeholder')}
              autoFocus
            />
          </Field>
          <div className="between">
            <Button
              type="button"
              variant="ghost"
              onClick={() => {
                setNewDocOpen(false);
                askAiDraft();
              }}
            >
              <Sparkles size={14} aria-hidden="true" />
              {t('docs_view.draft_with_ai')}
            </Button>
            <div className="inline">
              <Button type="button" variant="ghost" onClick={() => setNewDocOpen(false)}>
                {t('action.cancel')}
              </Button>
              <Button type="submit" busy={newDocBusy} disabled={!newDocName.trim()}>
                {t('docs_view.create_btn')}
              </Button>
            </div>
          </div>
        </form>
      </Modal>

      {/* 实时只读分享弹窗 */}
      <Modal open={shareOpen} onClose={() => setShareOpen(false)} title={t('docs_view.share_title')} wide>
        <div className="stack">
          <p className="muted small">{t('docs_view.share_intro')}</p>
          <ShareOriginPicker state={shareOrigin} onCloseModal={() => setShareOpen(false)} />
          <div className="inline">
            <Button busy={shareBusy} disabled={!shareOrigin.origin} onClick={makeShare}>
              <Share2 size={14} aria-hidden="true" />
              {t('docs_view.share_create')}
            </Button>
            {latestShareUrl && (
              <a className="btn btn-ghost btn-sm" href={latestShareUrl} target="_blank" rel="noopener noreferrer">
                <ExternalLink size={14} aria-hidden="true" />
                {t('action.open')}
              </a>
            )}
          </div>
          {shares.length > 0 && (
            <div className="stack">
              <strong className="small">{t('docs_view.share_active', { count: shares.length })}</strong>
              {shares.map((s) => {
                const url = shareOrigin.origin ? buildShareUrl(shareOrigin.origin, `/s/doc/${s.token}`) : `/s/doc/${s.token}`;
                return (
                  <div key={s.token} className="docs-share-row">
                    <span className="docs-share-url" title={url}>
                      {url}
                    </span>
                    <button
                      type="button"
                      className="btn btn-plain btn-sm"
                      onClick={async () => {
                        if (await copyText(url)) toast(t('action.copied'));
                      }}
                    >
                      <Copy size={13} aria-hidden="true" />
                    </button>
                    {shareOrigin.origin && (
                      <a className="btn btn-plain btn-sm" href={url} target="_blank" rel="noopener noreferrer" title={t('action.open')}>
                        <ExternalLink size={13} aria-hidden="true" />
                      </a>
                    )}
                    <button type="button" className="btn btn-plain btn-sm" onClick={() => removeShare(s.token)} title={t('docs_view.share_revoke')}>
                      <Trash2 size={13} aria-hidden="true" />
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </Modal>
    </div>
  );
}

export default DocsView;
