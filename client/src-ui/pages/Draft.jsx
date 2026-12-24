// 草稿新会话：点“新会话”（侧栏、Ctrl+Shift+O、项目上的 +、标签栏的 +、手机右下角）马上出现，在当前项目里；
// 写下第一句、回车才新建并启动，不发出去不会启动任何东西。上面换项目（按电脑分组、可以搜），输入框上换类型、账号、全部权限，
// ⋯ 里是名字、Shell、开机自动启动、Docker；AI 工具旁边有常用任务模板（PromptTemplates.jsx）。终端点了马上开，不用草稿。
// 发出去后会话马上打开：Claude Code、Codex 的第一句（连同图片）等对话起来了再发（shared/firstSend.js），
// 其他的交给电脑在启动时带上（prompt）。没写完的字按项目存在浏览器里。
import { ArrowLeft, ArrowUp, AtSign, Brain, Check, ChevronDown, Container, FolderOpen, Folder, FolderPlus, Info, MoreHorizontal, Paperclip, Plus, Search, Server, ShieldCheck, Sparkles, TerminalSquare, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { SafetyNote, useStatus } from '../App.jsx';
import { deviceApi, rememberTerminals, terminalDevice } from '../shared/api.js';
import { attachmentLimit, ATTACH_MAX, CHAT_LAUNCHES, pinnedSkillDraft, effortsFor, groupModelOptions } from '../shared/chat.js';
import { AttachmentList } from '../shared/AttachmentCard.jsx';
import { confirmLargeFiles } from '../shared/chatUploads.js';
import { DeviceAvatar, deviceColor, LaunchIcon } from '../shared/brands.jsx';
import { resolveDraftTarget } from '../shared/deviceScope.js';
import { deviceName, osLabel, useDevices } from '../shared/devices.jsx';
import { clearDraftBack, draftBack, queueFirst } from '../shared/firstSend.js';
import { firstModelPreset, readCachedDraftModels, rememberCachedDraftModel, writeCachedDraftModels } from '../shared/draftModels.js';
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
const DRAFTS_KEY = 'looklook.new-drafts';
const RECENT_N = 3;
// 上次在新建页选的工具（Claude Code / Codex / agy，及是否在终端里跑）：下次新建默认选它。
// 记在那台电脑上（/draft/launch），手机、别的浏览器打开都一样；本地这份只是打开时先用着，免得闪一下
const LAST_LAUNCH_KEY = 'looklook.last-launch';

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

function readDrafts() {
  try {
    return JSON.parse(localStorage.getItem(DRAFTS_KEY) ?? '{}') ?? {};
  } catch {
    return {};
  }
}
function writeDraft(key, text) {
  try {
    const all = readDrafts();
    if (text) all[key] = text;
    else delete all[key];
    localStorage.setItem(DRAFTS_KEY, JSON.stringify(all));
  } catch {
    /* 无痕模式等：只是不记住 */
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
function ProjectPicker({ device, workdir, container, onPick, onClose }) {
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
  const onlineProjects = s.projects.filter((p) => !p.offline);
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
        if (ref.current?.contains(document.activeElement) || document.activeElement === document.body) {
          e.preventDefault();
          const p = flatItems[safeFocus];
          onPick(p.device, p.container ? '' : p.workdir, p.container ?? null);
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
    <div className="ppick draft-ppick" ref={ref} role="dialog" aria-label={t('draft.switch_project')}>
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
              const isCurrent = isDraftProject(p, { device, workdir, container });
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
                  onClick={() => onPick(p.device, p.container ? '' : p.workdir, p.container ?? null)}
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
  const { navigate, up } = useRouter();
  const { status: selectedStatus } = useStatus();
  const devices = useDevices();
  const s = useSessions();
  const ui = useSessionUi();
  const toast = useToast();
  const confirm = useConfirm();
  // 没起来的会话“回到草稿”时带回来的（字、图片、项目、类型）优先
  const [want] = useState(() => draftBack() ?? ui.start);
  useEffect(() => clearDraftBack(), []);
  // 默认：要求的 > 当前设备范围里最近用过的在线项目 > 当前设备范围 / 默认文件夹
  const [initialTarget] = useState(() => resolveDraftTarget({
    want, projects: s.projects, multi: devices.multi, scope: devices.scope, selected: devices.selected,
  }));
  const [device, setDevice] = useState(initialTarget.device);
  const [workdir, setWorkdir] = useState(initialTarget.workdir);
  const [container, setContainer] = useState(initialTarget.container);
  const at = { device, workdir, container };
  const project = s.projects.find((p) => isDraftProject(p, at));
  const draftKey = projectKey(device, container ? `docker://${container.name}${container.dir}` : workdir);
  // 上次选的工具（那台电脑上记的）优先于项目记的类型；都没有用 Claude Code
  const [lastLaunch, setLastLaunch] = useState(readLastLaunch);
  const initLaunch = (p) => lastLaunch?.launch ?? (DRAFT_LAUNCHES.includes(p?.launch) || p?.launch === 'custom' ? p.launch : 'claude');
  const initTerm = () => Boolean(lastLaunch?.term);
  const [initial] = useState(() => pinnedSkillDraft(
    want.skill,
    DRAFT_LAUNCHES.includes(want.launch) || want.launch === 'custom' ? want.launch : initLaunch(project),
    want.text || readDrafts()[draftKey] || '',
  ));
  const [launch, setLaunchState] = useState(initial.launch);
  // 用户自己选过类型、全部权限：换项目、那台电脑的设置到了都不再改它
  const chosen = useRef(Boolean(want.launch || want.skill));
  const fullChosen = useRef(false);
  // Claude Code、Codex 在终端里跑（不开对话界面）：类型菜单“在终端里运行”那组选的
  const [termMode, setTermMode] = useState(want.launch || want.skill ? Boolean(want.term) : initTerm());
  const setLaunch = (l, term = false) => {
    chosen.current = true;
    if (want.skill && DRAFT_LAUNCHES.includes(l)) {
      const prefix = (launch === 'codex' ? '$' : '/') + want.skill.name + ' ';
      setText(cur => cur.startsWith(prefix) ? (l === 'codex' ? '$' : '/') + cur.slice(1) : cur);
    }
    setLaunchState(l);
    setTermMode(term);
    writeLastLaunch(l, term);
  };
  const writeLastLaunch = (l, term) => {
    const v = cleanLaunch({ launch: l, term });
    if (!v) return;
    cacheLastLaunch(v);
    // 那台电脑的客户端太旧时没有这个接口：只是不记
    deviceApi(device).post('/draft/launch', v).catch(() => {});
  };
  const [text, setText] = useState(initial.text);
  const [attachments, setFiles] = useState(() => (want.files ?? []).map((file, key) => ({ key, file })));
  const sources = useMemo(() => attachments.map(({ file }) => file.size <= attachmentLimit(launch, file) && file.type.startsWith('image/') ? file : null), [attachments, launch]);
  const previews = usePreviewUrls(sources);
  const files = attachments.map((f, i) => ({ ...f, large: f.file.size > attachmentLimit(launch, f.file), url: previews[i] }));
  const [viewImg, setViewImg] = useState(null);
  // Claude Code 用哪个账号 / 接口：null 用那台电脑上的默认
  // Claude Code 账号 / Codex 配置（null 用默认）；换了助手就回到默认
  const [profile, setProfile] = useState(null);
  useEffect(() => setProfile(null), [launch, device]);
  // 模型、思考强度（空 = 用默认）：会话起来后先设好再发第一句（firstSend.js）。
  // 一开始预先选好上次在看看里选的（按工具 + 账号记，那台电脑的 /draft/models 给的 last）；自己点过菜单就不再跟着它
  const [model, setModelState] = useState('');
  const [selectedEffort, setEffortState] = useState('');
  const modelTouched = useRef(false);
  const effortTouched = useRef(false);
  const setModel = (v) => {
    modelTouched.current = true;
    setModelState(v);
    if (launch === 'agy' && !effortTouched.current) setEffortState('');
  };
  const setEffort = (v) => {
    effortTouched.current = true;
    setEffortState(v);
  };
  useEffect(() => {
    modelTouched.current = false;
    effortTouched.current = false;
    setModelState('');
    setEffortState('');
  }, [launch, device, profile]);
  const [picking, setPicking] = useState(false);
  const [dirPick, setDirPick] = useState(false);
  const [adv, setAdv] = useState(false);
  const [name, setName] = useState('');
  const [shell, setShell] = useState(project?.shell ?? '');
  const [fullAccess, setFullAccessState] = useState(() => fullAccessFor(project, selectedStatus.settings));
  const setFullAccess = (v) => {
    fullChosen.current = true;
    setFullAccessState(v);
  };
  const [autoStart, setAutoStart] = useState(Boolean(project?.auto_start));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const input = useRef(null);
  const picker = useRef(null);
  const kb = useKeyboardInset();
  const narrow = useNarrow();
  const fileInput = useRef(null);
  const client = deviceApi(device);
  // 那台电脑上记的上次选的工具：到了以后，用户还没自己选就照它改
  useEffect(() => {
    let live = true;
    client
      .get('/draft/launch')
      .then((r) => {
        const v = cleanLaunch(r?.last);
        if (!live || !v) return;
        cacheLastLaunch(v);
        setLastLaunch(v);
        if (!chosen.current) {
          setLaunchState(v.launch);
          setTermMode(v.term);
        }
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [device]);
  // 不是顶栏选中的那台电脑时，用那台电脑自己的状态（默认文件夹、能力）
  const [devStatus] = useLoad(() => (devices.multi && device && device !== devices.selected ? client.get('/status').catch(() => null) : Promise.resolve(null)), [device]);
  const status = devStatus?.settings && devStatus?.capabilities ? devStatus : selectedStatus;
  const [tools, , reloadTools] = useLoad(() => client.get('/tools').catch(() => null), [device]);
  const [shells] = useLoad(() => (adv ? client.get('/shells').catch(() => null) : Promise.resolve(null)), [device, adv]);
  useEffect(() => {
    if (!workdir && !container && status?.settings?.default_workdir) setWorkdir(status.settings.default_workdir);
  }, [status?.settings?.default_workdir]);
  // 侧栏、标签栏显示“新会话 · 草稿”
  useEffect(() => {
    ui.setDraftAt(at);
    return () => ui.setDraftAt(null);
  }, [device, workdir, container?.name, container?.dir]);
  // 写一半的字：停手 0.3 秒按项目存一次；离开草稿页时马上存（发出去了就不存）
  const latest = useRef({ key: draftKey, text, sent: false });
  latest.current = { ...latest.current, key: draftKey, text };
  useEffect(() => {
    const timer = setTimeout(() => writeDraft(draftKey, text), 300);
    return () => clearTimeout(timer);
  }, [draftKey, text]);
  useEffect(() => () => !latest.current.sent && writeDraft(latest.current.key, latest.current.text), []);
  // 手机上不主动聚焦（会弹出输入法）；点侧栏里的“新会话 · 草稿”时也回到输入框；Cmd/Ctrl+K 快速切换设备/项目
  useEffect(() => {
    if (!isTouch()) input.current?.focus();
    const focus = () => input.current?.focus();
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
  // 换了项目：写了一半的字留着（那个项目存着的草稿只在这边没写时拿出来）；类型、全部权限等跟着那个项目上次的（自己改过的不动）
  const pickProject = (dev, dir, c = null) => {
    setPicking(false);
    const nextKey = projectKey(dev, c ? `docker://${c.name}${c.dir}` : dir);
    if (nextKey !== draftKey && text) writeDraft(draftKey, '');
    if (!text) setText(readDrafts()[nextKey] || '');
    setDevice(dev);
    setContainer(c);
    setWorkdir(c ? '' : dir);
    const p = s.projects.find((x) => isDraftProject(x, { device: dev, workdir: c ? '' : dir, container: c }));
    if (p) {
      if (!chosen.current) {
        setLaunchState(initLaunch(p));
        setTermMode(initTerm());
      }
      setShell(p.shell ?? '');
      if (!fullChosen.current) setFullAccessState(fullAccessFor(p, status?.settings));
      setAutoStart(Boolean(p.auto_start));
    }
    setTimeout(() => !isTouch() && input.current?.focus(), 0);
  };
  // 别的电脑的设置（默认全部权限）晚一点才到：还没勾过时跟着它
  useEffect(() => {
    if (!fullChosen.current) setFullAccessState(fullAccessFor(project, status?.settings));
  }, [device, status?.settings?.default_full_access]);
  const missing = (l) => (container ? AI_TOOLS.includes(l) && Array.isArray(container.tools) && !container.tools.includes(l) : AI_TOOLS.includes(l) && tools && !tools.tools?.[l]);
  const toolName = t(`launch.${launch}.title`);
  const canFull = FULL_ACCESS.includes(launch);
  const allowed = selectedStatus.account.allowed;
  const devObj = devices.multi ? devices.byId(device) : null;
  const offline = devices.multi && !devObj?.online;
  // 有对话界面的（Claude Code、Codex）：第一句连同图片等对话起来了再发；其他的交给电脑在启动时带上，没法带图片
  const canChat = CHAT_LAUNCHES.includes(launch) && !container && Boolean(status.capabilities?.persistent);
  const willChat = canChat && !termMode;
  const [superMode, setSuperMode] = useState(false);
  const superSession = superMode && willChat && !container;
  // 类型按钮上写清楚开出来的是对话界面还是终端
  const modeName = t(willChat ? 'sess.mode.chat' : 'sess.mode.term_short');
  // 选模型：那台电脑上的 Claude Code / Codex / Antigravity 自己列的（对话界面才能先选好）；
  // 先显示缓存。agy 每次向客户端核对账号和偏好，客户端合并探测请求。
  const pickModel = willChat && (launch === 'claude' || launch === 'codex' || launch === 'agy');
  const [modelRefresh, refreshModels] = useState(0);
  const [loadingModels, setLoadingModels] = useState(true);
  const [models, setModels] = useState(() => (pickModel ? readCachedDraftModels(device, launch, profile)?.data ?? null : null));
  useEffect(() => {
    if (!pickModel) {
      setModels(null);
      return undefined;
    }
    const cached = readCachedDraftModels(device, launch, profile);
    // 切换助手 / 设备 / 账号时命中缓存直接展示，未命中先清空，避免不同账号之间串列表
    setModels(cached?.data ?? null);
    if (cached?.fresh && launch !== 'agy' && !modelRefresh) {
      setLoadingModels(false);
      return undefined;
    }
    setLoadingModels(true);
    let live = true;
    client
      .get(`/draft/models?agent=${launch}${profile ? `&profile=${encodeURIComponent(profile)}` : ''}`)
      .then((r) => {
        if (!live || !r) return;
        setModels(r);
        writeCachedDraftModels(device, launch, profile, r);
      })
      .catch(() => {})
      .finally(() => { if (live) setLoadingModels(false); });
    return () => {
      live = false;
    };
  }, [pickModel, launch, device, profile, modelRefresh]);
  // 上次选的（这个账号现在用不了的电脑那边已经去掉了）
  const last = models?.last ?? null;
  useEffect(() => {
    if (!models) return;
    if (!modelTouched.current) setModelState(last?.model ?? '');
    if (!modelTouched.current && !effortTouched.current) setEffortState(last?.effort ?? '');
  }, [models]);
  const modelOpts = (models?.options ?? []).filter((o) => o.value && o.value !== 'default');
  const curModel = modelOpts.find((o) => o.value === model);
  const baseOpt = curModel ?? modelOpts.find((o) => o.default) ?? (launch === 'claude' ? modelOpts[0] : null);
  // 本机的模型目录里没写强度时（Claude 常见）也给选：Claude 用通用的五档，Codex 用它常见的四档
  const efforts = pickModel ? effortsFor(launch, baseOpt) : [];
  // 不选时用的强度：Claude 的 settings 里存的 > 模型自己的默认
  const defEffort = (launch === 'claude' ? models?.effort_setting : null) ?? baseOpt?.default_effort ?? null;
  // 模型切换或目录刷新后，预览、首轮和记忆都只用当前模型支持的档位。
  const effort = launch === 'codex' && baseOpt && !efforts.includes(selectedEffort) ? '' : selectedEffort;
  const effortName = (x) => t(`chat.effort_${x}`, { defaultValue: x });
  const modelGroups = groupModelOptions(modelOpts);
  const hasModelGroups = modelGroups.some((g) => g.groupName);
  const modelItem = (o) => {
    const hint = [last?.model === o.value && t('draft.model_last'), o.description].filter(Boolean).join(' · ');
    return {
      label: o.label,
      badge: o.is_group ? t('chat.model_group_badge') : undefined,
      hint: hint || undefined,
      checked: model === o.value,
      onClick: () => setModel(o.value),
    };
  };
  // 思考强度放在最上面：模型列表很长，放在后面要滚到底才看得到
  const modelItems = [
    efforts.length > 0 && { head: t('pet.gen_effort') },
    efforts.length > 0 && { label: defEffort ? t('draft.effort_default_is', { name: effortName(defEffort) }) : t('pet.gen_effort_default'), checked: !effort, onClick: () => setEffort('') },
    ...efforts.map((x) => ({ label: effortName(x), hint: last?.effort === x ? t('draft.model_last') : undefined, checked: effort === x, onClick: () => setEffort(x) })),
    { head: t('chat.model') },
    !modelOpts.length && !loadingModels && { label: t('action.refresh'), onClick: () => refreshModels((n) => n + 1) },
    { label: t('draft.model_default'), checked: !model, onClick: () => setModel('') },
    ...(hasModelGroups
      ? modelGroups.flatMap((g) => [g.groupName && { head: g.groupName }, ...g.options.map(modelItem)])
      : modelOpts.map(modelItem)),
  ];
  // 按钮上的选择正是上次用的（没另选）：标一下，免得以为默认就是这个
  const usingLast = Boolean(last && !modelTouched.current && !effortTouched.current && (model || effort) && (last.model ?? '') === model && (last.effort ?? '') === effort);
  // 按钮上始终是“模型 · 强度”
  const modelLabel = curModel?.label || model || (!modelOpts.length && loadingModels ? t('common.loading') : t('draft.model_default'));
  const effortLabel = effort ? effortName(effort) : defEffort ? effortName(defEffort) : t('draft.effort_default');
  const modelText = efforts.length ? (
    <span className="draft-model-choice">
      <span className="ellipsis">{modelLabel}</span>
      <span> · {effortLabel}</span>
    </span>
  ) : modelLabel;
  // @ 文件、/ 和 $ 技能的提示（和对话页输入框一样）：按要开的工具、项目目录取
  const assist = useComposeAssist({ client, device, agent: !container && launch !== 'custom' ? launch : null, workdir: container ? '' : workdir, text, setText, area: input });
  // 选中模板：填进输入框，不发送；已经写了字就接在后面
  const pickPrompt = (p) => {
    setText((cur) => (cur.trim() ? `${cur.trimEnd()}\n\n${p}` : p));
    input.current?.focus();
  };
  // 手机上的“＋”菜单：引用文件、技能、附件（模板接在后面，见 PromptsMenu 的 extra）
  const typeText = missing(launch) ? `${toolName} · ${t('sess.not_installed')}` : launch === 'custom' ? toolName : `${toolName} · ${modeName}`;
  const typeIconOnly = narrow && !missing(launch);
  const plusItems = [
    assist.on && workdir && { icon: AtSign, label: t('chat.mention'), hint: t('chat.mention_hint'), onClick: () => assist.trigger('@') },
    assist.on && {
      icon: Sparkles,
      label: t('chat.skill_pick'),
      hint: t(launch === 'codex' ? 'chat.skill_pick_codex' : 'chat.skill_pick_hint'),
      onClick: () => assist.trigger(launch === 'codex' ? '$' : '/'),
    },
    willChat && { icon: Paperclip, label: t('draft.attach'), onClick: () => fileInput.current?.click() },
  ].filter(Boolean);
  // 没装的工具：点开始就先在后台用官方方式装，装好后自动接着开始
  const [job, setJob] = useState(null);
  const [afterInstall, setAfterInstall] = useState(false);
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
    setError(null);
    try {
      setJob(await client.post('/tools/install', { tool: launch }));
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
    go();
  }, [installed]);
  const where = container ? container.dir.trim() : workdir.trim();
  // 不能新建的原因：写在输入框上面，草稿留着
  const blocked = !allowed ? t('sess.why_locked') : offline ? t('draft.offline', { device: devObj ? deviceName(t, devObj) : '' }) : !where ? t('sess.why_no_folder') : null;
  const target = () =>
    project ?? (container ? { device, workdir: '', container: { name: container.name, dir: container.dir.trim() || '/' }, items: [] } : { device, workdir, container: null, items: [], shell, auto_start: autoStart });
  // 终端：点了就开，不用草稿
  const openNow = async (l) => {
    if (blocked) return toast(blocked, 'error');
    await ui.quickCreate(target(), l);
  };
  const go = async () => {
    if (busy || blocked) return;
    setError(null);
    if (missing(launch)) {
      // 能直接装的就装（没有 Node.js 时新版客户端先自己装），装好后自动开始；旧版客户端又没有 npm 时打开说明怎么装的窗口
      if (canInstall) {
        if (job?.state !== 'running') install();
      } else if (!container) ui.install(launch, device, workdir);
      return;
    }
    const body = text.trim();
    if (launch === 'custom' && !body) {
      input.current?.focus();
      return;
    }
    if (willChat && files.some((f) => f.large) && !(await confirmLargeFiles(files.map((f) => f.file), confirm, t, launch))) return;
    const prompt = !willChat && PROMPT_LAUNCHES.includes(launch) ? body : '';
    setBusy(true);
    try {
      const r = await client.post('/instances', {
        super_session: superSession,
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
      if (r.id) {
        rememberTerminals(device, [r]);
        s.rememberItem?.(r, device);
      }
      // agy 未手选时由真实会话按最终账号校验偏好，避免把旧缓存当成显式选择。
      const preset = pickModel ? firstModelPreset(launch, model, effort, modelTouched.current, effortTouched.current) : null;
      writeLastLaunch(launch, termMode);
      // 点过模型菜单：这次选的记下来（选回默认就忘掉），下次新建时预先选好；那台电脑的客户端太旧时没有这个接口
      // agy 的非默认选项在首发确认后由客户端按最终账号保存。
      const resetAgy = launch === 'agy' && ((modelTouched.current && !model) || (effortTouched.current && !effort && !modelTouched.current));
      if (pickModel && (resetAgy || (launch !== 'agy' && (modelTouched.current || effortTouched.current)))) {
        const rememberedEffort = resetAgy ? '' : effort;
        rememberCachedDraftModel(device, launch, profile, model, rememberedEffort);
        const saved = client.post('/draft/model_memory', { agent: launch, profile: profile ?? '', model, effort: rememberedEffort }).catch(() => {});
        if (resetAgy) await saved;
      }
      if (willChat && r.chat_ui && (body || files.length || preset)) queueFirst(r.id, body, files.map((f) => f.file), preset, launch);
      // 全部权限只在能选的类型（AI 会话）上记
      if (!container) s.touchProject(device, r.workdir ?? workdir, { launch, shell: shell.trim(), auto_start: autoStart, ...(canFull ? { full_access: fullAccess } : {}) });
      latest.current.sent = true;
      writeDraft(draftKey, '');
      setFiles([]);
      s.reload();
      s.reloadFolders();
      ui.openSession(r.id);
    } catch (e) {
      setError(e);
      setBusy(false);
    }
  };
  // 附件（图片和其他文件）：等会话起来了再传（上传要会话号），这里先留着
  const addFiles = (list) => {
    const all = [...(list ?? [])];
    if (!all.length) return false;
    if (files.length + all.length > ATTACH_MAX) toast(t('chat.attach_too_many', { n: ATTACH_MAX }), 'error');
    setFiles((cur) => [...cur, ...all.map((file, k) => ({ key: `${Date.now()}-${k}`, file }))].slice(0, ATTACH_MAX));
    return true;
  };
  const removeFile = (key) => setFiles((cur) => cur.filter((f) => f.key !== key));
  const imageFiles = files.filter((f) => f.url);
  const viewIdx = viewImg != null ? imageFiles.findIndex((f) => f.key === viewImg) : -1;
  const projName = container ? container.name : project?.name || baseName(workdir) || workdir || '…';
  const recent = project && !container ? projectEntries(project).rest.filter((x) => x.kind === 'conv').slice(0, RECENT_N) : [];
  const empty = !text.trim() && !files.length;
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
  const ph = launch === 'custom' ? t('sess.ph_custom') : t('draft.ph', { tool: toolName });
  const installing = job?.tool === launch && job.state === 'running';
  const sendLabel = missing(launch) && canInstall ? t('draft.install_start') : t('sess.start');
  const where2 = container ? `${container.name}:${container.dir}` : workdir;
  const superReady = willChat && !container;
  const canSwitchToSuper = !container && persistent && CHAT_LAUNCHES.length > 0;
  const switchToSuperChat = () => {
    if (!canSwitchToSuper) return;
    const nextLaunch = CHAT_LAUNCHES.includes(launch) ? launch : (CHAT_LAUNCHES.includes(lastLaunch?.launch) ? lastLaunch.launch : CHAT_LAUNCHES[0]);
    if (nextLaunch !== launch || termMode) setLaunch(nextLaunch, false);
    setSuperMode(true);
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
        setLaunch(l, launch === 'custom' ? false : termMode);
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
                  : t('draft.mode_normal_hint', { tool: toolName })}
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
              <span className="grow">{blocked}</span>
              {(offline || !where) && (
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
                {picking && <ProjectPicker device={device} workdir={workdir} container={container} onPick={pickProject} onClose={() => setPicking(false)} />}
              </span>
              {where2 && <span className="draft-path mono ellipsis" title={where2}>{where2}</span>}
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
                  onChange={(e) => setText(e.target.value)}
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
                <SwarmEasterEgg enabled={launch === 'codex' && willChat} textareaRef={input} text={text} />
                <textarea
                  ref={input}
                  className="draft-input"
                rows={3}
                autoCapitalize="none"
                value={text}
                onChange={(e) => {
                  setText(e.target.value);
                  assist.onCaret(e);
                }}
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
                        {workdir && <button type="button" className="btn btn-plain btn-icon draft-attach" onMouseDown={(e) => e.preventDefault()} onClick={() => assist.trigger('@')} aria-label={t('chat.mention')} title={t('chat.mention_hint')}>
                          <AtSign size={16} />
                        </button>}
                        <button type="button" className="btn btn-plain btn-icon draft-attach" onMouseDown={(e) => e.preventDefault()} onClick={() => assist.trigger(launch === 'codex' ? '$' : '/')} aria-label={t('chat.skill_pick')} title={t(launch === 'codex' ? 'chat.skill_pick_codex' : 'chat.skill_pick_hint')}>
                          <Sparkles size={16} />
                        </button>
                      </>
                    )}
                    {willChat && (
                      <button type="button" className="btn btn-plain btn-icon draft-attach" onClick={() => fileInput.current?.click()} aria-label={t('draft.attach')} title={t('draft.attach')}>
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
                {pickModel && (
                  <PopMenu
                    sheet
                    className="draft-chip draft-model"
                    icon={(p) => <Brain {...p} />}
                    text={modelText}
                    label={usingLast ? t('draft.model_pick_last') : t('chat.model_pick')}
                    items={modelItems}
                  />
                )}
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
              <button type="submit" onPointerDown={(e) => e.preventDefault()} onMouseDown={(e) => e.preventDefault()} className={`draft-go ${empty || sendLabel !== t('sess.start') ? 'wide' : ''}`} disabled={busy || installing || Boolean(blocked)} aria-label={sendLabel} title={blocked ?? t('sess.start_hint')}>
                {busy || installing ? <Spinner size={16} /> : empty || missing(launch) ? sendLabel : <ArrowUp size={18} />}
              </button>
            </div>
            {container && (
              <div className="start-container">
                <label className="start-container-dir">
                  <span className="muted">{t('sess.container_dir')}</span>
                  <input className="mono" value={container.dir} onChange={(e) => setContainer({ ...container, dir: e.target.value })} spellCheck={false} aria-label={t('sess.container_dir')} />
                  <Button variant="secondary" icon={FolderOpen} onClick={() => setDirPick(true)} aria-label={t('fs.browse')} title={t('fs.browse')} />
                </label>
                <FolderPicker
                  open={dirPick}
                  initial={container.dir}
                  client={containerFs(device, container.name)}
                  onClose={() => setDirPick(false)}
                  onPick={(dir) => setContainer((c) => c && { ...c, dir })}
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
          {newcomer && <DraftTip />}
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
