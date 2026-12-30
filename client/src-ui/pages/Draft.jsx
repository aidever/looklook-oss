// 草稿新会话：点“新会话”（侧栏、Ctrl+Shift+O、项目上的 +、标签栏的 +、手机右下角）马上出现，全局新开用随手聊，项目内新开沿用项目；
// 写下第一句、回车才新建并启动，不发出去不会启动任何东西。上面换项目（按电脑分组、可以搜），输入框上换类型、账号、全部权限，
// ⋯ 里是名字、Shell、开机自动启动、Docker；AI 工具旁边有常用任务模板（PromptTemplates.jsx）。终端点了马上开，不用草稿。
// 发出去后会话马上打开：Claude Code、Codex 的第一句（连同图片）等对话起来了再发（shared/firstSend.js），
// 其他的交给电脑在启动时带上（prompt）。没写完的字按项目存在浏览器里。
import { ArrowLeft, ArrowUp, AtSign, Check, ChevronDown, Container, FolderOpen, Folder, FolderPlus, Info, MoreHorizontal, Paperclip, Plus, Search, Server, ShieldCheck, Sparkles, TerminalSquare, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { pinnedSkillSelection, withSkills } from '../shared/composerSkills.js';
import { SafetyNote, useStatus } from '../App.jsx';
import { deviceApi, rememberTerminals, terminalDevice } from '../shared/api.js';
import { attachmentLimit, ATTACH_MAX, CHAT_LAUNCHES } from '../shared/chat.js';
import { AttachmentList } from '../shared/AttachmentCard.jsx';
import { localTarget } from '../shared/localFiles.js';
import { useFileDrop } from '../shared/useFileDrop.js';
import { confirmLargeFiles } from '../shared/chatUploads.js';
import { DeviceAvatar, deviceColor, LaunchIcon } from '../shared/brands.jsx';
import { formKey, formRevision, formSnapshot, hasDraftContent, readFormFiles, saveForm } from '../shared/newSessionDraft.js';
import { useMe } from '../shared/me.jsx';
import { consoleHost, consoleKey } from '../shared/consoleHost.js';
import { useNewSessionDraft } from '../shared/useNewSessionDraft.js';
import { resolveDraftTarget } from '../shared/deviceScope.js';
import { deviceName, osLabel, useDevices } from '../shared/devices.jsx';
import { clearDraftBack, draftBack, queueFirst } from '../shared/firstSend.js';
import { useDraftModelPicker } from '../shared/useDraftModelPicker.jsx';
import { firstModelPreset, rememberCachedDraftModel } from '../shared/draftModels.js';
import { errorText } from '../shared/i18n.js';
import { isTouch } from '../shared/KeyBar.jsx';
import { usePreviewUrls } from '../shared/previewUrls.js';
import ImageViewer from '../shared/ImageViewer.jsx';
import PopMenu from '../shared/PopMenu.jsx';
import { useRouter } from '../shared/router.jsx';
import { baseName, isDraftProject, projectEntries, projectKey, projectPath, useSessions } from '../shared/sessions.jsx';
import { Button, ErrorNote, Spinner, Switch, useConfirm, useLoad, useToast } from '../shared/ui.jsx';
import { pickDroppedFiles } from '../shared/uploader.js';
import { AgyProfilePick, ClaudeProfilePick, CodexProfilePick } from './ClaudeProfiles.jsx';
import { DiscoverCard } from './AddProject.jsx';
import { Onboarding, useGuideShowsRemote } from './Onboarding.jsx';
import { AiLinks, DraftTip } from './Discover.jsx';
import PromptsMenu from './PromptTemplates.jsx';
import { AI_TOOLS, FULL_ACCESS, fullAccessFor, opensInPage, shortAgo, useSessionUi } from './Sessions.jsx';
import { BackendNote, FolderPicker, InstallProgress, Promotions, RemoteCard, ShellPicker } from './Terminals.jsx';
import { imeComposing } from '../shared/ime.js';
import { useComposeAssist } from '../shared/composeAssist.jsx';
import SwarmEasterEgg from '../shared/SwarmEasterEgg.jsx';
import { useLayer } from '../shared/layers.js';

// 留在草稿里的类型（写好第一句再开始）；终端点了马上开
const DRAFT_LAUNCHES = ['claude', 'codex', 'agy'];
// 第一句话能用在哪些类型上（AI 工具作为第一条消息，普通终端当作启动后运行的命令）
const PROMPT_LAUNCHES = ['claude', 'codex', 'agy', 'shell'];
const RECENT_N = 3;
// 上次在新建页选的工具（Claude Code / Codex / agy，及是否在终端里跑）：下次新建默认选它。
// 记在那台电脑上（/draft/launch），手机、别的浏览器打开都一样；本地这份只是打开时先用着，免得闪一下
const LAST_LAUNCH_KEY = consoleKey('looklook.last-launch');
const quickDirectory = status => typeof status?.quick_workdir === 'string' && status.quick_workdir.trim() ? status.quick_workdir : '';

const cleanLaunch = (v) => (v && DRAFT_LAUNCHES.includes(v.launch) ? { launch: v.launch, term: Boolean(v.term) } : null);
function readLastLaunch() {
  try {
    return cleanLaunch(JSON.parse(localStorage.getItem(LAST_LAUNCH_KEY) ?? 'null'));
  } catch {
    return null;
  }
}
function cacheLastLaunch(v) {
  try {
    localStorage.setItem(LAST_LAUNCH_KEY, JSON.stringify(v));
  } catch {
    /* 无痕模式等：只是不缓存 */
  }
}

/**
 * Docker 容器：点开后列出这台电脑上运行中的容器（docker ps），可以搜；选中后探测容器里的用户、默认目录和装了的工具。
 * 容器里的会话只有终端，没有对话界面。
 */
function DockerPick({ device, onPick }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState('');
  const [busy, setBusy] = useState(null);
  const [error, setError] = useState(null);
  const [list] = useLoad(() => (open ? deviceApi(device).get('/docker/containers').catch(() => ({ items: [], error: 'DOCKER_FAILED' })) : Promise.resolve(null)), [open, device]);
  const pick = async (c) => {
    setBusy(c.name);
    setError(null);
    try {
      const p = await deviceApi(device).get(`/docker/containers/${encodeURIComponent(c.name)}`);
      onPick({ name: c.name, image: c.image, dir: p.workdir || '/', root: Boolean(p.root), user: p.user, tools: p.tools ?? [] });
    } catch (e) {
      setError(e);
    } finally {
      setBusy(null);
    }
  };
  if (!open) {
    return (
      <button type="button" className="ppick-item ppick-other" onClick={() => setOpen(true)}>
        <Container size={15} aria-hidden="true" />
        <span className="grow">{t('draft.docker')}</span>
        <span className="ppick-path">{t('draft.docker_hint')}</span>
      </button>
    );
  }
  const words = q.trim().toLowerCase();
  const items = (list?.items ?? []).filter((c) => !words || `${c.name} ${c.image} ${c.id}`.toLowerCase().includes(words));
  return (
    <div className="ppick-docker">
      <label className="slist-search ppick-search">
        <Search size={14} aria-hidden="true" />
        <input type="search" value={q} onChange={(e) => setQ(e.target.value)} placeholder={t('sess.docker_search')} aria-label={t('sess.docker_search')} spellCheck={false} autoFocus={!isTouch()} />
      </label>
      {!list ? (
        <div className="ppick-note"><Spinner size={14} /></div>
      ) : list.error ? (
        <p className="ppick-note">{t(`sess.docker_err.${list.error}`, { defaultValue: t('sess.docker_err.DOCKER_FAILED') })}</p>
      ) : items.length === 0 ? (
        <p className="ppick-note">{words ? t('sess.no_match') : t('sess.docker_none')}</p>
      ) : (
        items.map((c) => (
          <button key={c.id || c.name} type="button" className="ppick-item" onClick={() => pick(c)} disabled={Boolean(busy)} title={c.status}>
            {busy === c.name ? <Spinner size={15} /> : <Container size={15} aria-hidden="true" />}
            <span className="ellipsis grow">{c.name}</span>
            <span className="ppick-path mono ellipsis">{c.image}</span>
          </button>
        ))
      )}
      {error && <p className="ppick-note warn-text">{errorText(t, error)}</p>}
    </div>
  );
}

/** 文件夹选择弹窗用的“客户端”：把 `/fs/list` 换成容器里的文件夹列表（字段一样）。 */
function containerFs(device, name) {
  return { get: (url) => deviceApi(device).get(url.replace(/^\/fs\/list\?/, `/docker/containers/${encodeURIComponent(name)}/fs?`)) };
}

function projectKind(p) {
  if (p?.container) return 'docker';
  if (typeof p?.workdir === 'string' && p.workdir.startsWith('ssh://')) return 'ssh';
  return 'local';
}

function splitSmartPath(raw, kind) {
  const text = String(raw ?? '');
  if (!text) return { prefix: '', leaf: '' };
  if (kind === 'ssh') return { prefix: '', leaf: text.replace(/^ssh:\/\//, '') };
  if (kind === 'docker') {
    const idx = text.indexOf(':');
    if (idx > 0) return { prefix: text.slice(0, idx + 1), leaf: text.slice(idx + 1) };
    return { prefix: '', leaf: text };
  }
  const sep = text.includes('\\') && !text.includes('/') ? '\\' : '/';
  const parts = text.split(sep).filter(Boolean);
  if (parts.length <= 1) return { prefix: '', leaf: text };
  const leaf = parts.pop();
  if (parts.length <= 2) {
    const lead = text.startsWith(sep) ? sep : '';
    return { prefix: `${lead}${parts.join(sep)}${sep}`, leaf };
  }
  const parent = parts.pop();
  return { prefix: `…${sep}${parent}${sep}`, leaf };
}

function highlightMatch(text, query) {
  if (!text || !query) return text;
  const idx = text.toLowerCase().indexOf(query.toLowerCase());
  if (idx === -1) return text;
  return (
    <>
      {text.slice(0, idx)}
      <mark>{text.slice(idx, idx + query.length)}</mark>
      {text.slice(idx + query.length)}
    </>
  );
}

function ProjectKindIcon({ kind, size = 14 }) {
  if (kind === 'docker') return <Container size={size} aria-hidden="true" />;
  if (kind === 'ssh') return <Server size={size} aria-hidden="true" />;
  return <Folder size={size} aria-hidden="true" />;
}

/** 换项目：按电脑分组列出项目（当前电脑置顶、支持按电脑筛选与键盘导航），分组头可浏览文件夹、底部“添加项目”。 */
function ProjectPicker({ device, workdir, container, quick, noQuick, onPick, onClose }) {
  useLayer(true, onClose);
  const { t } = useTranslation();
  const devices = useDevices();
  const s = useSessions();
  const ui = useSessionUi();
  const ref = useRef(null);
  const bodyRef = useRef(null);
  const searchRef = useRef(null);
  const [q, setQ] = useState('');
  const [devFilter, setDevFilter] = useState('all');
  const [focusIdx, setFocusIdx] = useState(0);
  // 正在浏览哪台电脑的文件夹：{ dev }，dev 只有一台电脑时是 null，所以不能直接用 null 表示“没打开”
  const [browse, setBrowse] = useState(null);

  const rawDevs = devices.multi ? devices.items.filter((d) => d.online) : [null];
  // 当前设备置顶，其余保持原序
  const devs = devices.multi
    ? [...rawDevs].sort((a, b) => (a.id === device ? -1 : b.id === device ? 1 : 0))
    : rawDevs;

  const words = q.trim().toLowerCase();
  const onlineProjects = [
    ...devs.filter(d => !noQuick.has(d?.id ?? null))
      .map(d => ({ device: d?.id ?? null, key: 'quick', quick: true, workdir: '', name: t('draft.quick') })),
    ...s.projects.filter((p) => !p.offline && !p.quick && p.status !== 'missing'),
  ];
  const fits = (p, dev) => {
    if (!words) return true;
    const devText = dev ? `${deviceName(t, dev)} ${osLabel(dev.os)}` : '';
    return `${p.name} ${p.workdir ?? ''} ${p.container?.name ?? ''} ${p.container?.dir ?? ''} ${devText}`.toLowerCase().includes(words);
  };

  const groups = devs
    .filter((d) => devFilter === 'all' || (d?.id ?? null) === devFilter)
    .map((d) => ({
      dev: d,
      items: onlineProjects.filter((p) => p.device === (d?.id ?? null) && fits(p, d)).slice(0, words ? 30 : 12),
    }))
    .filter((g) => !words || g.items.length > 0);

  const flatItems = groups.flatMap((g) => g.items);
  const safeFocus = flatItems.length ? Math.min(focusIdx, flatItems.length - 1) : -1;

  useEffect(() => {
    if (!isTouch() && !searchRef.current) ref.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    const close = (e) => !ref.current?.contains(e.target) && !browse && onClose();
    const onKey = (e) => {
      if (browse || imeComposing(e)) return;
      if (e.key === 'Escape') {
        onClose();
      } else if (e.key === 'ArrowDown' && flatItems.length) {
        e.preventDefault();
        setFocusIdx((i) => (i + 1) % flatItems.length);
      } else if (e.key === 'ArrowUp' && flatItems.length) {
        e.preventDefault();
        setFocusIdx((i) => (i - 1 + flatItems.length) % flatItems.length);
      } else if (e.key === 'Enter' && safeFocus >= 0 && flatItems[safeFocus]) {
        // 仅在焦点在弹窗内部或搜索框时由回车直接切换，避免抢占外部按钮
        if (document.activeElement === searchRef.current || document.activeElement === ref.current) {
          e.preventDefault();
          const p = flatItems[safeFocus];
          onPick(p.device, p.container ? '' : p.workdir, p.container ?? null, !!p.quick);
        }
      }
    };
    document.addEventListener('pointerdown', close);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', close);
      document.removeEventListener('keydown', onKey);
    };
  }, [browse, flatItems, safeFocus, onClose, onPick]);

  useEffect(() => {
    if (safeFocus < 0 || !bodyRef.current) return;
    bodyRef.current.querySelector(`[data-pidx="${safeFocus}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [safeFocus]);

  const showSearch = onlineProjects.length > 6 || devs.length > 1;
  const showChips = devices.multi && devs.length > 1;
  let runningIdx = 0;

  return (
    <div className="ppick draft-ppick" ref={ref} tabIndex={-1} role="dialog" aria-label={t('draft.switch_project')}>
      {(showSearch || showChips) && (
        <div className="ppick-head">
          {showSearch && (
            <label className="ppick-searchbox">
              <Search size={14} aria-hidden="true" />
              <input
                ref={searchRef}
                type="text"
                value={q}
                onChange={(e) => {
                  setQ(e.target.value);
                  setFocusIdx(0);
                }}
                placeholder={devs.length > 1 ? t('draft.search_project_more') : t('draft.search_project')}
                aria-label={t('draft.search_project')}
                spellCheck={false}
                autoFocus={!isTouch()}
              />
              {q && (
                <button
                  type="button"
                  className="ppick-clear"
                  aria-label={t('draft.clear_filter')}
                  onClick={() => {
                    setQ('');
                    setFocusIdx(0);
                    searchRef.current?.focus();
                  }}
                >
                  <X size={12} aria-hidden="true" />
                </button>
              )}
            </label>
          )}
          {showChips && (
            <div className="ppick-chips" role="tablist" aria-label={t('acct.computers')}>
              <button
                type="button"
                role="tab"
                aria-selected={devFilter === 'all'}
                className={`ppick-chip ${devFilter === 'all' ? 'active' : ''}`}
                onClick={() => {
                  setDevFilter('all');
                  setFocusIdx(0);
                }}
              >
                <span>{t('draft.all_devices')}</span>
                <span className="ppick-chip-count">{onlineProjects.length}</span>
              </button>
              {devs.map((d) => {
                const count = onlineProjects.filter((p) => p.device === d.id).length;
                return (
                  <button
                    key={d.id}
                    type="button"
                    role="tab"
                    aria-selected={devFilter === d.id}
                    className={`ppick-chip ${devFilter === d.id ? 'active' : ''}`}
                    onClick={() => {
                      setDevFilter(d.id);
                      setFocusIdx(0);
                    }}
                  >
                    <span className="ppick-dot" style={{ background: deviceColor(devices, d.id) }} aria-hidden="true" />
                    <span className="ellipsis">{deviceName(t, d)}</span>
                    <span className="ppick-chip-count">{count}</span>
                  </button>
                );
              })}
            </div>
          )}
        </div>
      )}

      <div className="ppick-body" ref={bodyRef} role="listbox">
        {groups.map(({ dev: d, items: ps }) => (
          <div key={d?.id ?? 'one'} className="ppick-group">
            {d && (
              <div className="ppick-dev" style={{ '--dc': deviceColor(devices, d.id) }}>
                <DeviceAvatar device={d} size={18} />
                <b className="ellipsis">{highlightMatch(deviceName(t, d), words)}</b>
                <span className="ppick-dev-os">{osLabel(d.os)}</span>
                {d.id === device && <span className="ppick-cur-tag">{t('draft.current_device')}</span>}
                <button
                  type="button"
                  className="ppick-dev-browse"
                  title={t('sess.pick_other')}
                  onClick={() => setBrowse({ dev: d.id })}
                >
                  <FolderOpen size={12} aria-hidden="true" />
                  <span>{t('draft.browse_short')}</span>
                </button>
              </div>
            )}
            {ps.map((p) => {
              const myIdx = runningIdx++;
              const isCurrent = quick ? !!p.quick && p.device === device : !p.quick && isDraftProject(p, { device, workdir, container });
              const kind = projectKind(p);
              const fullPath = p.container ? `${p.container.name}:${p.container.dir}` : p.workdir;
              const smart = splitSmartPath(fullPath, kind);
              return (
                <button
                  key={p.key}
                  type="button"
                  role="option"
                  data-pidx={myIdx}
                  className={`ppick-row ${myIdx === safeFocus ? 'focused' : ''}`}
                  aria-pressed={isCurrent}
                  aria-selected={isCurrent}
                  title={fullPath}
                  onMouseMove={() => myIdx !== focusIdx && setFocusIdx(myIdx)}
                  onClick={() => onPick(p.device, p.container ? '' : p.workdir, p.container ?? null, !!p.quick)}
                >
                  <span className={`ppick-ico kind-${kind}`}>
                    <ProjectKindIcon kind={kind} size={14} />
                  </span>
                  <span className="ppick-main">
                    <span className="ppick-top">
                      <span className="ppick-name ellipsis">{highlightMatch(p.name, words)}</span>
                      {kind === 'ssh' && <span className="ppick-kind ssh">SSH</span>}
                      {kind === 'docker' && <span className="ppick-kind docker">Docker</span>}
                    </span>
                    {fullPath && (
                      <span className="ppick-sub mono">
                        {smart.prefix && <span className="ppick-sub-prefix">{highlightMatch(smart.prefix, words)}</span>}
                        <span className="ppick-sub-leaf">{highlightMatch(smart.leaf, words)}</span>
                      </span>
                    )}
                  </span>
                  {isCurrent && (
                    <span className="ppick-check" aria-hidden="true">
                      <Check size={15} />
                    </span>
                  )}
                </button>
              );
            })}
            {!d && !words && (
              <button type="button" className="ppick-item ppick-other" onClick={() => setBrowse({ dev: null })}>
                <FolderOpen size={15} aria-hidden="true" />
                <span className="grow">{t('sess.pick_other')}</span>
              </button>
            )}
          </div>
        ))}
        {words && flatItems.length === 0 && (
          <div className="ppick-empty">
            <p className="ppick-note">{t('sess.no_match')}</p>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => {
                setQ('');
                setDevFilter('all');
                setFocusIdx(0);
                searchRef.current?.focus();
              }}
            >
              {t('draft.clear_filter')}
            </button>
          </div>
        )}
      </div>

      <div className="ppick-foot">
        <button
          type="button"
          className="ppick-foot-add"
          onClick={() => {
            onClose();
            ui.addProject({ device });
          }}
        >
          <FolderPlus size={15} aria-hidden="true" />
          <span>{t('draft.add_project')}</span>
        </button>
        {!isTouch() && (
          <span className="ppick-keys" aria-hidden="true">
            <span><kbd>↑</kbd><kbd>↓</kbd> {t('draft.pick_keys_nav')}</span>
            <span><kbd>↵</kbd> {t('draft.pick_keys_go')}</span>
          </span>
        )}
      </div>

      <FolderPicker
        open={browse !== null}
        initial={browse && browse.dev === device ? workdir : ''}
        client={deviceApi(browse?.dev ?? null)}
        onClose={() => setBrowse(null)}
        onPick={(path) => onPick(browse.dev, path, null)}
      />
    </div>
  );
}

/** 草稿页：等项目列表到了再初始化（默认在当前项目、最近用过的项目里）。 */
export function DraftPane() {
  const s = useSessions();
  const ui = useSessionUi();
  if (s.loading) return <div className="draft draft-loading"><Spinner size={20} /></div>;
  return <DraftForm key={ui.start.nonce} />;
}

function DraftForm() {
  const { t } = useTranslation();
  const { path, navigate, up } = useRouter();
  const { status: selectedStatus, stale } = useStatus();
  const devices = useDevices();
  const s = useSessions();
  const ui = useSessionUi();
  const toast = useToast();
  const confirm = useConfirm();
  // 没起来的会话“回到草稿”时带回来的（字、图片、项目、类型）优先
  const [want] = useState(() => draftBack() ?? ui.start);
  // 优先恢复指定项目，其次用该设备返回的随手聊目录。
  const [initialTarget] = useState(() => resolveDraftTarget({
    want, projects: s.projects.filter(p => p.status !== 'missing'), multi: devices.multi, scope: devices.scope, selected: devices.selected,
  }));
  const [device, setDevice] = useState(initialTarget.device);
  const [quick, setQuick] = useState(Boolean(initialTarget.quick));
  const [directory, setWorkdir] = useState(initialTarget.workdir);
  const client = deviceApi(device);
  const remoteTarget = devices.multi && device && device !== devices.selected;
  const [remote, statusError, retryStatus, loadingRemote] = useLoad(async () =>
    remoteTarget ? { device, status: await client.get('/status') } : null, [device, remoteTarget]);
  // Never borrow a different computer's directory, permissions or capabilities while loading.
  const status = remoteTarget ? (remote?.device === device ? remote.status : {}) : selectedStatus;
  const workdir = quick ? quickDirectory(status) : directory;
  const [targetContainer, setContainer] = useState(initialTarget.container);
  // 编辑容器目录时保持草稿归属稳定，避免每输入一个字符都切换表单。
  const draftKey = quick ? JSON.stringify(['quick', device]) : projectKey(device, targetContainer ? `docker://${targetContainer.name}${targetContainer.dir}` : workdir);
  const project = quick ? null : s.projects.find(p => isDraftProject(p, { device, workdir, container: targetContainer }));
  // 上次选的工具（那台电脑上记的）优先于项目记的类型；都没有用 Claude Code
  const [lastLaunch, setLastLaunch] = useState(readLastLaunch);
  const initLaunch = (p) => lastLaunch?.launch ?? (DRAFT_LAUNCHES.includes(p?.launch) || p?.launch === 'custom' ? p.launch : 'claude');
  const user = selectedStatus.account.session?.user;
  const me = useMe();
  const keyFor = l => formKey(consoleHost.account?.(me,selectedStatus) ?? (quick && !me.solo ? me.member?.id : user?.id ?? user?.username ?? ''), draftKey, l);
  const legacyFor = l => quick || l === 'custom' ? null : draftKey;
  const [initial] = useState(() => {
    const requested = DRAFT_LAUNCHES.includes(want.launch) || want.launch === 'custom' ? want.launch : initLaunch(project);
    const launch = want.skill && !CHAT_LAUNCHES.includes(requested) ? (want.skill.tools?.find(l => CHAT_LAUNCHES.includes(l)) ?? 'codex') : requested;
    const key = keyFor(launch);
    const saved = formSnapshot(key, legacyFor(launch));
    if (want.restoreKey && (want.restoreKey !== key || hasDraftContent(saved))) {
      return { launch, saved, conflict: true };
    }
    const fields = {};
    if (typeof want.text === 'string' || want.skills?.length) fields.text = want.text ?? '';
    if (want.skills) fields.skills = want.skills;
    if (want.skill) fields.skills = pinnedSkillSelection(want.skill, saved.form.skills ?? []);
    if (want.launch || want.skill) fields.term = Boolean(want.term);
    return { launch, fields: Object.keys(fields).length ? fields : null, files: want.files, saved };
  });
  useEffect(() => {
    clearDraftBack(want, !initial.conflict);
    if (initial.conflict) toast(t('draft.back_conflict'), 'error');
  }, []);
  // 设备默认项和用户选择分开保存。慢网下，切换建议可能已经排进 React
  // 的更新队列，光在请求返回时检查 chosen 挡不住随后到达的第一笔输入。
  const [suggested, suggest] = useState(initial.launch);
  const [selectedLaunch, selectLaunch] = useState(null);
  const launch = selectedLaunch ?? suggested;
  const chosen = useRef(Boolean(want.launch || want.skill || Object.keys(initial.saved.form).length || initial.saved.filesRevision));
  const pinLaunch = () => {
    chosen.current = true;
    if (!selectedLaunch) selectLaunch(launch);
  };
  const key = keyFor(launch);
  const transfer = useRef(null);
  const { form, field, patch, attachments, setFiles, restoring, filesMissing, backup, clear } = useNewSessionDraft(
    key, initial, legacyFor(launch),
  );
  useLayoutEffect(() => {
    if (transfer.current?.key !== key) return;
    setFiles(transfer.current.files);
    transfer.current = null;
  }, [key]);
  const container = targetContainer && { ...targetContainer, dir: form.dir ?? targetContainer.dir };
  const at = { device, workdir, container };
  const termMode = form.term ?? (!quick && lastLaunch?.launch === launch && lastLaunch.term);
  const switching = useRef(0);
  const currentForm = useRef();
  currentForm.current = { key, form, attachments, workdir, device };
  const formLife = useRef(0);
  useLayoutEffect(() => {
    formLife.current++;
    return () => { formLife.current++; };
  }, [key]);
  const captureForm = () => {
    const life = formLife.current;
    const intended = currentForm.current;
    const visible = consoleHost.access?.lease();
    return () => {
      const active = currentForm.current;
      return life === formLife.current && (!visible || visible()) && active.key === intended.key &&
        active.device === intended.device && active.workdir === intended.workdir &&
        active.form === intended.form && active.attachments === intended.attachments;
    };
  };
  const setLaunch = async (l, term, superChat = false) => {
    const request = ++switching.current;
    pinLaunch();
    const targetKey = keyFor(l);
    const target = l !== launch ? formSnapshot(targetKey, legacyFor(l)) : null;
    const next = target?.form ?? form;
    const mode = term ?? next.term ?? false;
    const changes = { term: mode };
    if (superChat) changes.superMode = true;
    const carry = l !== launch && !termMode && !mode && CHAT_LAUNCHES.includes(l) && CHAT_LAUNCHES.includes(launch) && (form.text || form.skills?.length || attachments.length);
    if (carry && (restoring || filesMissing)) {
      // Opening another tool is allowed. Copying just the text would
      // silently bypass the choice to continue without the original files.
      toast(t('draft.kept_with_files'));
    } else if (carry) {
      const intended = captureForm();
      const other = await readFormFiles(targetKey, target.filesRevision);
      if (request !== switching.current || !intended()) return;
      if (formRevision(targetKey) !== target.revision) {
        toast(t('draft.other_changed'));
        return;
      }
      // Independent drafts take precedence. Never merge another tool's files into this message.
      if (Object.hasOwn(next, 'text') || next.skills?.length || target.filesRevision || other?.text?.length) {
        toast(t('chat.skill_existing'));
      } else {
        changes.text = form.text ?? '';
        changes.skills = form.skills ?? [];
        transfer.current = { key: targetKey, files: attachments };
      }
    }
    if (l === launch) patch(changes);
    else {
      saveForm(targetKey, { ...next, ...changes }, legacyFor(l), undefined, target.filesRevision);
      selectLaunch(l);
    }
    writeLastLaunch(l, mode);
  };
  const writeLastLaunch = (l, term) => {
    const v = cleanLaunch({ launch: l, term });
    if (!v) return;
    cacheLastLaunch(v);
    // 那台电脑的客户端太旧时没有这个接口：只是不记
    deviceApi(device).post('/draft/launch', v).catch(() => {});
  };
  const {
    text = '', profile = null, adv = false, name = '', shell = project?.shell ?? '',
    autoStart = Boolean(project?.auto_start), superMode = false,
  } = form;
  const setText = field('text');
  // 输入法提交和默认工具回包可能处在同一帧。捕获输入时一起锁定表单和
  // 当前字符串，避免 React 在冒泡阶段之前用旧受控值还原 DOM。
  const captureText = e => {
    const value = e.currentTarget.value;
    pinLaunch();
    setText(value);
  };
  const changeText = e => {
    if (e.nativeEvent.type !== 'input') captureText(e);
  };
  const setProfile = field('profile');
  const setAdv = field('adv');
  const setName = field('name');
  const setShell = field('shell');
  const setAutoStart = field('autoStart');
  const setSuperMode = field('superMode');
  const setFullAccess = field('fullAccess');
  useLayoutEffect(() => {
    if (Object.keys(form).length || attachments.length) pinLaunch();
  }, [form, attachments]);
  const sources = useMemo(() => attachments.map(({ file }) => file.size <= attachmentLimit(launch, file) && file.type.startsWith('image/') ? file : null), [attachments, launch]);
  const previews = usePreviewUrls(sources);
  const files = attachments.map((f, i) => ({ ...f, localPath: f.file.localPath, large: !f.file.localPath && f.file.size > attachmentLimit(launch, f.file), url: previews[i] }));
  const [viewImg, setViewImg] = useState(null);
  const [picking, setPicking] = useState(false);
  const [dirPick, setDirPick] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const input = useRef(null);
  const picker = useRef(null);
  const kb = useKeyboardInset();
  const narrow = useNarrow();
  const fileInput = useRef(null);
  // 那台电脑上记的上次选的工具：到了以后，用户还没自己选就照它改
  useEffect(() => {
    let live = true;
    client
      .get('/draft/launch')
      .then((r) => {
        const v = cleanLaunch(r?.last);
        if (!live || !v || chosen.current) return;
        cacheLastLaunch(v);
        setLastLaunch(v);
        suggest(v.launch);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [device]);
  const [tools, , reloadTools] = useLoad(() => client.get('/tools').catch(() => null), [device]);
  useEffect(() => {
    if (!quick || chosen.current || !tools?.tools || tools.tools[launch] || lastLaunch || restoring) return;
    const installed = CHAT_LAUNCHES.find(l => tools.tools[l]);
    if (installed) suggest(installed);
  }, [quick, launch, tools, lastLaunch, restoring]);
  const [shells] = useLoad(() => (adv ? client.get('/shells').catch(() => null) : Promise.resolve(null)), [device, adv]);
  useEffect(() => {
    if (!quick && !workdir && !container && status?.settings?.default_workdir) setWorkdir(status.settings.default_workdir);
  }, [quick, workdir, container?.name, status?.settings?.default_workdir]);
  // 标签只记恢复位置，正文和文件仍由 useNewSessionDraft 按表单键保存。
  const hasInput = Boolean(text.trim() || form.skills?.length || name.trim() || form.shell?.trim() || form.dir?.trim() || attachments.length);
  useLayoutEffect(() => {
    if (isTouch() || (!hasInput && restoring)) return;
    ui.setDraftTab(hasInput ? {
      key, device, quick, workdir: quick ? '' : workdir, container: targetContainer, launch, term: Boolean(termMode),
    } : null);
  }, [key, device, quick, workdir, targetContainer, launch, termMode, hasInput, restoring]);
  // 侧栏、标签栏显示“新会话 · 草稿”
  useEffect(() => {
    ui.setDraftAt(at);
    return () => ui.setDraftAt(null);
  }, [device, workdir, container?.name, container?.dir]);
  // 手机上不主动聚焦（会弹出输入法）；点侧栏里的“新会话 · 草稿”时也回到输入框；Cmd/Ctrl+K 快速切换设备/项目
  useEffect(() => {
    const focus = () => !consoleHost.access?.shellFocused() && input.current?.focus();
    if (!isTouch()) focus();
    const onKey = (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPicking((v) => !v);
      }
    };
    window.addEventListener('ll-draft-focus', focus);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('ll-draft-focus', focus);
      window.removeEventListener('keydown', onKey);
    };
  }, []);
  useEffect(() => {
    const el = input.current;
    if (!el) return;
    el.style.height = 'auto';
    // 按看得见的高度算（手机上软键盘弹着时 innerHeight 不变）：输入框长高了也不会把下面的按钮挤到键盘后面
    const vh = window.visualViewport?.height ?? window.innerHeight;
    el.style.height = `${Math.min(el.scrollHeight, Math.round(vh * (isTouch() ? 0.28 : 0.35)))}px`;
  }, [text, kb]);
  const pickProject = (dev, dir, c = null, isQuick = false) => {
    setQuick(isQuick);
    setPicking(false);
    setDevice(dev);
    setContainer(c);
    setWorkdir(c ? '' : dir);
    const p = s.projects.find((x) => isDraftProject(x, { device: dev, workdir: c ? '' : dir, container: c }));
    if (p && !chosen.current) suggest(initLaunch(p));
    setTimeout(() => !isTouch() && input.current?.focus(), 0);
  };
  const fullAccess = form.fullAccess ?? (!quick && fullAccessFor(project, status?.settings));
  const missing = (l) => (container ? AI_TOOLS.includes(l) && Array.isArray(container.tools) && !container.tools.includes(l) : AI_TOOLS.includes(l) && tools && !tools.tools?.[l]);
  const toolName = t(`launch.${launch}.title`);
  const canFull = FULL_ACCESS.includes(launch);
  const allowed = selectedStatus.account.allowed;
  const devObj = devices.multi ? devices.byId(device) : null;
  const offline = devices.multi && !devObj?.online;
  // Older computers have no Quick Chat folder. Let the user choose a
  // project before typing. Never infer a directory or move an existing draft.
  const remoteReady = !loadingRemote && !statusError && remote?.device === device && !!remote?.status?.account;
  const noQuick = new Set();
  if (!stale && !quickDirectory(selectedStatus)) noQuick.add(devices.multi ? devices.selected : null);
  if (remoteTarget && remoteReady && !quickDirectory(status)) noQuick.add(device);
  const needsProject = quick && noQuick.has(device);
  // A late tool suggestion can start another attachment lookup while this
  // picker is open. It does not give an older computer a Quick Chat folder.
  // Wait for restoration before opening the picker or submitting, as below.
  const chooseFolder = needsProject && !hasInput && !filesMissing;
  const offered = useRef(false);
  useEffect(() => {
    if (!needsProject || !allowed || stale || offline || restoring || offered.current) return;
    offered.current = true;
    if ((ui.start.nonce || path === '/new') && chooseFolder && !initial.conflict) setPicking(true);
  }, [needsProject, allowed, stale, offline, restoring, ui.start.nonce, path, chooseFolder, initial.conflict]);
  // 有对话界面的（Claude Code、Codex）：第一句连同图片等对话起来了再发；其他的交给电脑在启动时带上，没法带图片
  const canChat = CHAT_LAUNCHES.includes(launch) && !container && Boolean(status.capabilities?.persistent);
  const willChat = canChat && !termMode;
  const superSession = superMode && willChat && !container;
  // 类型按钮上写清楚开出来的是对话界面还是终端
  const modeName = t(willChat ? 'sess.mode.chat' : 'sess.mode.term_short');
  // 选模型：那台电脑上的 Claude Code / Codex / Antigravity 自己列的（对话界面才能先选好）；
  // 先显示缓存。agy 每次向客户端核对账号和偏好，客户端合并探测请求。
  const pickModel = willChat && (launch === 'claude' || launch === 'codex' || launch === 'agy');
  const { picker: modelPicker, model, effort, modelTouched, effortTouched } = useDraftModelPicker({
    client, device, launch, profile, pickModel, form, patch,
  });
  // @ 文件、/ 和 $ 技能的提示（和对话页输入框一样）：按要开的工具、项目目录取
  const mentionDir = container || (quick && status.quick_isolated) ? '' : workdir;
  const assist = useComposeAssist({ client, device, agent: !container && launch !== 'custom' ? launch : null, workdir: mentionDir, text, setText, area: input, selected: form.skills ?? [], setSelected: field('skills'), disabled: busy });
  // 选中模板：填进输入框，不发送；已经写了字就接在后面
  const pickPrompt = (p) => {
    setText((cur) => (cur.trim() ? `${cur.trimEnd()}\n\n${p}` : p));
    input.current?.focus();
  };
  // 手机上的“＋”菜单：引用文件、技能、附件（模板接在后面，见 PromptsMenu 的 extra）
  const typeText = missing(launch) ? `${toolName} · ${t('sess.not_installed')}` : launch === 'custom' ? toolName : `${toolName} · ${modeName}`;
  const typeIconOnly = narrow && !missing(launch);
  const plusItems = [
    assist.on && mentionDir && { icon: AtSign, label: t('chat.mention'), hint: t('chat.mention_hint'), onClick: () => assist.trigger('@') },
    assist.on && launch !== 'codex' && !text.trim() && !form.skills?.length &&
      { icon: TerminalSquare, label: t('chat.command_pick'), onClick: () => assist.trigger('/') },
    willChat && { icon: Paperclip, label: t('draft.attach'), onClick: () => fileInput.current?.click() },
  ].filter(Boolean);
  // 没装的工具：点开始就先在后台用官方方式装，装好后自动接着开始
  const [job, setJob] = useState(null);
  const [afterInstall, setAfterInstall] = useState(false);
  const installedFor = useRef(null);
  useEffect(() => {
    setJob(null);
    setAfterInstall(false);
  }, [launch, device]);
  useEffect(() => {
    if (job?.state !== 'running') return undefined;
    const timer = setTimeout(async () => {
      const j = await client.get(`/tools/install/${launch}`).catch(() => null);
      // 一次没取到（网络抖了）：接着问
      setJob(j ?? { ...job });
      if (j?.state === 'ok') reloadTools();
    }, 1000);
    return () => clearTimeout(timer);
  }, [job]);
  // claude / agy 用官方安装脚本（不依赖 npm），codex 用 npm 官方源（缺 Node.js 时先自动装官方 Node.js）
  const canInstall = !container && AI_TOOLS.includes(launch) && (launch === 'claude' || launch === 'agy' || Boolean(tools?.tools?.npm || tools?.can_install_node));
  const install = async () => {
    const intended = captureForm();
    if (!intended()) return;
    setError(null);
    try {
      const result = await client.post('/tools/install', { tool: launch });
      if (!intended()) { reloadTools(); return; }
      installedFor.current = intended;
      setJob(result);
      setAfterInstall(true);
    } catch (e) {
      setError(e);
    }
  };
  // 装好了、工具列表也刷新了：接着开始
  const installed = afterInstall && job?.state === 'ok' && !missing(launch);
  useEffect(() => {
    if (!installed) return;
    setAfterInstall(false);
    if (installedFor.current?.()) go();
  }, [installed]);
  const where = container ? container.dir.trim() : workdir.trim();
  // 不能新建的原因：写在输入框上面，草稿留着
  const blocked = !allowed ? t('sess.why_locked') : offline ? t('draft.offline', { device: devObj ? deviceName(t, devObj) : '' }) : statusError ? errorText(t, statusError) : !where ? t(chooseFolder ? 'draft.folder_needed' : quick ? 'draft.quick_unavailable' : 'sess.why_no_folder') : null;
  const target = () =>
    project ?? (container ? { device, workdir: '', container: { name: container.name, dir: container.dir.trim() || '/' }, items: [] } : { device, workdir, quick, container: null, items: [], shell, auto_start: autoStart });
  // 终端：点了就开，不用草稿
  const openNow = async (l) => {
    if (blocked) return toast(blocked, 'error');
    await ui.quickCreate(target(), l);
  };
  const go = async () => {
    if (busy || restoring || filesMissing || blocked || drop.checking || assist.picker.visible) return;
    const intended = captureForm();
    if (!intended()) return;
    const interrupted = () => {
      // The service may already have started this session. Leave its draft
      // intact, and never append a message or write settings for a new actor.
      if (intended()) return false;
      setError({ code: 'DRAFT_CREATED_CHECK' });
      setBusy(false);
      return true;
    };
    if (files.some(f => f.localPath) && (!willChat || !localTarget(device, container))) return toast(t('chat.local_target'), 'error');
    setError(null);
    if (missing(launch)) {
      // 能直接装的就装（没有 Node.js 时新版客户端先自己装），装好后自动开始；旧版客户端又没有 npm 时打开说明怎么装的窗口
      if (canInstall) {
        if (job?.state !== 'running') install();
      } else if (!container) ui.install(launch, device, workdir);
      return;
    }
    if (assist.on && form.skills?.length) {
      const before = currentForm.current;
      setBusy(true);
      const ok = await assist.picker.verify();
      setBusy(false);
      if (!ok || before.form !== currentForm.current.form || before.key !== currentForm.current.key || before.attachments !== currentForm.current.attachments) return;
    }
    const selected = assist.on ? form.skills ?? [] : [];
    const body = withSkills(text.trim(), selected, launch);
    if ((launch === 'custom' && !body) || (quick && willChat && !body && !files.length)) {
      input.current?.focus();
      return;
    }
    if (willChat && files.some((f) => f.large) && !(await confirmLargeFiles(files.map((f) => f.file), confirm, t, launch))) return;
    const prompt = !willChat && PROMPT_LAUNCHES.includes(launch) ? body : '';
    if (!intended()) return;
    setBusy(true);
    try {
      const r = await client.post('/instances', {
        super_session: superSession,
        quick_chat: quick || undefined,
        // 没填名称时用第一句话的开头，否则交给电脑取（文件夹 · 工具）
        name: (name.trim() || (body && launch !== 'custom' ? body.replace(/\s+/g, ' ').slice(0, 20) : '')).slice(0, 40),
        name_custom: Boolean(name.trim()),
        workdir: container ? '' : workdir,
        container: container ? { name: container.name, dir: container.dir.trim() || '/' } : undefined,
        launch,
        chat_ui: canChat ? willChat : undefined,
        command: launch === 'custom' ? body : '',
        prompt: prompt || undefined,
        shell: shell.trim(),
        auto_start: autoStart,
        full_access: canFull && fullAccess,
        claude_profile: launch === 'claude' && !container && profile ? profile : undefined,
        codex_profile: launch === 'codex' && !container && profile ? profile : undefined,
        // 只有对话模式能换 agy 账号（终端里的 agy 没有换账号目录的参数）
        agy_profile: launch === 'agy' && willChat && !container && profile ? profile : undefined,
        // “自动”按这个模型那一组的额度挑账号
        agy_model: launch === 'agy' && profile === 'auto' && model ? model : undefined,
        start: true,
      });
      if (interrupted()) return;
      if (!r?.id) throw new Error('Missing session');
      rememberTerminals(device, [r]);
      s.rememberItem?.(r, device);
      // agy 未手选时由真实会话按最终账号校验偏好，避免把旧缓存当成显式选择。
      const preset = pickModel ? firstModelPreset(launch, model, effort, modelTouched, effortTouched) : null;
      writeLastLaunch(launch, termMode);
      // 点过模型菜单：这次选的记下来（选回默认就忘掉），下次新建时预先选好；那台电脑的客户端太旧时没有这个接口
      // agy 的非默认选项在首发确认后由客户端按最终账号保存。
      const resetAgy = launch === 'agy' && ((modelTouched && !model) || (effortTouched && !effort && !modelTouched));
      if (pickModel && (resetAgy || (launch !== 'agy' && (modelTouched || effortTouched)))) {
        const rememberedEffort = resetAgy ? '' : effort;
        rememberCachedDraftModel(device, launch, profile, model, rememberedEffort);
        const saved = client.post('/draft/model_memory', { agent: launch, profile: profile ?? '', model, effort: rememberedEffort }).catch(() => {});
        if (resetAgy) {
          await saved;
          if (interrupted()) return;
        }
      }
      if (willChat && r.chat_ui && (body || files.length || preset)) queueFirst(r.id, body, files.map((f) => f.file), preset, launch, quick, selected, text,
        consoleHost.firstBinding?.(me, selectedStatus, devices, r, device), key);
      // 全部权限只在能选的类型（AI 会话）上记
      if (project && !container && !quick) s.touchProject(device, project.workdir, { launch, shell: shell.trim(), auto_start: autoStart, ...(canFull ? { full_access: fullAccess } : {}) });
      clear();
      ui.setDraftTab(tab => tab?.key === key ? null : tab);
      s.reload();
      s.reloadFolders();
      ui.openSession(r.id);
    } catch (e) {
      setError(consoleHost.access && (!e?.status || e.status >= 500) ? { code: 'DRAFT_CREATED_CHECK' } : e);
      setBusy(false);
    }
  };
  // 附件（图片和其他文件）：等会话起来了再传（上传要会话号），这里先留着
  const addFiles = (list) => {
    const all = [...(list ?? [])];
    if (!all.length) return false;
    if (restoring || busy) {
      toast(t(restoring ? 'draft.wait_files' : 'draft.wait_creation'));
      return true;
    }
    pinLaunch();
    if (files.length + all.length > ATTACH_MAX) toast(t('chat.attach_too_many', { n: ATTACH_MAX }), 'error');
    setFiles((cur) => [...cur, ...all.map((file, k) => ({ key: `${Date.now()}-${k}`, file }))].slice(0, ATTACH_MAX));
    return true;
  };
  const [dropping, setDropping] = useState(false);
  const drop = useFileDrop({
    scope: keyFor(launch), local: willChat && localTarget(device, container),
    busy: busy || restoring, addFiles, toast, t, setDropping,
  });
  const removeFile = (key) => setFiles((cur) => cur.filter((f) => f.key !== key));
  const imageFiles = files.filter((f) => f.url);
  const viewIdx = viewImg != null ? imageFiles.findIndex((f) => f.key === viewImg) : -1;
  const projName = quick ? t(chooseFolder ? 'draft.pick_project' : 'draft.quick') : container ? container.name : project?.name || baseName(workdir) || workdir || '…';
  const recent = project && !container ? projectEntries(project).rest.filter((x) => x.kind === 'conv').slice(0, RECENT_N) : [];
  const empty = !text.trim() && !files.length && !(assist.on && form.skills?.length);
  const guideRemote = useGuideShowsRemote();
  const newcomer = s.items.length < 3;
  const persistent = Boolean(status.capabilities?.persistent);
  // 有对话界面的（容器里、不能常驻的电脑上没有）；其余都在终端里跑
  const chatLaunches = container || !persistent ? [] : CHAT_LAUNCHES;
  // “上次用的”：这台浏览器上次选的；没有时看项目记的类型（只记了类型、没记对话还是终端：标在默认的那种上，有对话界面就是对话界面）
  const lastUsed = (l, term) => (lastLaunch ? lastLaunch.launch === l && (lastLaunch.term || !chatLaunches.includes(l)) === term : project?.launch === l && term !== chatLaunches.includes(l));
  const typeHint = (l, term) =>
    missing(l) ? t(container ? 'sess.container_missing' : 'draft.not_installed_hint', { tool: t(`launch.${l}.title`) }) : lastUsed(l, term) ? t('draft.last_used') : undefined;
  const typeItem = (l, term) => ({
    icon: (p) => <LaunchIcon launch={l} {...p} />,
    label: t(`launch.${l}.title`),
    hint: typeHint(l, term),
    checked: launch === l && (term ? !willChat : willChat),
    onClick: () => setLaunch(l, term),
  });
  const typeItems = [
    chatLaunches.length > 0 && { head: t('draft.group_chat') },
    ...chatLaunches.map((l) => typeItem(l, false)),
    { head: t('draft.group_term') },
    ...DRAFT_LAUNCHES.map((l) => typeItem(l, true)),
    { icon: (p) => <LaunchIcon launch="shell" {...p} />, label: t('launch.shell.title'), hint: t('draft.shell_hint'), checked: false, onClick: () => openNow('shell') },
    { icon: (p) => <LaunchIcon launch="custom" {...p} />, label: t('draft.custom'), hint: t('draft.custom_hint'), checked: launch === 'custom', onClick: () => setLaunch('custom') },
  ];
  const ph = launch === 'custom' ? t('sess.ph_custom') : t(quick ? 'draft.quick_ph' : 'draft.ph', { tool: toolName });
  const installing = job?.tool === launch && job.state === 'running';
  const sendLabel = missing(launch) && canInstall ? t('draft.install_start') : t('sess.start');
  const where2 = container ? `${container.name}:${container.dir}` : workdir;
  const superReady = willChat && !container;
  const canSwitchToSuper = !container && persistent && CHAT_LAUNCHES.length > 0;
  const switchToSuperChat = () => {
    if (!canSwitchToSuper) return;
    const nextLaunch = CHAT_LAUNCHES.includes(launch) ? launch : (CHAT_LAUNCHES.includes(lastLaunch?.launch) ? lastLaunch.launch : CHAT_LAUNCHES[0]);
    setLaunch(nextLaunch, false, true);
    toast(t('draft.switched_to_super_chat', { tool: t(`launch.${nextLaunch}.title`) }));
    setTimeout(() => !isTouch() && input.current?.focus(), 0);
  };
  const quickLaunches = [
    ...DRAFT_LAUNCHES.map((l) => ({
      id: l,
      label: l === 'claude' ? 'Claude' : l === 'codex' ? 'Codex' : 'Agy',
      title: t(`launch.${l}.title`),
      missing: missing(l),
      active: launch === l,
      onClick: () => {
        setLaunch(l);
        setTimeout(() => !isTouch() && input.current?.focus(), 0);
      },
    })),
    {
      id: 'custom',
      label: t('draft.mode_custom_short'),
      title: t('draft.custom'),
      missing: false,
      active: launch === 'custom',
      onClick: () => {
        setLaunch('custom', true);
        setTimeout(() => !isTouch() && input.current?.focus(), 0);
      },
    },
  ];
  const superDisabledReason = container
    ? t('draft.mode_container_no_super')
    : !persistent
      ? t('draft.mode_no_persistent_super')
      : launch === 'custom'
        ? t('draft.mode_custom_no_super')
        : t('draft.mode_term_no_super', { tool: toolName });
  return (
    <div className="draft draft-glass" style={kb ? { '--kb': `${kb}px` } : undefined} data-kb={kb ? '' : undefined}>
      {!opensInPage() && (
        <header className="draft-head draft-head-back">
          <button type="button" className="btn btn-plain btn-icon draft-back" onClick={up} aria-label={t('sess.back')}>
            <ArrowLeft size={20} />
          </button>
        </header>
      )}
      <div className="draft-stage">
        <div className="draft-workbench">
          {/* 顶行：一键直点工具切换 + 普通会话/超级会话切换（常驻不跳动） */}
          <div className="draft-top-bar">
            <div className="draft-seg draft-seg-tools" role="group" aria-label={t('draft.pick_type')}>
              {quickLaunches.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  className={`draft-seg-btn ${item.active ? 'active' : ''} ${item.missing ? 'warn' : ''}`}
                  aria-pressed={item.active}
                  title={item.missing ? typeHint(item.id, !willChat) : item.title}
                  onClick={item.onClick}
                >
                  <LaunchIcon launch={item.id} size={14} />
                  <span>{item.label}</span>
                  {item.active && superSession && <span className="draft-lead-tag">{t('draft.mode_lead_badge')}</span>}
                </button>
              ))}
              <button
                type="button"
                className="draft-seg-btn draft-seg-shell"
                title={t('draft.shell_hint')}
                onClick={() => openNow('shell')}
              >
                <LaunchIcon launch="shell" size={14} />
                <span>Shell</span>
              </button>
            </div>
            <div className="draft-seg draft-seg-kind" role="group" aria-label={t('draft.mode_super')}>
              <button
                type="button"
                className={`draft-seg-btn ${!superSession ? 'active' : ''}`}
                aria-pressed={!superSession}
                onClick={() => setSuperMode(false)}
              >
                {t('draft.mode_normal')}
              </button>
              <button
                type="button"
                className={`draft-seg-btn draft-seg-super ${superSession ? 'active' : ''} ${!superReady ? 'muted-ready' : ''}`}
                aria-pressed={superSession}
                title={superReady ? t('draft.mode_super') : superDisabledReason}
                onClick={() => {
                  if (superReady) setSuperMode(true);
                  else if (canSwitchToSuper) switchToSuperChat();
                }}
              >
                <Sparkles size={13} aria-hidden="true" />
                <span>{t('draft.mode_super')}</span>
              </button>
            </div>
          </div>

          {/* 就近模式说明：紧贴在「普通会话 / 超级会话」正下方，终端模式提供一键切换按钮 */}
          <div className="draft-mode-hint">
            {superReady ? (
              <span className={superSession ? 'draft-mode-hint-super' : 'draft-mode-hint-normal'}>
                {superSession
                  ? t('draft.mode_super_hint', { tool: toolName })
                  : t(quick && !needsProject ? 'draft.quick_hint' : 'draft.mode_normal_hint', { tool: toolName })}
              </span>
            ) : (
              <>
                <span className="draft-mode-hint-warn">
                  <Info size={13} aria-hidden="true" />
                  <span>{superDisabledReason}</span>
                </span>
                {canSwitchToSuper && (
                  <button type="button" className="draft-mode-switch-btn" onClick={switchToSuperChat}>
                    <Sparkles size={12} aria-hidden="true" />
                    <span>{t('draft.switch_to_super_chat')}</span>
                  </button>
                )}
              </>
            )}
          </div>

          {blocked ? (
            <div className="draft-strip draft-strip-off">
              <span className="grow">{blocked}{needsProject && (hasInput || filesMissing) && ' ' + t('draft.quick_saved')}</span>
              {statusError && <button type="button" className="btn btn-plain btn-sm" onClick={retryStatus}>{t('crash.retry')}</button>}
              {(offline || !where) && !chooseFolder && (
                <button type="button" className="btn btn-plain btn-sm" onClick={() => setPicking(true)}>
                  {t('draft.switch_project')}
                </button>
              )}
            </div>
          ) : installing || (job?.tool === launch && job.state !== 'ok') ? (
            <div className="draft-strip draft-strip-info">
              <div className="grow">
                <InstallProgress job={job} tool={toolName} onRetry={install} busy={false} />
                {installing && <p className="small">{t('sess.install_auto_start')}</p>}
              </div>
            </div>
          ) : (
            missing(launch) && (
              <div className="draft-strip draft-strip-warn">
                <span className="grow">{t(container ? 'sess.container_missing' : canInstall ? 'draft.install_strip' : 'sess.install_first', { tool: toolName })}</span>
                {!container && (
                  <button type="button" className="btn btn-plain btn-sm" onClick={reloadTools}>
                    {t('tools.recheck')}
                  </button>
                )}
              </div>
            )
          )}

          {/* 液态玻璃主输入舱：顶部融合「切换设备 / 项目」上下文条 */}
          <form
            ref={drop.ref}
            onCompositionStartCapture={pinLaunch}
            onPointerDownCapture={e => { if (e.target.matches('textarea, input')) pinLaunch(); }}
            data-dropping={dropping ? '' : undefined}
            data-backup={backup || undefined}
            className={`draft-box ${blocked ? 'off' : ''} ${superSession ? 'draft-box-super' : ''}`}
            onSubmit={(e) => {
              e.preventDefault();
              go();
            }}
            onDragOver={(e) => willChat && e.preventDefault()}
            onDrop={(e) => {
              if (!willChat) return;
              e.preventDefault();
              const { files, skippedFolders } = pickDroppedFiles(e.dataTransfer);
              if (skippedFolders) toast(t('files.folder_not_allowed'), 'error');
              if (files.length) addFiles(files);
            }}
          >
            {drop.checking && <p role="status">{t('chat.local_checking')}</p>}
            {backup === 'saving' && <div className="draft-restore-warning" role="status">{t('draft.saving_files')}</div>}
            {(backup === 'memory' || backup === 'failed') && (
              <div className="draft-restore-warning" role="alert">
                {t(backup === 'memory' ? 'draft.memory_only' : 'draft.files_not_saved')}
              </div>
            )}
            {filesMissing && (
              <div className="draft-restore-warning" role="alert">
                <span>{t('draft.missing_files')}</span>
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => setFiles([])}>{t('draft.without_files')}</button>
              </div>
            )}
            <div className="draft-ctx-bar">
              <span className="draft-loc" ref={picker}>
                <button type="button" className="draft-proj" onClick={() => setPicking(!picking)} aria-expanded={picking} title={where2}>
                  {devObj && (
                    <span className="draft-proj-dev">
                      <span className="ppick-dot" style={{ background: deviceColor(devices, devObj.id) }} aria-hidden="true" />
                      <span>{deviceName(t, devObj)}</span>
                      <span className="draft-proj-sep" aria-hidden="true">/</span>
                    </span>
                  )}
                  <ProjectKindIcon kind={projectKind({ container, workdir })} size={14} />
                  <b className="ellipsis">{projName}</b>
                  <ChevronDown size={13} className="draft-caret" aria-hidden="true" />
                </button>
                {picking && <ProjectPicker quick={quick} noQuick={noQuick} device={device} workdir={workdir} container={container} onPick={pickProject} onClose={() => setPicking(false)} />}
              </span>
              {where2 && <span className="draft-path mono ellipsis" title={where2}>{quick && status.quick_isolated ? t('draft.quick_folder') : where2}</span>}
            </div>

            {files.length > 0 && (
              <AttachmentList
                items={files.map((f) => ({ ...f, name: f.file.name, size: f.file.size, state: 'selected' }))}
                onView={(f) => setViewImg(f.key)}
                onRemove={(f) => removeFile(f.key)}
                onCancelAll={() => setFiles([])}
              />
            )}
            {viewIdx >= 0 && (
              <ImageViewer
                images={imageFiles.map((f) => ({ url: f.url, name: f.file.name }))}
                index={viewIdx}
                onClose={() => setViewImg(null)}
              />
            )}
            {assist.chips}
            {launch === 'custom' ? (
              // 自定义命令：一行命令，回车开始（不是对AI说的话，不用大输入框）
              <label className="draft-cmd">
                <TerminalSquare size={16} aria-hidden="true" />
                <input
                  ref={input}
                  className="mono"
                  value={text}
                  onInputCapture={captureText}
                  onChange={changeText}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && !imeComposing(e)) {
                      e.preventDefault();
                      go();
                    }
                  }}
                  enterKeyHint="go"
                  autoCapitalize="none"
                  autoCorrect="off"
                  placeholder={ph}
                  aria-label={t('draft.custom')}
                  spellCheck={false}
                  maxLength={4000}
                />
              </label>
            ) : (
              <>
                <SwarmEasterEgg enabled={CHAT_LAUNCHES.includes(launch) && willChat} textareaRef={input} text={text} />
                <textarea
                  ref={input}
                  className="draft-input"
                rows={3}
                autoCapitalize="none"
                value={text}
                onInputCapture={(e) => {
                  captureText(e);
                  assist.onCaret(e);
                }}
                onChange={changeText}
                onSelect={assist.onCaret}
                onClick={assist.onCaret}
                onPaste={(e) => willChat && addFiles(e.clipboardData.files) && e.preventDefault()}
                // 手机上没有 Shift+回车：回车换行，点“开始”发出去（同对话页的输入框）
                onKeyDown={(e) => {
                  if (assist.onKeyDown(e)) return;
                  if (e.key === 'Enter' && !e.shiftKey && !imeComposing(e) && !isTouch()) {
                    e.preventDefault();
                    go();
                  }
                }}
                enterKeyHint={isTouch() ? 'enter' : 'send'}
                placeholder={ph}
                aria-label={t('draft.first_line')}
                spellCheck={false}
                maxLength={4000}
              />
              </>
            )}
            {assist.list}
            <div className="draft-tools">
              <div className="draft-tools-row">
                {assist.on && <button type="button" className="btn btn-plain draft-chip skill-trigger" onMouseDown={e => e.preventDefault()}
                  onClick={() => assist.trigger('$')} title={t('chat.skill_pick_hint')} disabled={busy}>
                  <Sparkles size={16} />{t('chat.skill_pick')}
                </button>}
                {narrow ? (
                  DRAFT_LAUNCHES.includes(launch) ? (
                    <PromptsMenu client={client} text={text} className="btn btn-plain btn-icon draft-attach draft-plus" icon={Plus} label={t('draft.plus')} extra={plusItems} onPick={pickPrompt} />
                  ) : (
                    plusItems.length > 0 && <PopMenu sheet className="btn btn-plain btn-icon draft-attach draft-plus" icon={Plus} label={t('draft.plus')} items={plusItems} />
                  )
                ) : (
                  <>
                    {assist.on && (
                      <>
                        {mentionDir && <button type="button" className="btn btn-plain btn-icon draft-attach" onMouseDown={(e) => e.preventDefault()} onClick={() => assist.trigger('@')} aria-label={t('chat.mention')} title={t('chat.mention_hint')}>
                          <AtSign size={16} />
                        </button>}
                      </>
                    )}
                    {willChat && (
                      <button type="button" className="btn btn-plain btn-icon draft-attach" disabled={restoring || busy} onClick={() => fileInput.current?.click()} aria-label={t('draft.attach')} title={t('draft.attach')}>
                        <Paperclip size={16} aria-hidden="true" />
                      </button>
                    )}
                    {DRAFT_LAUNCHES.includes(launch) && <PromptsMenu client={client} text={text} className="btn btn-plain btn-icon draft-attach" onPick={pickPrompt} />}
                  </>
                )}
                {willChat && (
                  <input
                    ref={fileInput}
                    type="file"
                    multiple
                    hidden
                    onChange={(e) => {
                      addFiles(e.target.files);
                      e.target.value = '';
                    }}
                  />
                )}
                {/* 对话 / 终端 一键微切换（替代厚重的多行类型下拉） */}
                {canChat && (
                  <div className="draft-mode-switch" role="group" aria-label={t('draft.pick_type')}>
                    <button
                      type="button"
                      className={willChat ? 'active' : ''}
                      aria-pressed={willChat}
                      onClick={() => setLaunch(launch, false)}
                    >
                      {t('draft.mode_chat_short')}
                    </button>
                    <button
                      type="button"
                      className={!willChat ? 'active' : ''}
                      aria-pressed={!willChat}
                      onClick={() => setLaunch(launch, true)}
                    >
                      {t('draft.mode_term_short')}
                    </button>
                  </div>
                )}
                {(pickModel || (!container && DRAFT_LAUNCHES.includes(launch)) || canFull) && (
                  <span className="draft-tools-sep" aria-hidden="true" />
                )}
                {/* 视觉区分：模型胶囊（淡品牌色） */}
                {pickModel && modelPicker}
                {/* 视觉区分：账号 / 供应商胶囊（中性白底） */}
                {launch === 'claude' && !container && <ClaudeProfilePick client={client} device={device} value={profile} onChange={setProfile} className="draft-chip draft-account" />}
                {launch === 'codex' && !container && <CodexProfilePick client={client} device={device} value={profile} onChange={setProfile} className="draft-chip draft-account" />}
                {launch === 'agy' && willChat && !container && <AgyProfilePick client={client} device={device} value={profile} onChange={setProfile} className="draft-chip draft-account" />}
                {/* 视觉区分：权限状态胶囊（语义绿） */}
                {canFull && (
                  <button type="button" className="draft-chip draft-full" aria-pressed={fullAccess} onClick={() => setFullAccess(!fullAccess)} title={t(`form.full_access_hint_${launch}`)}>
                    <ShieldCheck size={14} aria-hidden="true" />
                    {t('sess.full_access_chip')}
                  </button>
                )}
                <button type="button" className="draft-chip draft-more" onClick={() => setAdv(!adv)} aria-expanded={adv} aria-label={t('draft.more')} title={t('draft.more')}>
                  <MoreHorizontal size={15} aria-hidden="true" />
                </button>
              </div>
              {/* 按下时不让输入框失焦：不然手机上键盘先收起、输入框（跟着 --kb 抬着）往下掉，按钮挪走，这一下点不中，得再点一次 */}
              <button type="submit" onPointerDown={(e) => e.preventDefault()} onMouseDown={(e) => e.preventDefault()} className={`draft-go ${empty || sendLabel !== t('sess.start') ? 'wide' : ''}`} disabled={(assist.on && !!assist.picker.issue) || drop.checking || busy || restoring || filesMissing || installing || Boolean(blocked) || (quick && willChat && empty && !missing(launch))} aria-label={sendLabel} title={blocked ?? t('sess.start_hint')}>
                {busy || installing ? <Spinner size={16} /> : empty || missing(launch) ? sendLabel : <ArrowUp size={18} />}
              </button>
            </div>
            {container && (
              <div className="start-container">
                <label className="start-container-dir">
                  <span className="muted">{t('sess.container_dir')}</span>
                  <input className="mono" value={container.dir} onChange={(e) => patch({ dir: e.target.value })} spellCheck={false} aria-label={t('sess.container_dir')} />
                  <Button variant="secondary" icon={FolderOpen} onClick={() => setDirPick(true)} aria-label={t('fs.browse')} title={t('fs.browse')} />
                </label>
                <FolderPicker
                  open={dirPick}
                  initial={container.dir}
                  client={containerFs(device, container.name)}
                  onClose={() => setDirPick(false)}
                  onPick={(dir) => patch({ dir })}
                />
                <p className="small muted">
                  {t('sess.container_note')}
                  {container.root && canFull && fullAccess && launch === 'claude' ? ` ${t('sess.container_root')}` : ''}
                </p>
              </div>
            )}
            {adv && (
              <div className="start-advanced">
                <label className="field">
                  <span className="field-label">{t('form.name')}</span>
                  <input value={name} onChange={(e) => setName(e.target.value)} maxLength={40} placeholder={t('sess.name_ph')} />
                </label>
                <ShellPicker value={shell} onChange={setShell} data={shells} inherit={status.settings?.default_shell || null} />
                {status.capabilities?.persistent && (
                  <div className="between">
                    <span className="grow">
                      <b style={{ fontSize: 14 }}>{t('form.auto_start')}</b>
                      <span className="field-hint" style={{ display: 'block' }}>
                        {t('sess.adv_remember')}
                      </span>
                    </span>
                    <Switch checked={autoStart} onChange={setAutoStart} label={t('form.auto_start')} />
                  </div>
                )}
                {!container && <DockerPick device={device} onPick={(c) => pickProject(device, '', c)} />}
              </div>
            )}
          </form>

          <ErrorNote error={error} />

          {/* 最近对话：紧跟输入舱下方，三列液态玻璃卡片 */}
          {recent.length > 0 && <RecentConvs device={device} items={recent} />}

          {empty && (
            <Onboarding
              onTry={(x) => {
                setText(x);
                input.current?.focus();
              }}
            />
          )}
          {s.projects.length === 0 && <DiscoverCard device={device} />}
          {empty && (
            <div className="draft-cards">
              <BackendNote />
              {!guideRemote && <RemoteCard />}
              <SafetyNote />
              <Promotions />
            </div>
          )}
          {newcomer && <DraftTip saved={!filesMissing && (!backup || backup === 'ready')} />}
          {newcomer && <AiLinks />}
        </div>
      </div>
    </div>
  );
}

/** 这个项目里最近的几个对话：点“接着聊”新建一个会话接着它。 */
function RecentConvs({ device, items }) {
  const { t } = useTranslation();
  const { status } = useStatus();
  const ui = useSessionUi();
  const toast = useToast();
  const { navigate } = useRouter();
  const [busy, setBusy] = useState(null);
  const go = async (c) => {
    if (busy) return;
    // 最近还在写的（可能正开在别处）：先去项目页看一眼，跟侧栏一样，不直接接着
    if (c.live && !c.instance_id) return navigate(`${projectPath({ device, workdir: c.workdir })}&c=${encodeURIComponent(`${c.agent}:${c.id}`)}`);
    setBusy(c.id);
    try {
      await ui.continueConv(device, c);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  return (
    <div className="draft-recent">
      <span className="draft-recent-label">{t('draft.recent')}</span>
      {items.map(({ conv: c }) => {
        const when = Date.parse(c.updated_at) || 0;
        return (
          <button key={`${c.agent}:${c.id}`} type="button" className="draft-conv" onClick={() => go(c)} disabled={Boolean(busy) || !status.account.allowed} title={[c.title, c.last].filter(Boolean).join('\n')}>
            <span className="draft-conv-top">
              <LaunchIcon launch={c.agent} size={15} />
              <span className="draft-conv-title">{c.title}</span>
            </span>
            <span className="draft-conv-foot">
              <span className="draft-conv-when">{when > 0 ? shortAgo(t, when) : ''}</span>
              {busy === c.id ? <Spinner size={13} /> : <span className="draft-conv-go">{t('draft.continue')} →</span>}
            </span>
          </button>
        );
      })}
    </div>
  );
}

/**
 * 手机上软键盘挡住的高度（px，没弹出时 0）：iOS 弹出键盘时布局视口不变，贴在底部的输入框会被键盘盖住，
 * 草稿页把输入框往上抬这么多（CSS 变量 --kb），跟着键盘走。
 */
/** 手机宽度（跟 styles.css 里草稿页的 max-width: 899px 一致）：@、附件这些收进“＋”菜单 */
function useNarrow(query = '(max-width: 899px)') {
  const [m, setM] = useState(() => Boolean(window.matchMedia?.(query).matches));
  useEffect(() => {
    const mq = window.matchMedia?.(query);
    if (!mq) return undefined;
    const on = () => setM(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, [query]);
  return m;
}

function useKeyboardInset() {
  const [kb, setKb] = useState(0);
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv || !isTouch()) return undefined;
    const on = () => {
      const h = Math.round(window.innerHeight - vv.height - vv.offsetTop);
      setKb(h > 80 ? h : 0);
    };
    on();
    vv.addEventListener('resize', on);
    vv.addEventListener('scroll', on);
    return () => {
      vv.removeEventListener('resize', on);
      vv.removeEventListener('scroll', on);
    };
  }, []);
  return kb;
}
