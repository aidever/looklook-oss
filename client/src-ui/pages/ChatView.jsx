import { Orchestrators, isOrchestrator } from '../shared/Orchestrators.jsx';
// Claude Code 对话界面（docs/CLAUDE_UI.md §5）：同一个 tmux 会话里的交互式 Claude Code 的第二个视图，参照 Claude 桌面端。
// 内容来自 transcript，状态来自 hooks（服务端经 SSE 推过来）；输入、停止、审批都送回同一个进程。
// 对话页里不出现终端：模型、思考强度、权限模式在输入框上切换；Claude Code 自己的选择框读出来显示成弹窗；
// 子代理、后台命令、改动、用量在右侧面板里。只有用户自己切到“终端”标签才看到终端。
// 部分交互参考 CloudCLI UI (https://github.com/siteboon/claudecodeui)，AGPL-3.0-or-later：
// 命令卡片的标题用说明、命令放在下面一行、显示输出行数，参照它的 src/modules/chat/tools/BashCommandDisplay.tsx；
// 子代理步骤的时间线和“显示更早的步骤”参照 src/modules/chat/tools/SubagentTimeline.tsx（都是 7238368），
// 按本仓库的写法重写（2026-10-24）。
import SentTranslation from '../shared/SentTranslation.jsx';
import Select from '../shared/Select.jsx';
import { isRemoteLogin, loginProgress } from '../shared/codexLogin.js';
import { TranslatorCtx, shortLangTag, useLocalizedText, useTranslatedPreview, useSessionTranslator, useTranslator } from '../shared/translator.js';
import { selectionQuote } from '../shared/quoteAlignment.js';
import { TranslationProgress, TranslatedBlock, TranslatorSessionBanner, TranslatorFailBar } from '../shared/TranslatedBlock.jsx';
import {
  Activity,
  ArrowDown,
  ArrowRight,
  ArrowLeft,
  ArrowUp,
  ChartPie,
  Settings2,
  Asterisk,
  Bot,
  Brain,
  BrainCircuit,
  Check,
  ChevronDown,
  ChevronUp,
  ChevronLeft,
  ChevronRight,
  Copy,
  Eye,
  EyeOff,
  Maximize2,
  Minimize2,
  CircleDashed,
  CircleStop,
  CornerDownRight,
  ExternalLink,
  FileDiff,
  FilePen,
  FileText,
  Folder,
  FolderOpen,
  GitBranch,
  GitFork,
  Globe,
  History,
  Hand,
  Hourglass,
  Image as ImageIcon,
  Download,
  Expand,
  Layers,
  ListEnd,
  ListTodo,
  LoaderCircle,
  Minus,
  MessageCircleQuestion,
  PanelRight,
  Pin,
  Plug,
  AtSign,
  Plus,
  RefreshCw,
  Sparkles,
  Search,
  ShieldAlert,
  ShieldCheck,
  Sparkle,
  Square,
  SquareTerminal,
  TriangleAlert,
  Undo2,
  WifiOff,
  Wrench,
  X,
  Zap,
  Rabbit,
  Paperclip,
  MessageSquarePlus,
  MessageCircle,
  MessagesSquare,
  UserRound,
  FolderSearch,
  CircleCheck,
  Play,
  ArrowRightLeft,
  Info,
  CornerDownLeft,
  PencilLine,
} from 'lucide-react';
import { createContext, Fragment, memo, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore } from 'react';
import { pressMenu } from '../shared/press.js';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { useStickToBottom } from 'use-stick-to-bottom';

import { mergeReplyFeed } from '../shared/assistantReplies.js';
import { useAssistantDevice } from '../shared/assistantDevice.jsx';
import { useStatus } from '../App.jsx';
import { can, isSpectating, memberName, sessionOwner, useMe } from '../shared/me.jsx';
import { useDraftModelPicker } from '../shared/useDraftModelPicker.jsx';
import { firstModelPreset } from '../shared/draftModels.js';
import { AgyProfilePick, ClaudeProfilePick, CodexProfilePick } from './ClaudeProfiles.jsx';
import { defaultFullAccess, evaluateDefaultPermOffer, modeToDefaultFullAccess } from '../shared/permDefaults.js';
import { TipBar } from '../shared/tips.jsx';
import { invalidateDraftModels } from '../shared/draftModels.js';
import { nextLimitExpiry, pruneExpiredLimits, readInstanceUsage, subscribeUsage, usageDeviceKey, usageQuotaMeters, writeInstanceUsage } from '../shared/usageCache.js';
import { formatPlanLabel, resolveSessionAccount } from '../shared/sideAccount.js';
import { api, deviceApi, deviceUrlWith, fetchRaw, localApi, isLocalDevice, plainLinksWork, rememberTerminals, rtcMode, selectedDevice, terminalDevice } from '../shared/api.js';
import { isTouch } from '../shared/KeyBar.jsx';
import { chatDecoder, chatEventsMode, chatSnapshotRecovery, createEventBatcher, onChatEventsMode, openChatEventSource } from '../shared/chatEvents.js';
import { claudeSpinnerText, codexActivity, pickSpinnerVerb, sharedThinkingSpinnerText } from '../shared/spinner.js';
import { commandSeconds, elapsedTier, extractErrorPreview, extractExitCode, parseCommandSummary } from '../shared/commandSummary.js';
import { pathResolver } from '../files/pathLinks.js';
import { openViewTab, sizeable, SizeButtons, sizeKey, useFullHost } from '../files/viewSize.jsx';
import {
  CODEX_ACTIONS,
  CODEX_COMMANDS,
  contextGauge,
  AGY_ACTIONS,
  AGY_COMMANDS,
  AGY_ONLY,
  CODEX_ONLY,
  COMMANDS,
  SDK_UNAVAILABLE,
  EFFORTS,
  effortShown,
  effortOption,
  effortsFor,
  EMPTY,
  groupModelOptions,
  CODEX_DISPATCH_MODES,
  CODEX_MODE_CHOICES,
  MODE_CHOICES,
  TERMINAL_ONLY,
  applyEvent,
  previewVisible,
  backgroundCounts,
  chatRows,
  conversationAgents,
  agentReadDelay,
  agyAgentReadDelay,
  toolState,
  conversationResources,
  contentText,
  diffLines,
  diffStat,
  duration,
  EDIT_TOOLS,
  fieldKind,
  KNOWN_DIALOGS,
  knownDialog,
  insertMention,
  assistTrigger,
  consumeSkillQuery,
  commandMatches,
  latestTodos,
  limitResetAt,
  maskEmail,
  maskEmails,
  mentionAt,
  skillAt,
  slashAt,
  editArrived,
  modelLabel,
  modelView,
  parseJson,
  popoverLayout,
  asyncQuestionCard,
  asyncQuestionText,
  questionReply,
  attachmentLimit, newSubmitId,
  ATTACH_MAX,
  attachName,
  composeMessage,
  parseUserText,
  resultsById,
  slashAction,
  sendCodexNew,
  splitLinks,
  tokens,
  toolCounts,
  toolSummary,
  toolUseIds,
  workParts,
} from '../shared/chat.js';
import { copyText, showManualCopy } from '../shared/chatCopy.js';
import { useContextMenu } from '../shared/ContextMenu.jsx';
import ErrorBoundary from '../shared/ErrorBoundary.jsx';
import { errorText } from '../shared/i18n.js';
import Markdown from '../shared/Markdown.jsx';
import ImageViewer from '../shared/ImageViewer.jsx';
import { deviceName, useDevices } from '../shared/devices.jsx';
import { routeSummary } from '../shared/modelRoute.js';
import { useSessionUi } from './Sessions.jsx';
import { useRouter } from '../shared/router.jsx';
import { renameSession, sessionTitle, useSessions } from '../shared/sessions.jsx';
import { chatTime, formatTime, parseInstant, relativeTime, spanText } from '../shared/time.js';
import { queueFirst, cancelFirstFile, canRecoverFirst, dropFirst, retryFirst, useFirstSend } from '../shared/firstSend.js';
import { pickDroppedFiles, UploadStore } from '../shared/uploader.js';
import { AttachmentList } from '../shared/AttachmentCard.jsx';
import { checkLocalFiles, localTarget } from '../shared/localFiles.js';
import { useFileDrop } from '../shared/useFileDrop.js';
import { attachment, attachmentPaths, attachmentState, confirmLargeFiles, enqueueAttachment } from '../shared/chatUploads.js';
import { inputHistory, readInputs, rememberInput, searchInputs } from '../shared/inputHistory.js';
import KeyHint from '../shared/KeyHint.jsx';
import { BranchContext, BranchButton, BranchDialog, BranchHistory, sessionDestination } from './ChatBranch.jsx';
import { useMessageCopy } from './ChatCopy.jsx';
import AssistantMarkdown, { AutomationContext } from '../shared/AssistantMarkdown.jsx';
import { automationLinks, translatedText, visibleAssistantText, visibleUserText } from '../shared/translationView.js';
import ShareDialog from './ChatShare.jsx';
import PopMenu from '../shared/PopMenu.jsx';
import ChatPet from '../shared/ChatPet.jsx';
import SwarmEasterEgg from '../shared/SwarmEasterEgg.jsx';
import { ReactorStrip, ReactorTab, useReactor } from './ChatReactor.jsx';
import { AgentConnection, AgentHub, AgentMap, AgentViewSwitch, agentAccent } from './AgentFlow.jsx';
import { Button, CopyButton, PageActive, Modal, QrCode, Skeleton, Spinner, useConfirm, useLoad, useToast } from '../shared/ui.jsx';
import { cleanTerminalOutput, extractLoginUrl, hasQrOrLogin, parseTerminalQr } from '../shared/terminalQr.js';
import { useSubmitLock } from '../shared/submitLock.js';
import { KindIcon, ProfilesApi, ProfilesList, profileName } from './ClaudeProfiles.jsx';
import SkillsSection, { SkillsApi } from './Skills.jsx';
import { FindBar, MessageSheet, OutlineTab, UserActs, fillInput, useChatKeys, useLongPress } from './ChatTools.jsx';
import { ChatTurnNav } from './ChatNav.jsx';
import './OrbitDock.css';
import { GeminiSparkle, LaunchIcon } from '../shared/brands.jsx';
import { ChatHowTo, NotifyAsk } from './ChatTips.jsx';
import { CodexTools, RuleEditor, useChatRules } from './CodexTools.jsx';
import { toolSuggestion, withInstructions } from '../shared/codexTools.js';
import { CodexWelcome } from './CodexWorkspace.jsx';
import { sendActionKey } from '../shared/codexWorkspace.js';
import { endpoints as fileEndpoints, Preview as FilePreview } from './FileBrowser.jsx';
import { AgentsSection, FeedbackDialog, HookAdd, McpLogin, PluginsSection, SandboxRow, StatusDialog } from './ChatManage.jsx';
import { CommandStatus, holdPathKey, useMentions, SkillChips, SkillText } from '../shared/composeAssist.jsx';
import { useSkillPicker } from '../shared/SkillPicker.jsx';
import { chatDrafts, sweepExpiredDrafts } from '../shared/chatDraft.js';
import { isSkill, matchSkills, withSkills } from '../shared/composerSkills.js';
import { useCommands } from '../shared/useCommands.js';
import { imeComposing } from '../shared/ime.js';
import { commandChoices, continueState, quotaInterrupted } from '../shared/chat.js';
import { visibleChatList, watchChatFill } from '../shared/chatHistory.js';
import { previewUrls, usePreviewUrls } from '../shared/previewUrls.js';
import { shownFocus } from '../shared/termFrame.js';
import { splitTitle } from '../shared/title.js';
import { clockAt, useSeenPing } from '../shared/board.js';
import { touchUi, useLayer } from '../shared/layers.js';
import { connManaged, isOnline, onDeviceRestored, useDeviceConn } from '../shared/conn.js';
import { takeChatInsert } from '../shared/chatInsert.js';
import { AssistantOpen, useOpenSession } from '../shared/assistantOpen.js';
import { parseAssistantEventBody } from '../shared/assistantHelpers.js';
import { useLinkOpen } from '../shared/linkOpen.jsx';

// ---------------- 数据 ----------------

/** 服务端状态里的 `agent` → 文案里的 {{agent}}；老版本服务端不带 agent，就是 Claude Code */
const AGENT_NAMES = { claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity' };
/** 这个对话的 AI 工具和它支持的操作（`status.caps`；老版本服务端不带 caps，就是全部可用）：界面只按它显示按钮 */
const AgentCtx = createContext({ id: 'claude', name: AGENT_NAMES.claude, caps: {}, sessionId: null });
/** 这段对话产出的文件（Codex）：list 给资源栏，links（文字里的写法 → 地址）给回复里的路径变成链接 */
const ArtifactCtx = createContext({ list: [], links: null, fileUrl: null, paths: null, cwd: null });

/** 在右侧面板里打开一个子代理的步骤：`openAgent({ id, tool_use_id, … })`（ChatView 提供；对话里的子代理卡片、运行中的子代理条用） */
const SideCtx = createContext({ openAgent: null });

/**
 * 编辑重发（ChatView 提供）：`{ off, running, run(key, text, keepImages, images) }`。只有主对话里的用户消息能改（子代理的步骤里没有）。
 * off：暂时不能改的原因（连不上电脑）；running：这一轮还在跑（发出时后台先停下它）。
 */
const EditCtx = createContext(null);

const terminalHref = (id, href, device = null) => deviceUrlWith(href, device ?? terminalDevice(id) ?? (rtcMode ? selectedDevice() : null));
/** 产出的文件的地址：图片、PDF、音视频、文本直接在浏览器里看，其余下载 */
const artifactUrl = (id, path, download) => terminalHref(id, `/api/instances/${id}/chat/artifact?path=${encodeURIComponent(path)}${download ? '&download=1' : ''}`);
/**
 * 回复里链接到这台电脑上其他文件（不是这段对话产出的）：文字和图片和“文件”标签一样用预览打开（浏览器里直接看），
 * 其他（PDF、Office、压缩包……）预览只会显示成乱码，直接下载
 */
const localFileUrl = (id, path) => {
  const kind = /\.(pdf|docx?|xlsx?|pptx?|zip|7z|rar|gz|tgz|tar|bz2|xz|dmg|exe|msi|pkg|apk|mp3|mp4|mov|wav|webm|sqlite|db)$/i.test(path) ? 'download' : 'preview';
  return terminalHref(id, `/api/instances/${id}/${kind}?path=${encodeURIComponent(path)}`);
};

/** 和 useTranslation 一样，但文案里的 {{agent}} 换成这个对话的 AI 工具（`name` 给了就用它，否则看上层的 AgentCtx） */
function useT(name) {
  const { t, i18n } = useTranslation();
  const ctx = useContext(AgentCtx);
  const agent = name ?? ctx.name;
  return { t: useCallback((key, opts) => t(key, { agent, ...opts }), [t, agent]), i18n };
}

/**
 * 订阅对话事件（怎么收见 shared/chatEvents.js）：
 * - mux 模式经 `/api/mux` 开 muxEventSource，所有挂着的对话都可以开；
 * - 退路模式（mux 用不了）走原生 EventSource，只给显示着的对话（`active`）开，免得把浏览器同一地址的 6 条连接占满；
 * - 连不上时 EventSource / muxEventSource 自己重连，服务端拒绝（4xx）进入 CLOSED 时隔几秒再试，并取一次快照拿到错误。
 */
export function useChat(id, active, historyLimit = 200, device = null) {
  const [state, dispatch] = useReducer((s, a) => applyEvent(s, a.type, a.data), EMPTY);
  const stateRef = useRef(state);
  stateRef.current = state;
  const [online, setOnline] = useState(false);
  const [error, setError] = useState(null);
  // 中断或记录文件不可用时，不能一直显示未确认的片段。
  useEffect(() => {
    if (!state.pendingPreview) return undefined;
    const timer = setTimeout(() => dispatch({ type: 'expirePreview', data: state.pendingPreview }), 3000);
    return () => clearTimeout(timer);
  }, [state.pendingPreview]);
  const [attempt, reconnect] = useReducer(n => n + 1, 0);
  const [mode, setMode] = useState(chatEventsMode);
  useEffect(() => onChatEventsMode(setMode), []);
  const pageActive = useContext(PageActive);
  // mux / sse 模式下与 SessionStage 会话保持一致不断流，避免切离再切回常驻助理页时闪出“正在重新连接…”；
  // 仅在 fallback（原生 HTTP/1.1）下按页面与当前焦点暂停，避免占满 6 条连接槽。
  const listen = mode === 'mux' || mode === 'sse' || (mode === 'fallback' && pageActive && active);
  useEffect(() => {
    if (!listen) {
      setOnline(false);
      return undefined;
    }
    let es = null;
    let retry = null;
    let alive = true;
    let failedUrl = null;
    const reqApi = device ? deviceApi(device) : api;
    const eventsUrl = () => {
      const after = stateRef.current?.items?.length ? (stateRef.current.start ?? 0) + stateRef.current.items.length : 0;
      const qs = after > 0 ? `delta=1&after=${after}` : 'delta=1';
      return terminalHref(id, `/api/instances/${encodeURIComponent(id)}/chat/events?${qs}`, device);
    };
    const recovery = chatSnapshotRecovery(
      async () => {
        const data = await reqApi.get(`/instances/${id}/chat`);
        // 补读若补齐了设备路由，立即按新地址重新连接。
        if (alive && failedUrl && retry && eventsUrl() !== failedUrl) {
          failedUrl = null;
          clearTimeout(retry);
          retry = null;
          connect();
        }
        return data;
      },
      dispatch,
      (err) => {
        if (!alive) return;
        setError(err);
      },
    );
    // 在线状态由当前流的有效事件确认。异步刷帧、本地 reset 和补读均不能把断流变成在线。
    const batcher = createEventBatcher(recovery.receive);
    setOnline(false);
    const connect = () => {
      if (!alive) return;
      const url = eventsUrl();
      const source = openChatEventSource(url);
      es = source;
      const decode = chatDecoder();
      let received = false;
      const restart = () => {
        if (!alive || source !== es) return;
        setOnline(false);
        source.close();
        es = null;
        failedUrl = url;
        clearTimeout(retry);
        retry = setTimeout(() => {
          retry = null;
          connect();
        }, 5000);
        batcher.push('reset');
      };
      for (const type of ['snapshot', 'status', 'status_delta', 'items', 'reset']) {
        source.addEventListener(type, (e) => {
          if (!alive || source !== es) return;
          let event;
          try {
            event = decode(type, JSON.parse(e.data));
          } catch {
            restart();
            return;
          }
          if (type !== 'reset') {
            received = true;
            setOnline(true);
            setError(null);
          }
          batcher.push(...event);
        });
      }
      source.onerror = () => {
        if (!alive || source !== es) return;
        if (source.readyState === 2) return restart();
        setOnline(false);
        // 原生 SSE 断流后浏览器通常要等数秒。仅对收到过有效事件的流快速重开一次，
        // 失败后交回浏览器退避。mux 在同一 socket 恢复时统一唤醒。
        if (received && mode === 'sse' && !document.hidden) {
          source.close();
          es = null;
          retry = setTimeout(() => {
            retry = null;
            connect();
          }, 350);
        }
      };
    };
    const wake = () => {
      if (!alive || document.hidden || (!retry && es?.readyState !== 0)) return;
      clearTimeout(retry);
      retry = null;
      es?.close();
      batcher.flush();
      connect();
    };
    const restored = (event) => {
      if (!event.persisted || !alive) return;
      es?.close();
      clearTimeout(retry);
      retry = null;
      batcher.flush();
      setOnline(false);
      connect();
    };
    window.addEventListener('pageshow', restored);
    const off = onDeviceRestored(device || terminalDevice(id), wake);
    const visible = () => { if (retry) wake(); };
    window.addEventListener('online', visible);
    document.addEventListener('visibilitychange', visible);
    connect();
    return () => {
      alive = false;
      off();
      window.removeEventListener('pageshow', restored);
      window.removeEventListener('online', visible);
      document.removeEventListener('visibilitychange', visible);
      batcher.cancel();
      recovery.cancel();
      clearTimeout(retry);
      es?.close();
    };
  }, [id, device, mode, listen, attempt]);
  useEffect(() => {
    const request = state.missingHistory;
    if (!listen || !request) return undefined;
    const ctrl = new AbortController();
    const reqApi = device ? deviceApi(device) : api;
    const finish = (page) => {
      if (!ctrl.signal.aborted) dispatch({ type: 'restoreHistory', data: { request, page } });
    };
    reqApi.get(`/instances/${id}/chat/history?before=${request.before}&limit=${request.before - request.start}`,
      { signal: ctrl.signal, deadline: 10000 }).then(finish, () => finish(null));
    return () => ctrl.abort();
  }, [id, device, listen, state.missingHistory]);
  const gapRequest = state.gap?.request;
  useEffect(() => {
    if (!listen || !gapRequest) return undefined;
    const ctrl = new AbortController();
    const reqApi = device ? deviceApi(device) : api;
    reqApi.get(`/instances/${id}/chat`, { signal: ctrl.signal, deadline: 10000 }).then(
      (snapshot) => {
        if (!ctrl.signal.aborted) dispatch({ type: 'fillGap', data: { request: gapRequest, snapshot } });
      },
      () => { /* 断线时保留现有正文和待拼片段，等前缀或重连快照，不能循环补读。 */ },
    );
    return () => ctrl.abort();
  }, [id, device, listen, gapRequest]);
  const loadOlder = useCallback(async () => {
    if (state.start <= 0) return;
    const reqApi = device ? deviceApi(device) : api;
    const data = await reqApi.get(`/instances/${id}/chat/history?before=${state.start}&limit=${historyLimit}`);
    dispatch({ type: 'older', data: { ...data, request: { token: state.pageToken, before: state.start, session: state.status?.session_id } } });
  }, [id, device, state.start, state.pageToken, state.status?.session_id, historyLimit]);
  return { ...state, online, error, loadOlder, reconnect };
}

// ---------------- 条目 ----------------

/** 工具的种类：卡片、时间线节点按种类上色 */
const TOOL_KINDS = { Bash: 'run', BashOutput: 'run', KillShell: 'run', Read: 'read', Edit: 'edit', MultiEdit: 'edit', Write: 'edit', NotebookEdit: 'edit', Grep: 'search', Glob: 'search', WebFetch: 'web', WebSearch: 'web', Task: 'agent', Agent: 'agent', TodoWrite: 'todo', ImageGen: 'image' };
const toolKind = (name) => TOOL_KINDS[name] ?? (name.startsWith('mcp__') ? 'mcp' : 'other');
const TOOL_ICONS = { ImageGen: ImageIcon, Bash: SquareTerminal, Read: FileText, Edit: FilePen, MultiEdit: FilePen, Write: FilePen, NotebookEdit: FilePen, Grep: Search, Glob: Search, WebFetch: Globe, WebSearch: Globe, TodoWrite: ListTodo, Task: Bot, Agent: Bot };
const DIFF_TOOLS = ['Edit', 'MultiEdit', 'Write'];
const DIFF_LIMIT = 400;

function Pre({ text, className = '' }) {
  if (!text) return null;
  return <pre className={`chat-pre ${className}`}>{text}</pre>;
}

/** 文字里的网址可以点（工具结果里常有：发布出来的页面、创建的文档……） */
function Linked({ text }) {
  return splitLinks(text).map((p, n) =>
    p.url ? (
      // eslint-disable-next-line react/no-array-index-key -- 片段没有别的标识
      <a key={n} href={p.url} target="_blank" rel="noopener noreferrer">
        {p.text}
      </a>
    ) : (
      p.text
    ),
  );
}

/** 格式化好的 JSON，右上角可以复制（复制的是完整的原文） */
function JsonBlock({ value, raw, className = '' }) {
  const text = JSON.stringify(value, null, 2);
  return (
    <div className="chat-json">
      <pre className={`chat-pre ${className}`}>
        <Linked text={text} />
      </pre>
      <span className="chat-json-copy">
        <CopyButton text={raw ?? text} label={false} variant="plain" />
      </span>
    </div>
  );
}

/** 一块文字，右上角有复制（电脑上悬停出现，手机上一直在） */
function Copyable({ text, children }) {
  if (!text) return children;
  return (
    <div className="chat-copyable">
      {children}
      <span className="chat-copyable-btn">
        <CopyButton text={text} label={false} variant="plain" />
      </span>
    </div>
  );
}

/** 轻量复制按钮：放在全区域可点击卡片顶栏内，stopPropagation 避免误触展开/收起 */
function CmdCopyBtn({ text, className = '' }) {
  const { t } = useT();
  const [done, setDone] = useState(false);
  const timer = useRef(null);
  useEffect(() => () => clearTimeout(timer.current), []);
  if (!text) return null;
  const onCopy = (e) => {
    e.stopPropagation();
    copyText(text).then((ok) => {
      if (!ok) return;
      setDone(true);
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setDone(false), 1500);
    });
  };
  return (
    <button
      type="button"
      className={`chat-cmd-copy ${className}`.trim()}
      data-done={done ? '' : undefined}
      onClick={onCopy}
      aria-label={t('chat.cmd_copy')}
      title={t('chat.cmd_copy')}
    >
      {done ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}
      {done && <span>{t('chat.cmd_copied')}</span>}
    </button>
  );
}

/** 多行命令代码块：超过 1 行时带行号，可选中复制且点击不触发折叠 */
function CommandCodeBlock({ parsed, className = '' }) {
  if (!parsed?.raw) return null;
  if (!parsed.isMultiLine) {
    return (
      <pre className={`chat-cmd-code single ${className}`.trim()} onClick={(e) => e.stopPropagation()}>
        <code>
          <span className="chat-cmd-prompt">$</span> {parsed.raw}
        </code>
      </pre>
    );
  }
  return (
    <div className={`chat-cmd-code multi ${className}`.trim()} onClick={(e) => e.stopPropagation()}>
      <ol className="chat-cmd-lines">
        {parsed.lines.map((line, i) => (
          // eslint-disable-next-line react/no-array-index-key -- 行号即顺序
          <li key={i}>
            <span className="chat-cmd-ln" aria-hidden="true">{i + 1}</span>
            <span className="chat-cmd-src">{line || ' '}</span>
          </li>
        ))}
      </ol>
    </div>
  );
}

/** 等待审批中的 Bash 命令：限高可滚动 + 头部行数/复制/展开切换，保证底部允许/拒绝按钮永不被顶出 */
function ApprovalBashCmd({ command }) {
  const { t } = useT();
  const [expanded, setExpanded] = useState(false);
  const parsed = useMemo(() => parseCommandSummary(command), [command]);
  const long = parsed.lineCount > 8;
  return (
    <div className="chat-ask-cmd" data-expanded={expanded ? '' : undefined}>
      <div className="chat-ask-cmd-head">
        <span className="chat-ask-cmd-label">
          <SquareTerminal size={13} aria-hidden="true" />
          <span>Bash</span>
          {parsed.isMultiLine && <span className="chat-cmd-badge">{t('chat.cmd_lines', { count: parsed.lineCount })}</span>}
        </span>
        <span className="chat-ask-cmd-acts">
          {long && (
            <button type="button" className="chat-ask-cmd-toggle" onClick={() => setExpanded((v) => !v)}>
              {expanded ? t('chat.cmd_collapse') : t('chat.cmd_expand_full')}
            </button>
          )}
          <CmdCopyBtn text={parsed.raw} />
        </span>
      </div>
      <CommandCodeBlock parsed={parsed} className="chat-ask-cmd-body" />
    </div>
  );
}

/** 终端字符画/ANSI 色块二维码：还原为 Crisp SVG 白底黑码 + 4-module 静区，彻底避免行高/折行/暗色反色扫不出 */
function TerminalQrCard({ qr }) {
  const { t } = useT();
  const [invert, setInvert] = useState(false);
  const pad = 4;
  const w = qr.cols + pad * 2;
  const h = qr.rows + pad * 2;
  const path = useMemo(() => {
    const segs = [];
    for (let r = 0; r < qr.rows; r++) {
      const row = qr.matrix[r];
      for (let c = 0; c < qr.cols; c++) {
        if (invert ? !row[c] : row[c]) {
          segs.push(`M${c + pad},${r + pad}h1v1h-1z`);
        }
      }
    }
    return segs.join('');
  }, [qr, invert]);
  return (
    <div className="chat-qr-card">
      <svg className="chat-qr-svg" viewBox={`0 0 ${w} ${h}`} width={220} height={Math.round((220 * h) / w)} shapeRendering="crispEdges" role="img" aria-label="QR Code">
        <rect width={w} height={h} fill="#ffffff" />
        <path d={path} fill="#111111" />
      </svg>
      <div className="chat-qr-foot">
        <button type="button" className="btn btn-plain btn-sm" onClick={() => setInvert((v) => !v)}>
          {t(invert ? 'chat.qr_reset' : 'chat.qr_invert')}
        </button>
      </div>
    </div>
  );
}

/** 工具结果、参数里的一段文字：整段是 JSON 时格式化显示；allowQr=true（仅 Bash/实时终端输出）时还原终端二维码或三方 CLI 登录链接；网址可以点、可以复制 */
function RichText({ text, className = '', allowQr = false }) {
  const { t } = useT();
  if (!text) return null;
  const json = parseJson(text);
  if (json) return <JsonBlock value={json} raw={text} className={className} />;
  const qr = allowQr ? parseTerminalQr(text) : null;
  if (qr) {
    return (
      <div className="chat-qr-block">
        {qr.before && (
          <pre className={`chat-pre ${className}`}>
            <Linked text={qr.before} />
          </pre>
        )}
        <TerminalQrCard qr={qr} />
        {qr.after && (
          <pre className={`chat-pre ${className}`}>
            <Linked text={qr.after} />
          </pre>
        )}
      </div>
    );
  }
  const loginUrl = allowQr ? extractLoginUrl(text) : null;
  return (
    <>
      <Copyable text={text}>
        <pre className={`chat-pre ${className}`}>
          <Linked text={text} />
        </pre>
      </Copyable>
      {loginUrl && (
        <div className="chat-qr-card chat-qr-url">
          <QrCode text={loginUrl} size={156} />
          <div className="chat-qr-foot">
            <a className="btn btn-secondary btn-sm" href={loginUrl} target="_blank" rel="noreferrer noopener">
              <ExternalLink size={14} aria-hidden="true" />
              {t('chat.qr_open_login')}
            </a>
            <CopyButton text={loginUrl} label={false} variant="plain" />
          </div>
        </div>
      )}
    </>
  );
}

/**
 * 认不出的工具（MCP、Artifact、文档、浏览器……）的参数：一项一行。短的值跟在名字后面，
 * 长文字、多行文字、JSON 单独成块（JSON 格式化），网址可以点。
 */
function FieldList({ input }) {
  const entries = Object.entries(input ?? {});
  if (!entries.length) return null;
  return (
    <dl className="chat-fields">
      {entries.map(([k, v]) => {
        const kind = fieldKind(v);
        return (
          <div key={k} className={`chat-field-row ${kind === 'json' || kind === 'block' ? 'wide' : ''}`}>
            <dt className="mono">{k}</dt>
            <dd>
              {kind === 'json' ? (
                <JsonBlock value={typeof v === 'string' ? parseJson(v) : v} raw={typeof v === 'string' ? v : undefined} />
              ) : kind === 'block' ? (
                <RichText text={v} />
              ) : kind === 'link' ? (
                <a href={v.trim()} target="_blank" rel="noopener noreferrer" className="mono">
                  {v.trim()}
                </a>
              ) : (
                <code>{typeof v === 'string' ? v : JSON.stringify(v)}</code>
              )}
            </dd>
          </div>
        );
      })}
    </dl>
  );
}

/** 参数被截断（太长）时：按所在的条目取完整的参数 */
function useFullInput(id, block) {
  const [full, setFull] = useState(null);
  const [busy, setBusy] = useState(false);
  const load = async () => {
    setBusy(true);
    try {
      const raw = await api.get(`/instances/${id}/chat/item?key=${encodeURIComponent(block.item)}`);
      const b = (raw?.message?.content ?? []).find?.((x) => x?.type === 'tool_use' && x.id === block.id);
      if (b?.input && typeof b.input === 'object') setFull(b.input);
    } finally {
      setBusy(false);
    }
  };
  return { input: full ?? block.input ?? {}, truncated: Boolean(block.truncated && !full), canLoad: Boolean(block.item), busy, load };
}

/** 增删行数，后面一条五格的比例条（像 GitHub 那样，一眼看出是加得多还是删得多） */
function DiffStat({ stat }) {
  const total = stat.add + stat.del;
  const green = total ? Math.round((stat.add / total) * 5) : 0;
  return (
    <span className="chat-stat">
      <i className="add">+{stat.add}</i> <i className="del">−{stat.del}</i>
      <span className="chat-stat-bar" aria-hidden="true">
        {[0, 1, 2, 3, 4].map((n) => (
          <b key={n} data-k={n < green ? 'add' : total ? 'del' : ''} />
        ))}
      </span>
    </span>
  );
}

function DiffView({ lines }) {
  const { t } = useT();
  const [all, setAll] = useState(false);
  const shown = all ? lines : lines.slice(0, DIFF_LIMIT);
  // 有行号时（Write、带 structuredPatch 的改动）左边加一栏行号
  const numbered = lines.some((l) => l.no != null);
  return (
    <div className="chat-diff">
      {shown.map((l, n) => (
        // eslint-disable-next-line react/no-array-index-key -- 行没有别的标识
        <div key={n} className={`chat-diff-line d${l.t === '+' ? 'add' : l.t === '-' ? 'del' : l.t === '@' ? 'hunk' : 'ctx'}`}>
          {numbered && <span className="chat-diff-no" aria-hidden="true">{l.no ?? ''}</span>}
          <span aria-hidden="true">{l.t === '@' ? '' : l.t}</span>
          {l.text || ' '}
        </div>
      ))}
      {!all && lines.length > DIFF_LIMIT && (
        <button type="button" className="chat-more" onClick={() => setAll(true)}>
          {t('chat.show_all_lines', { n: lines.length })}
        </button>
      )}
    </div>
  );
}

function TodoList({ todos, active = false, itemKey }) {
  return (
    <ul className="chat-todos">
      {todos.map((x, n) => {
        const label = x.status === 'in_progress' ? x.activeForm || x.content : x.content;
        return (
          // eslint-disable-next-line react/no-array-index-key -- 待办没有标识
          <li key={n} data-status={x.status}>
            <span className="chat-todo-box" aria-hidden="true">
              {x.status === 'completed' ? (
                <Check size={12} />
              ) : x.status === 'in_progress' ? (
                active ? <LoaderCircle size={15} className="spin" /> : <span className="chat-todo-dot" />
              ) : x.status === 'failed' ? (
                <X size={12} />
              ) : x.status === 'skipped' ? (
                <Minus size={12} />
              ) : null}
            </span>
            {itemKey ? (
              <TranslatedBlock
                itemKey={itemKey}
                field={`todo_${n}`}
                blockType="todos"
                text={label}
                domain="todo list item"
                compact
                renderContent={(txt) => <span>{txt}</span>}
              />
            ) : (
              <span>{label}</span>
            )}
          </li>
        );
      })}
    </ul>
  );
}

/** 工具结果的文字；被截断时可以取完整内容。 */
function ResultText({ id, result, allowQr = false }) {
  const { t } = useT();
  const [full, setFull] = useState(null);
  const [busy, setBusy] = useState(false);
  if (!result) return null;
  const more = async () => {
    setBusy(true);
    try {
      const raw = await api.get(`/instances/${id}/chat/item?key=${encodeURIComponent(result.key)}`);
      const block = (raw?.message?.content ?? []).find?.((b) => b.tool_use_id === result.tool_use_id);
      setFull(contentText(block?.content) || result.content);
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <RichText text={full ?? result.content} className={result.is_error ? 'err' : ''} allowQr={allowQr} />
      {result.images > 0 && <p className="chat-note">{t('chat.images', { n: result.images })}</p>}
      {result.truncated && full == null && (
        <button type="button" className="chat-more" onClick={more} disabled={busy}>
          {t('chat.load_full')}
        </button>
      )}
    </>
  );
}

/** 子代理的最后一条是纯文字回复：结束了（后台运行的子代理一开始就有结果“已在后台启动”，不能看结果） */
const agentDone = (items) => {
  const end = items?.[items.length - 1];
  return Boolean(end?.k === 'assistant' && end.blocks?.some((b) => b.t === 'text') && !end.blocks?.some((b) => b.t === 'tool_use'));
};

/**
 * 子代理自己的步骤（它的 transcript 单独存放）：`enabled` 时加载，没结束时每 2 秒刷新。
 * agent：agentId（工具结果或子代理列表里有）；tool：启动它的工具调用 id（还没有结果时按 prompt 找）。
 */
function useAgentSteps(id, { agent, tool, enabled, live }) {
  const { id: provider } = useContext(AgentCtx);
  const url = `/instances/${id}/chat/agent?tool=${encodeURIComponent(tool ?? '')}&agent=${encodeURIComponent(agent ?? '')}`;
  const [state, setState] = useState(null);
  const [revision, retry] = useReducer((v) => v + 1, 0);
  const { data, error, checked, timedOut } = state?.url === url ? state : {};
  useEffect(() => {
    if (!enabled) return undefined;
    let alive = true;
    let timer = null;
    let misses = 0;
    const load = async () => {
      try {
        const d = await api.get(url);
        if (!alive) return;
        if (provider === 'agy') {
          if (d.detail === 'recorded' && live) misses = 0;
          else misses++;
          const delay = agyAgentReadDelay(d.detail, d.done, misses, live, document.hidden);
          setState((old) => {
            const keep = ['pending', 'missing'].includes(d.detail) && old?.url === url && old.data?.items?.length;
            return { url, data: keep ? { ...d, items: old.data.items } : d, checked: Date.now(), timedOut: delay == null && (!d.done || ['pending', 'missing', 'unavailable'].includes(d.detail)) };
          });
          if (delay != null) timer = setTimeout(load, delay);
          return;
        }
        setState({ url, data: d });
        misses = 0;
        if (!(d.done ?? agentDone(d.items)) && (live || provider === 'claude')) timer = setTimeout(load, document.hidden ? 10000 : 2500);
      } catch (e) {
        if (!alive) return;
        const delay = agentReadDelay(e, ++misses, live || provider === 'agy');
        const denied = e.status === 401 || e.status === 403;
        setState((old) => ({ url, data: !denied && old?.url === url ? old.data : null, error: e, checked: Date.now(), timedOut: delay == null && !denied }));
        if (delay != null) timer = setTimeout(load, delay);
      }
    };
    load();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [enabled, url, live, revision, provider]);
  const items = data?.items ?? [];
  return { data, items, error, checked, timedOut, done: data?.done ?? agentDone(items), retry };
}

function AgentReadStatus({ data, error, retry, checked, timedOut }) {
  const { t } = useT();
  const reason = error ? (error.status === 403 || error.status === 401 ? 'denied' : error.status === 404 ? 'missing' : 'offline')
    : !data ? 'loading' : data.detail ?? (!data.items?.length && !data.done ? 'pending' : null);
  if (!reason) return null;
  return (
    <div className="chat-note" role="status">
      {t(`chat.agent_read_${reason}`)}
      {timedOut && checked && <> {t('chat.agent_read_checked', { time: formatTime(new Date(checked).toISOString(), { seconds: true }) })}</>}
      {(timedOut || ['missing', 'offline', 'unavailable', 'recorded', 'empty', 'unsupported'].includes(reason)) && (
        <button className="chat-more" type="button" onClick={retry}>{t('chat.agent_refresh')}</button>
      )}
    </div>
  );
}

/** 子代理的步骤一次先画这么多（每一步都可能展开成 diff），更早的点了再显示 */
const SUB_STEPS = 25;

/**
 * 工具卡片里子代理的步骤：卡片展开时就加载，左边一条竖线串起来；步骤多时只画最近的，更早的点了再显示。
 * 时间线和“再显示更多”参照 CloudCLI UI 的 SubagentTimeline.tsx。
 */
function SubAgent({ id, block, result, live }) {
  const { t } = useT();
  const { openAgent, agentFlow } = useContext(SideCtx);
  const [open, setOpen] = useState(true);
  // Codex 的子代理：子会话 id 在参数里，还没交回结果时也能看步骤
  const agent = result?.extra?.agentId ?? block.input?.agent_thread_id;
  const { id: provider } = useContext(AgentCtx);
  const { data, items, error, done, retry, checked, timedOut } = useAgentSteps(id, { agent, tool: block.id, enabled: open, live });
  const subEffort = data?.effort ?? block.input?.effort ?? block.input?.reasoning_effort ?? block.input?.thought_level ?? null;
  const subMeta = [
    block.input?.model && modelLabel(block.input.model),
    subEffort ? t(`chat.effort_${subEffort}`, { defaultValue: subEffort }) : null,
  ].filter(Boolean).join(' · ');
  return (
    <div className="chat-sub" data-flow={agentFlow || undefined}>
      <div className="chat-sub-acts">
        <button type="button" className="chat-more" onClick={() => setOpen(!open)} aria-expanded={open}>
          {open ? <ChevronDown size={13} aria-hidden="true" /> : <ChevronRight size={13} aria-hidden="true" />} {t('chat.sub_steps')}
          {open && !done && !error && live && <LoaderCircle size={13} className="spin" aria-hidden="true" />}
        </button>
        {subMeta && <span className="chat-note ellipsis">{subMeta}</span>}
        {openAgent && (
          <button type="button" className="chat-more" onClick={() => openAgent({ id: agent ?? null, tool_use_id: block.id, description: block.input?.description, type: block.input?.subagent_type, model: block.input?.model, effort: subEffort, prompt: block.input?.prompt, receipt: result?.content, state: result?.is_error ? 'failed' : provider === 'agy' && result ? 'launched' : undefined })}>
            <PanelRight size={13} aria-hidden="true" /> {t('chat.agent_open')}
          </button>
        )}
      </div>
      {open && (
        <div className="chat-sub-body" data-live={agentFlow && !done && !error && live && !result || undefined}>
          <AgentReadStatus data={data} error={error} retry={retry} checked={checked} timedOut={timedOut} />
          <BranchContext.Provider value={null}>
            <Rows id={id} items={items} live={!done} limit={SUB_STEPS} />
          </BranchContext.Provider>
        </div>
      )}
      {/* 步骤里最后一段就是子代理的回复；步骤没展开、取不到时才单独显示结果 */}
      {result && (provider === 'agy' || !open || !items.length) && (
        <TranslatedBlock
          itemKey={block.id}
          field="result"
          blockType="subagent"
          text={result.content || ''}
          domain="subagent result"
          renderContent={(txt) => <Markdown text={txt} />}
        />
      )}
    </div>
  );
}

function ToolBody({ id, block, result, live }) {
  const { t } = useT();
  const input = block.input ?? {};
  switch (block.name) {
    case 'Bash':
      return (
        <>
          <Copyable text={input.command ?? ''}>
            <Pre text={`$ ${input.command ?? ''}`} className="cmd" />
          </Copyable>
          <ResultText id={id} result={result} allowQr />
        </>
      );
    case 'Read':
      return <ReadBody id={id} block={block} result={result} />;
    case 'Edit':
    case 'MultiEdit':
    case 'Write':
      return <EditBody id={id} block={block} result={result} />;
    case 'TodoWrite':
      return <TodoList todos={input.todos ?? []} itemKey={block.id} />;
    case 'Task':
    case 'Agent':
      return (
        <>
          {/* Codex 的任务说明是加密的，没有 prompt */}
          {input.prompt && (
            <TranslatedBlock
              itemKey={block.id}
              field="prompt"
              blockType="subagent"
              text={input.prompt}
              domain="subagent task prompt"
              compact
              renderContent={(txt) => <Pre text={txt} />}
            />
          )}
          <SubAgent id={id} block={block} result={result} live={live} />
        </>
      );
    case 'ExitPlanMode':
      return (
        <TranslatedBlock
          itemKey={block.id}
          field="plan"
          blockType="plan"
          text={input.plan ?? ''}
          domain="Claude implementation plan"
          renderContent={(txt) => <Markdown text={txt} />}
        />
      );
    case 'AskUserQuestion':
      return (
        <>
          {(input.questions ?? []).map((q, qi) => (
            <TranslatedBlock
              key={q.question}
              itemKey={block.id}
              field={`q_${qi}`}
              blockType="questions"
              text={`${q.question}${(q.options ?? []).length ? `\n${(q.options ?? []).map((o) => `- ${o.label}${o.description ? `: ${o.description}` : ''}`).join('\n')}` : ''}`}
              domain="AskUserQuestion card"
              compact
              renderContent={(txt) => <Markdown text={txt} />}
            />
          ))}
          <ResultText id={id} result={result} />
        </>
      );
    default:
      return <OtherToolBody id={id} block={block} result={result} />;
  }
}

/** 改动：diff，下面可以打开改后的文件（停在第一处改动） */
function EditBody({ id, block, result }) {
  const { t } = useT();
  const { open: openFile, cwd } = useContext(PreviewCtx);
  const lines = diffLines(block.name, block.input ?? {}, result?.extra);
  const path = block.input?.file_path && absPath(block.input.file_path, cwd);
  // 第一段里改后的行：有行号才知道在哪
  let focus = null;
  if (block.name !== 'Write') {
    for (const l of lines) {
      if (l.t === '@' && focus) break;
      if (l.t === '+' && l.no) focus = { from: focus?.from ?? l.no, to: l.no };
    }
  }
  return (
    <>
      <DiffView lines={lines} />
      {result?.is_error && <ResultText id={id} result={result} />}
      {openFile && path && result && !result.is_error && (
        <div className="chat-read-acts">
          <button type="button" className="chat-more" onClick={() => openFile({ ep: fileEndpoints(id), path, focus })}>
            <Expand size={13} aria-hidden="true" /> {t('chat.edit_open')}
          </button>
          <button type="button" className="chat-more" onClick={() => openFile({ ep: fileEndpoints(id), path, focus, diff: true })}>
            <FileDiff size={13} aria-hidden="true" /> {t('chat.edit_diff')}
          </button>
        </div>
      )}
    </>
  );
}

const IMAGE_FILE = /\.(png|jpe?g|gif|webp|bmp|svg|avif|ico)$/i;

/**
 * 读文件（Claude 的 Read；Codex 看图片也记成 Read）展开后：图片直接显示，点开看大图；
 * 别的文件没有读到的文字时（Codex）直接内嵌预览，有的时候（Claude）先显示读到的那段，可以切到预览整个文件。
 * 下面一行可以全屏查看（页面里的文件预览）。
 */
function ReadBody({ id, block, result }) {
  const { t } = useT();
  const { open: openFile, cwd } = useContext(PreviewCtx);
  const path = block.input?.file_path && absPath(block.input.file_path, cwd);
  const text = Boolean(result?.content?.trim());
  const [whole, setWhole] = useState(!text);
  const numbered = useMemo(() => (text && !result.is_error ? readLines(result.content) : null), [text, result]);
  if (!path) return <ResultText id={id} result={result} />;
  const ep = fileEndpoints(id);
  const image = IMAGE_FILE.test(path);
  // 读的是哪几行：参数里的 offset、limit，没有时按读到的行号
  const from = Number(block.input?.offset) || numbered?.lines[0]?.no || 0;
  const to = block.input?.limit ? from + Number(block.input.limit) - 1 : numbered?.lines[numbered.lines.length - 1]?.no ?? from;
  const focus = from > 1 || block.input?.limit ? { from: Math.max(1, from), to } : null;
  const open = (line) => openFile?.({ ep, path, focus: line ? { from: line, to: line } : focus });
  return (
    <>
      {image ? (
        <ReadImage id={id} path={path} />
      ) : whole ? (
        <div className="chat-read-preview">
          <FilePreview ep={ep} entry={{ name: fileName(path), path }} sep={pathSep(path)} focus={focus} onClose={() => (text ? setWhole(false) : open())} />
        </div>
      ) : numbered ? (
        <ReadLines id={id} result={result} read={numbered} onLine={openFile ? open : null} />
      ) : (
        <ResultText id={id} result={result} />
      )}
      <div className="chat-read-acts">
        {!image && text && (
          <button type="button" className="chat-more" onClick={() => setWhole(!whole)}>
            {whole ? t('chat.read_show_read') : t('chat.read_show_file')}
          </button>
        )}
        {openFile && (
          <button type="button" className="chat-more" onClick={() => open()}>
            <Expand size={13} aria-hidden="true" /> {t('chat.read_full')}
          </button>
        )}
      </div>
    </>
  );
}

/** Claude 读文件的结果是带行号的（`     1→…` 或 `1\t…`）：拆成行号和文字，后面不是这种格式的（提醒之类）单独留着 */
const READ_LINE = /^\s*(\d+)(?:→|\t)(.*)$/;
function readLines(content) {
  const all = content.split('\n');
  const lines = [];
  let n = 0;
  for (; n < all.length; n++) {
    const m = all[n].match(READ_LINE);
    if (!m) break;
    lines.push({ no: Number(m[1]), text: m[2] });
  }
  if (lines.length < 2) return null;
  return { lines, rest: all.slice(n).join('\n').trim() };
}

/** 读到的那段：带行号的代码块，点行号在大窗里打开、停在那一行 */
function ReadLines({ id, result, read, onLine }) {
  const { t } = useT();
  const text = read.lines.map((l) => l.text).join('\n');
  const [all, setAll] = useState(false);
  const shown = all ? read.lines : read.lines.slice(0, DIFF_LIMIT);
  return (
    <>
      <Copyable text={text}>
        <div className="chat-pre chat-read-lines">
          {shown.map((l) => (
            <div key={l.no}>
              {onLine ? (
                <button type="button" className="chat-read-no" onClick={() => onLine(l.no)} title={t('chat.read_open_line', { n: l.no })}>
                  {l.no}
                </button>
              ) : (
                <span className="chat-read-no">{l.no}</span>
              )}
              <span>{l.text || ' '}</span>
            </div>
          ))}
        </div>
      </Copyable>
      {!all && read.lines.length > DIFF_LIMIT && (
        <button type="button" className="chat-more" onClick={() => setAll(true)}>
          {t('chat.show_all_lines', { n: read.lines.length })}
        </button>
      )}
      {result.truncated && <ResultText id={id} result={{ ...result, content: '' }} />}
    </>
  );
}

/** 读到的图片：缩略图，点开看大图（能缩放、下载） */
function ReadImage({ id, path }) {
  const { t } = useT();
  const url = `/instances/${id}/download?path=${encodeURIComponent(path)}`;
  const src = useGenSrc(url);
  const [broken, setBroken] = useState(false);
  if (broken) return <p className="chat-note">{t('chat.read_image_gone')}</p>;
  return (
    <button type="button" className="chat-read-img" data-chat-image={url} data-name={fileName(path)} disabled={!src} aria-label={t('chat.res_view')} title={path}>
      {src ? <img src={src} alt={fileName(path)} loading="lazy" decoding="async" onError={() => setBroken(true)} /> : <LoaderCircle size={16} className="spin" aria-hidden="true" />}
    </button>
  );
}

/** 认不出的工具：参数一项一行（JSON 格式化、网址可点），被截断的参数可以取完整的；结果同样认出 JSON 和网址 */
function OtherToolBody({ id, block, result }) {
  const { t } = useT();
  const full = useFullInput(id, block);
  return (
    <>
      <FieldList input={full.input} />
      {full.truncated && (
        <p className="chat-note">
          {t('chat.input_truncated')}{' '}
          {full.canLoad && (
            <button type="button" className="chat-more" onClick={full.load} disabled={full.busy}>
              {t('chat.load_full_input')}
            </button>
          )}
        </p>
      )}
      <ResultText id={id} result={result} />
    </>
  );
}

/** 对话生成的图片的地址（`chat/file`）：放进 <img>、查看原图、下载都用它 */
const genFileUrl = (id, name, download) => `/instances/${id}/chat/file?name=${encodeURIComponent(name)}${download ? '&download=1' : ''}`;

/** 一张生成的图片和它的操作（查看原图、下载） */
function GenFigure({ id, name, caption }) {
  const { t } = useT();
  const url = genFileUrl(id, name);
  const src = useGenSrc(url);
  return (
    <figure className="chat-gen-fig" data-chat-image={src ? url : undefined} data-name={name}>
      <button type="button" className="chat-gen-zoom" disabled={!src} aria-label={t('chat.res_view')} title={t('chat.res_view')}>
        <GenImage src={src} name={name} />
      </button>
      <figcaption className="chat-gen-acts">
        <span className="chat-note ellipsis" title={caption || name}>
          {caption || name}
        </span>
        {src && (
          <button type="button" className="btn btn-plain btn-sm">
            {t('chat.res_view')}
          </button>
        )}
        {plainLinksWork() && (
          <a className="btn btn-plain btn-sm" href={`/api${genFileUrl(id, name, true)}`} download={name}>
            {t('chat.res_download')}
          </a>
        )}
      </figcaption>
    </figure>
  );
}

/** Codex 生成的图片：直接显示在对话里（手机上也不用去侧栏找） */
function ImageGenCard({ id, block, result, live }) {
  const { t } = useT();
  return (
    <div className="chat-tool chat-imagegen" data-state={toolState(block, result, live)}>
      <div className="chat-tool-head">
        <ImageIcon size={15} aria-hidden="true" />
        <b>{t('chat.imagegen')}</b>
      </div>
      <GenFigure id={id} name={block.input.file} caption={block.input.prompt} />
    </div>
  );
}

function TodoLine({ block }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const todos = Array.isArray(block.input?.todos) ? block.input.todos : [];
  const done = todos.filter((x) => x.status === 'completed').length;
  const cur = todos.find((x) => x.status === 'in_progress');
  const currentText = cur ? cur.activeForm || cur.content : '';
  return (
    <div className="chat-todo-line">
      <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} disabled={todos.length === 0}>
        {open ? <ChevronDown size={13} className="chat-todo-chev" aria-hidden="true" /> : <ChevronRight size={13} className="chat-todo-chev" aria-hidden="true" />}
        <ListTodo size={13} className="chat-todo-ico" aria-hidden="true" />
        <span className="ellipsis">
          {t('chat.todos_updated', { done, total: todos.length })}
          {currentText && <span className="chat-todo-cur"> · {currentText}</span>}
        </span>
      </button>
      {open && todos.length > 0 && (
        <div className="chat-todo-detail">
          <TodoList todos={todos} />
        </div>
      )}
    </div>
  );
}

function ToolCard(props) {
  if (props.block.name === 'TodoWrite') return <TodoLine block={props.block} />;
  return props.block.name === 'ImageGen' && props.block.input?.file ? <ImageGenCard {...props} /> : <ToolCallCard {...props} />;
}

function BashDescText({ blockId, desc }) {
  const tr = useTranslator();
  const enabled = Boolean(tr?.enabled && tr.blockEnabled?.('tool_descriptions') !== false);
  const cached = enabled && blockId ? tr.blocks?.[blockId]?.bash_desc : null;
  const requestBlock = tr?.requestBlock;
  useEffect(() => {
    if (enabled && blockId && desc && requestBlock) {
      requestBlock(blockId, 'bash_desc', desc, 'Bash command short description');
    }
  }, [enabled, blockId, desc, requestBlock]);
  const shown = enabled && cached?.text && tr.displayMode !== 'original' ? cached.text : desc;
  const title = enabled && cached?.text && shown !== desc ? `${shown}\n(${desc})` : desc;
  return <span className="chat-tool-sum ellipsis plain" title={title}>{shown}</span>;
}

function SummaryDetails({ item }) {
  const { t } = useT();
  const [opened, setOpened] = useState(false);
  return (
    <details className="chat-thinking" onToggle={(e) => { if (e.currentTarget.open) setOpened(true); }}>
      <summary>{t('chat.summary')}</summary>
      <TranslatedBlock
        itemKey={item.key}
        field="summary"
        blockType="summary_and_notices"
        text={item.text}
        domain="compacted conversation summary"
        lazy={!opened}
        compact
        renderContent={(txt) => <Markdown text={txt} />}
      />
    </details>
  );
}

function ToolCallCard({ id, block, result, live }) {
  const { t } = useT();
  const { id: agentId, caps } = useContext(AgentCtx);
  const toast = useToast();
  const [bgSent, setBgSent] = useState(false);
  const diff = DIFF_TOOLS.includes(block.name) ? diffLines(block.name, block.input, result?.extra) : null;
  const stat = diff ? diffStat(diff) : null;
  // 改动默认展开（看改了什么是最常见的需要），太长的不展开
  const [open, setOpen] = useState(() => Boolean(diff && diff.length <= 40));
  const Icon = TOOL_ICONS[block.name] ?? Wrench;
  const state = toolState(block, result, live, agentId);
  const name = block.name.startsWith('mcp__') ? block.name.split('__').slice(1).join(' · ') : block.name;
  const isBash = block.name === 'Bash';
  const parsedCmd = useMemo(() => (isBash ? parseCommandSummary(block.input?.command ?? '') : null), [isBash, block.input?.command]);
  // 命令有说明时：标题是说明，命令收起时在下面一行（展开后在正文里）
  const cmd = isBash && block.input?.description ? block.input.command : null;
  const out = isBash && result?.content ? result.content.replace(/\s+$/, '') : '';
  const hasQr = useMemo(() => hasQrOrLogin(out), [out]);
  useEffect(() => {
    if (hasQr) setOpen(true);
  }, [hasQr]);
  const outLines = out ? out.split('\n').length : 0;
  const errPreview = useMemo(() => (isBash && state === 'err' ? extractErrorPreview(out) : ''), [isBash, state, out]);
  const exitCode = useMemo(() => (isBash && state === 'err' ? extractExitCode(result) : null), [isBash, state, result]);
  const toggleOpen = () => setOpen((v) => !v);
  const onTriggerKey = (e) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      toggleOpen();
    }
  };
  if (isBash) {
    const desc = block.input?.description?.trim();
    const bgBadge = block.input?.run_in_background === true || Boolean(result?.extra?.backgroundTaskId);
    return (
      <div className="chat-tool chat-tool-bash" data-state={state} data-kind="run" data-open={open ? '' : undefined}>
        <div
          className="chat-cmd-trigger"
          role="button"
          tabIndex={0}
          aria-expanded={open}
          onClick={toggleOpen}
          onKeyDown={onTriggerKey}
        >
          <div className="chat-tool-head">
            {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
            <Icon size={15} className="chat-tool-icon" aria-hidden="true" />
            <b>{name}</b>
            {desc ? (
              <BashDescText blockId={block.id} desc={desc} />
            ) : (
              <span className="chat-tool-sum ellipsis" title={parsedCmd?.raw || undefined}>
                {parsedCmd?.summary ? `$ ${parsedCmd.summary}` : toolSummary(block.name, block.input)}
              </span>
            )}
            {!open && parsedCmd?.isMultiLine && !desc && (
              <span className="chat-cmd-badge">{t('chat.cmd_lines', { count: parsedCmd.lineCount })}</span>
            )}
            {!open && outLines > 0 && <span className="chat-tool-lines">{t('chat.output_lines', { count: outLines })}</span>}
            {bgBadge && <span className="badge">{t('chat.agent_background')}</span>}
            {state === 'err' && exitCode != null && (
              <span className="chat-cmd-exit">{t('chat.cmd_exit_code', { code: exitCode })}</span>
            )}
            <CmdCopyBtn text={parsedCmd?.raw} />
            <span className="chat-tool-state" title={t(`chat.tool_${state}`)}>
              {state === 'run' ? <LoaderCircle size={14} className="spin" /> : state === 'ok' ? <Check size={14} /> : state === 'err' ? <X size={14} /> : null}
            </span>
          </div>
          {!open && desc && parsedCmd?.summary && (
            <div className="chat-cmd-preview">
              <span className="chat-cmd-prompt" aria-hidden="true">$</span>
              <code className="ellipsis">{parsedCmd.summary}</code>
              {parsedCmd.isMultiLine && <span className="chat-cmd-badge">{t('chat.cmd_lines', { count: parsedCmd.lineCount })}</span>}
            </div>
          )}
          {!open && errPreview && (
            <div className="chat-cmd-err-peek">
              <TriangleAlert size={12} aria-hidden="true" />
              <code className="ellipsis">{errPreview}</code>
            </div>
          )}
        </div>
        {/* 终端里的 Ctrl+B：正在跑的命令、子代理放到后台接着跑，这一轮先往下走（stream-json 的 Claude 才有） */}
        {state === 'run' && agentId === 'claude' && caps?.sdk && block.input?.run_in_background !== true && (
          <button
            type="button"
            className="chat-more chat-tool-bg"
            disabled={bgSent}
            onClick={() => {
              setBgSent(true);
              api.post(`/instances/${id}/chat/background`, { tool: block.id }).catch((e) => {
                setBgSent(false);
                toast(errorText(t, e), 'error');
              });
            }}
          >
            {t('chat.to_background')}
          </button>
        )}
        {open && (
          <div className="chat-tool-body">
            <CommandCodeBlock parsed={parsedCmd} />
            <ResultText id={id} result={result} allowQr />
          </div>
        )}
      </div>
    );
  }
  return (
    <div className="chat-tool" data-state={state} data-kind={toolKind(block.name)}>
      <button type="button" className="chat-tool-head" onClick={toggleOpen} aria-expanded={open}>
        {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
        <Icon size={15} className="chat-tool-icon" aria-hidden="true" />
        <b>{name}</b>
        <span className={`chat-tool-sum ellipsis ${cmd || block.name === 'Task' || block.name === 'Agent' ? 'plain' : ''}`} title={block.input?.file_path ?? undefined}>
          {toolSummary(block.name, block.input)}
        </span>
        {!open && outLines > 0 && <span className="chat-tool-lines">{t('chat.output_lines', { count: outLines })}</span>}
        {(block.input?.run_in_background === true || Boolean(result?.extra?.backgroundTaskId)) && <span className="badge">{t('chat.agent_background')}</span>}
        {stat && (stat.add > 0 || stat.del > 0) && (
          <DiffStat stat={stat} />
        )}
        {state === 'launched' ? <span className="badge" title={t('chat.launch_note')}>{t('chat.state_launched')}</span> : (
          <span className="chat-tool-state" title={t(`chat.tool_${state}`)}>
            {state === 'run' ? <LoaderCircle size={14} className="spin" /> : state === 'ok' ? <Check size={14} /> : state === 'err' ? <X size={14} /> : null}
          </span>
        )}
      </button>
      {/* 终端里的 Ctrl+B：正在跑的命令、子代理放到后台接着跑，这一轮先往下走（stream-json 的 Claude 才有） */}
      {state === 'run' && agentId === 'claude' && caps?.sdk && ['Task', 'Agent'].includes(block.name) && block.input?.run_in_background !== true && (
        <button
          type="button"
          className="chat-more chat-tool-bg"
          disabled={bgSent}
          onClick={() => {
            setBgSent(true);
            api.post(`/instances/${id}/chat/background`, { tool: block.id }).catch((e) => {
              setBgSent(false);
              toast(errorText(t, e), 'error');
            });
          }}
        >
          {t('chat.to_background')}
        </button>
      )}
      {open && (
        <div className="chat-tool-body">
          <ToolBody id={id} block={block} result={result} live={live} />
        </div>
      )}
    </div>
  );
}

/** 记忆页的名字：`/memories/projects/shop.md` → `shop` */
const memPageName = (p) =>
  String(p || '')
    .replace(/^\/?memories\/?/, '')
    .replace(/\.md$/, '')
    .split('/')
    .pop();

/** 助理写了记忆：一行淡字（“记住了：页名”），点开看写了什么；没写上的写原因；动到你写的行显示“等你确认”。
 *  `memory` 工具（create / str_replace / insert / delete / rename），旧对话里的 memory_save / memory_forget 也照样画 */
function MemoryLine({ id, block, result, live }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  // 撤销这次（返回的改动 id）：null 没点过、'busy'、'done'
  const [undo, setUndo] = useState(null);
  const toast = useToast();
  const inp = block.input || {};
  const legacy = block.name.endsWith('_save') || block.name.endsWith('_forget');
  const forget = legacy ? block.name.endsWith('_forget') : inp.command === 'delete';
  const state = toolState(block, result, live);
  let out = null;
  try {
    out = result && !result.is_error ? JSON.parse(String(result.content ?? '').trim()) : null;
  } catch {
    out = null;
  }
  const title = legacy ? out?.title || inp.title || '' : memPageName(inp.command === 'rename' ? inp.new_path : inp.path) || memPageName(out?.page);
  // 动到你写的行：等你在记忆页点头
  const proposed = state === 'ok' && Boolean(out?.proposal || out?.pending);
  const label = `chat.memory.${state === 'err' ? (forget ? 'forget_failed' : 'save_failed') : state === 'run' || state === 'idle' ? (forget ? 'forgetting' : 'saving') : proposed ? 'proposed' : forget ? 'forgot' : 'saved'}`;
  const detail =
    state === 'err'
      ? String(result?.content ?? '').trim()
      : legacy
        ? forget
          ? inp.why || ''
          : inp.text || ''
        : inp.command === 'create'
          ? String(inp.file_text || '').replace(/^---\n[\s\S]*?\n---\n+/, '')
          : inp.command === 'str_replace'
            ? inp.new_str || ''
            : inp.command === 'insert'
              ? inp.insert_text || ''
              : inp.command === 'rename'
                ? `${memPageName(inp.old_path)} → ${memPageName(inp.new_path)}`
                : '';
  const canUndo = state === 'ok' && out?.change && !proposed;
  const doUndo = () => {
    setUndo('busy');
    deviceApi(terminalDevice(id))
      .post(`/assistant/memory/changes/${out.change}/undo`)
      .then(
        () => setUndo('done'),
        (e) => (setUndo(null), toast(errorText(t, e), 'error')),
      );
  };
  const openMemoryTab = () => window.dispatchEvent(new CustomEvent('ll-asst-open-memory'));
  return (
    <div className="chat-memory" data-state={state} data-undone={undo === 'done' ? '' : undefined}>
      <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} disabled={!detail}>
        {state === 'run' ? <LoaderCircle size={13} className="spin" aria-hidden="true" /> : forget ? <BrainCircuit size={13} aria-hidden="true" /> : <Brain size={13} aria-hidden="true" />}
        <span className="ellipsis">{title ? t(`${label}_t`, { title }) : t(label)}</span>
      </button>
      {proposed && (
        <button type="button" className="chat-memory-undo" onClick={openMemoryTab}>
          {t('asst.tab.memory')}
        </button>
      )}
      {canUndo && (
        <button type="button" className="chat-memory-undo" onClick={doUndo} disabled={Boolean(undo)}>
          {undo === 'done' ? t('chat.memory.undone') : t('chat.memory.undo')}
        </button>
      )}
      {open && detail && <p className="chat-memory-detail">{detail}</p>}
    </div>
  );
}


/**
 * 两段文字之间连续的工具调用合成一行（“运行 2 条命令 · 读取 3 个文件 · 修改 1 次”），默认收起，点开再看每一次。
 * 标题：各工具的次数、改动的增删行数；只有一种工具时跟着涉及的文件或命令；正在运行时显示正在做的那一步。
 */
function ToolGroup({ id, row, results, live }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const calls = row.calls;
  const states = calls.map((b) => toolState(b, results.get(b.id), live));
  const state = states.includes('run') ? 'run' : states.includes('err') ? 'err' : states.every((x) => x === 'ok') ? 'ok' : 'idle';
  const kinds = toolCounts(calls);
  const Icon = kinds.length === 1 ? TOOL_ICONS[calls[0].name] ?? Wrench : Layers;
  // 每种工具一段，按种类上色
  const label = kinds.map(([name, n], i) => (
    <span key={name} data-kind={toolKind(name)}>
      {i > 0 && ' · '}
      {t(`chat.count.${name}`, { count: n, name: name.startsWith('mcp__') ? name.split('__').slice(1).join(' · ') : name, defaultValue: '{{name}} ×{{count}}' })}
    </span>
  ));
  const groupKind = new Set(calls.map((b) => toolKind(b.name))).size === 1 ? toolKind(calls[0].name) : 'mix';
  // 正在运行时显示正在做的那一步；只有一种工具时列出涉及的文件、命令（几种混在一起时列出来太乱）
  const summarizeCall = (b) => {
    if (b.name === 'Bash' && !b.input?.description && b.input?.command) {
      return parseCommandSummary(b.input.command).summary || toolSummary(b.name, b.input);
    }
    return toolSummary(b.name, b.input);
  };
  const running = calls.find((b, n) => states[n] === 'run');
  const sums = running ? [summarizeCall(running)] : kinds.length === 1 ? [...new Set(calls.map(summarizeCall).filter(Boolean))] : [];
  const errCount = states.filter((x) => x === 'err').length;
  let stat = null;
  for (const b of calls) {
    if (!EDIT_TOOLS.has(b.name)) continue;
    const d = diffStat(diffLines(b.name, b.input, results.get(b.id)?.extra));
    stat = { add: (stat?.add ?? 0) + d.add, del: (stat?.del ?? 0) + d.del };
  }
  return (
    <div className="chat-tool chat-group" data-state={state} data-kind={groupKind}>
      <button type="button" className="chat-tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
        <Icon size={15} className="chat-tool-icon" aria-hidden="true" />
        <b>{label}</b>
        <span className="chat-tool-sum ellipsis">{sums.join(', ')}</span>
        {errCount > 0 && <span className="chat-cmd-exit">{t('chat.cmd_group_err', { count: errCount })}</span>}
        {stat && (stat.add > 0 || stat.del > 0) && (
          <DiffStat stat={stat} />
        )}
        <span className="chat-tool-state" title={t(`chat.tool_${state}`)}>
          {state === 'run' ? <LoaderCircle size={14} className="spin" /> : state === 'ok' ? <Check size={14} /> : state === 'err' ? <X size={14} /> : null}
        </span>
      </button>
      {open && (
        <div className="chat-group-body">
          {calls.map((b) => (
            <ToolCard key={b.id} id={id} block={b} result={results.get(b.id)} live={live} />
          ))}
        </div>
      )}
    </div>
  );
}

/**
 * 一段回复的处理过程（思考、工具、中间的说明）收进一块，结尾的回复留在外面（参照 LiveAgent 的 AssistantWorkTrace）：
 * - 在跑的时候展开；看历史时有回复的收起，没有回复的（停在工具上、被打断）展开，不然什么都看不见
 * - 这一轮做完、有回复：自动收起一次，之后展开收起都听用户的
 * - 等你确认（approval）：强制展开一次，看得到要确认的是什么；之后用户再收起不跟他抢
 * - 在跑的时候用户收起了：标题下面留着正在做的那一步
 */
function WorkTrace({ id, keys, part, attention, tail, children }) {
  const { t } = useT();
  const { running, answer, turn } = part;
  const [open, setOpen] = useState(() => running || attention || !answer);
  const keysRef = useRef(keys);
  keysRef.current = keys;
  const hasKeys = Boolean(keys?.length);
  // 上下文视图里点了收在这里面的一条：展开
  useEffect(() => {
    if (!id || !hasKeys) return undefined;
    const on = (e) => keysRef.current?.includes(e.detail) && setOpen(true);
    window.addEventListener(`ll-chat-reveal:${id}`, on);
    return () => window.removeEventListener(`ll-chat-reveal:${id}`, on);
  }, [id, hasKeys]);
  useEffect(() => {
    if (attention) setOpen(true);
  }, [attention]);
  useEffect(() => {
    if (!running && !attention && answer) setOpen(false);
  }, [running, attention, answer]);
  return (
    <section className="chat-work" data-running={running ? '' : undefined}>
      <button type="button" className="chat-work-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
        <span>{running ? t('chat.work_running') : t('chat.work_done')}</span>
        {!running && turn && <span className="chat-work-time">{duration(turn.ms)}</span>}
        {running && <LoaderCircle size={13} className="spin" aria-hidden="true" />}
        <span className="chat-work-rule" aria-hidden="true" />
      </button>
      {open ? <div className="chat-work-body">{children}</div> : running && tail && <div className="chat-work-tail">{tail}</div>}
    </section>
  );
}

/**
 * 一串条目：assistant 回复拆成文字、思考、工具调用，连续的同类工具调用合成一组（主对话和子代理共用）。
 * limit：只画最近的这么多行，前面放“显示更早的 N 步”（每点一次多画一些）。
 * trace：每段回复的处理过程收进 WorkTrace（只有主对话；子代理的步骤本来就是看过程的）；attention：在等你确认。
 */
const Rows = memo(function Rows({ id, scope = '', items, live, limit = 0, trace = false, attention = false, reply = null, openReference = null }) {
  const { t } = useT();
  const { links, fileUrl, paths, cwd } = useContext(ArtifactCtx);
  const results = useMemo(() => resultsById(items), [items]);
  const all = useMemo(() => chatRows(items, toolUseIds(items)), [items]);
  const [max, setMax] = useState(limit);
  const hidden = max ? Math.max(0, all.length - max) : 0;
  const rows = hidden ? all.slice(hidden) : all;
  const more = hidden > 0 && (
    <button key="more" type="button" className="chat-more" onClick={() => setMax((x) => x + limit * 4)}>
      {t('chat.sub_earlier', { count: hidden })}
    </button>
  );
  const parts = useMemo(() => (trace ? workParts(rows, live) : null), [trace, rows, live]);
  // 上下文视图：主对话每一行前面放一个隐藏的标记（不包一层，免得 `.chat-items > .md` 这类样式失效），环和对话靠它对上
  const [reactor] = useReactor();
  const mark = reactor && trace;
  const traced = new Set();
  const show = (r, n) => {
    const el = render(r, n);
    if (!mark || !el) return el;
    return (
      <Fragment key={r.key}>
        <span className="chat-rk" data-rk={r.key} hidden />
        {el}
      </Fragment>
    );
  };
  const render = (r, n) => {
    switch (r.k) {
      case 'text': {
        // 一段回复的最后一段文字（后面是用户消息、提示或者没有了）：下面放复制按钮，复制这段回复的全部文字
        const next = rows[n + 1];
        if (live && !next) return <AssistantMarkdown key={r.key} showSourceWhileLoading streaming text={r.block.text} links={links} fileUrl={fileUrl} paths={paths} cwd={cwd} />;
        if (next && next.k !== 'item') {
          return (
            <TranslatedBlock
              key={r.key}
              itemKey={r.key}
              field="text"
              blockType="assistant_text"
              text={r.block.text}
              domain="Claude assistant reply"
              renderContent={(txt) => <AssistantMarkdown showSourceWhileLoading text={txt} links={links} fileUrl={fileUrl} paths={paths} cwd={cwd} />}
            />
          );
        }
        let from = n;
        while (from > 0 && rows[from - 1].k !== 'item') from--;
        const blocks = rows.slice(from, n + 1).filter(x => x.k === 'text').map(x => ({ ...x.block, id: x.key }));
        // 这一轮用了多久跟在复制按钮后面（不再单独占一行）
        // 有处理过程的：用时已经在处理过程的标题上
        const turn = next?.item?.k === 'turn' && !traced.has(n + 1) ? next.item : null;
        return <ReplyEnd sourceItem={items[r.source]} key={r.key} itemKey={r.key} reply={reply?.(items[r.source], r.source)} text={r.block.text} blocks={blocks} turn={turn} model={r.model} ts={r.ts || turn?.ts || null} />;
      }
      case 'thinking':
        return <Thinking key={r.key} id={id} scope={scope} itemKey={r.key} text={r.block.text} streaming={live && !rows[n + 1]} />;
      case 'tool':
        return <ToolCard key={r.key} id={id} block={r.block} result={results.get(r.block.id)} live={live} />;
      case 'group':
        return <ToolGroup key={r.key} id={id} row={r} results={results} live={live} />;
      case 'memory':
        return <MemoryLine key={r.key} id={id} block={r.block} result={results.get(r.block.id)} live={live} />;
      case 'unknown':
        return (
          <p key={r.key} className="chat-note">
            {t('chat.unknown_block', { type: r.block.raw_type })}
          </p>
        );
      default:
        // 跟在回复后面的用时已经画在回复的结尾，跟在处理过程后面的画在处理过程的标题上
        if (r.item.k === 'turn' && (rows[n - 1]?.k === 'text' || traced.has(n))) return null;
        if (r.item.k === 'reply_message') {
          const m = r.item;
          const quote = <button type="button" className="asst-message-reference" onClick={(e) => openReference?.(e, m)} title={t('asst.reply.original')}>
            <CornerDownRight size={13} aria-hidden="true" /><span className="asst-message-reference-text">{m.anchor.preview || t('asst.reply.original')}</span>
          </button>;
          return m.role === 'user'
            ? <div className="asst-projected-user" key={r.key}>{quote}<UserItem id={id} item={m} /></div>
            : <div className="asst-projected-assistant" key={r.key}>{quote}<ReplyEnd text={m.text} ts={m.ts} /></div>;
        }
        return <Item key={r.key} id={id} item={r.item} editable={trace} reply={r.item.k === 'user' && reply?.(r.item, r.source)} />;
    }
  };
  if (!parts) return [more, ...rows.map(show)];
  // 处理过程后面紧跟的用时（回复的结尾、单独的那行）不再画
  for (const p of parts) {
    if (p.k !== 'work' || !p.turn) continue;
    let i = p.rows.at(-1) + 1;
    while (rows[i]?.k === 'text') i++;
    traced.add(i);
  }
  return [
    more,
    ...parts.map((p) =>
      p.k === 'row' ? (
        show(rows[p.n], p.n)
      ) : (
        <WorkTrace key={p.key} id={mark ? id : null} keys={mark ? p.rows.map((n) => rows[n].key) : null} part={p} attention={attention && p.running} tail={show(rows[p.rows.at(-1)], p.rows.at(-1))}>
          {p.rows.map((n) => show(rows[n], n))}
        </WorkTrace>
      ),
    ),
  ];
});

/** 一段回复的最后一段文字，下面是复制和用时；手机上长按就是系统自己的选字（拖手柄），选好了底部出操作条（SelectionActions） */
const ReplyEnd = memo(function ReplyEnd({ sourceItem, itemKey, text, blocks, turn, ts, reply, model }) {
  const { t } = useT();
  const { links, fileUrl, paths, cwd } = useContext(ArtifactCtx);
  const branch = useContext(BranchContext);
  const fallback = visibleAssistantText(text, t);
  const message = useMessageCopy(blocks && { k: 'assistant', blocks }, fallback);
  // 电脑上右键：复制整段回复 / 引用
  const rc = useContextMenu(() => [
    { icon: Copy, label: t('chat.copy_all'), onClick: message.copy },
    branch && sourceItem?.key && { icon: GitFork, label: t('chat.branch'), onClick: () => branch(sourceItem) },
  ]);
  const tsText = chatTime(ts);
  return (
    <div className="chat-reply-end" {...rc.bind}>
      {rc.menu}
      {itemKey ? (
        <TranslatedBlock
          itemKey={itemKey}
          field="text"
          blockType="assistant_text"
          text={text}
          domain="Claude assistant reply"
          renderContent={(txt) => <AssistantMarkdown showSourceWhileLoading text={txt} links={links} fileUrl={fileUrl} paths={paths} cwd={cwd} />}
        />
      ) : (
        <AssistantMarkdown showSourceWhileLoading text={text} links={links} fileUrl={fileUrl} paths={paths} cwd={cwd} />
      )}
      <div className="chat-reply-foot">
        {reply}
        {tsText && (
          <time className="chat-msg-time" dateTime={ts} title={formatTime(ts, { seconds: true })}>
            {tsText}
          </time>
        )}
        {model && <span className="chat-reply-model" title={t('chat.reply_model', { model })}>{model}</span>}
        <div className="chat-reply-acts">
          {message.button}
          <BranchButton item={sourceItem} />
          {message.dialog}
          {turn && <span className="chat-turn">{t('chat.turn', { s: Math.max(1, Math.round(turn.ms / 1000)) })}</span>}
        </div>
      </div>
    </div>
  );
});

/** 用户消息：电脑上悬停出现复制、填回输入框；手机上长按弹出菜单 */
/** 你发的话超过这么多字或这么多行就先收起 */
/** 用户消息正文：`> ` 开头的引用（划词评论）画成引用块，末尾的附件行收成文件卡片（docs/CHAT_UX_2026-11-06.md） */
function UserText({ id, text }) {
  const { catalog } = useContext(AgentCtx);
  const { open: openFile } = useContext(PreviewCtx);
  const { parts, files } = useMemo(() => parseUserText(text), [text]);
  if (!files.length && !parts.some((p) => p.k === 'quote')) return <SkillText text={text} catalog={catalog} />;
  return (
    <>
      {parts.map((p, n) =>
        p.k === 'quote' ? (
          // eslint-disable-next-line react/no-array-index-key -- 段落没有别的标识
          <span key={n} className="chat-bubble-quote">{p.text}</span>
        ) : (
          // eslint-disable-next-line react/no-array-index-key
          <span key={n} className="chat-bubble-text"><SkillText text={p.text} catalog={catalog} /></span>
        ),
      )}
      {files.length > 0 && (
        <span className="chat-bubble-files">
          {files.map((f) => (
            <button key={f} type="button" className="chat-bubble-file" onClick={() => openFile?.({ ep: fileEndpoints(id), path: f })} title={f} disabled={!openFile || !id}>
              <FileText size={14} aria-hidden="true" />
              <span className="ellipsis">{attachName(f)}</span>
            </button>
          ))}
        </span>
      )}
    </>
  );
}

const LONG_CHARS = 800;
const LONG_LINES = 12;

// 助理（docs/ASSISTANT.md）：看看把派出去的会话的消息（做完、在问、排队的开了、去向改了）按这个格式送进助理的对话
const EVENT_OPEN = '<looklook-event';
const EVENT_ICON = {
  turn_end: CircleCheck,
  question: MessageCircleQuestion,
  started: Play,
  start_failed: TriangleAlert,
  rerouted: ArrowRightLeft,
  handoff: ArrowRightLeft,
  wait: Hourglass,
  wait_overdue: Hourglass,
  note: Info,
  waiting_approval: Hand,
  stalled: TriangleAlert,
};

export const isAssistantEvent = (text) => typeof text === 'string' && text.startsWith(EVENT_OPEN);

// 开头的标签能认出来就行（排队区拿到的可能被截断、没有收尾标签）
export function parseAssistantEvent(text) {
  const m = text.match(/^<looklook-event\s([^>]*)>\n?([\s\S]*)$/);
  if (!m) return null;
  const attrs = {};
  for (const [, k, v] of m[1].matchAll(/(\w+)="([^"]*)"/g)) attrs[k] = v;
  if (!attrs.type) return null;
  return { ...attrs, body: m[2].replace(/\n?<\/looklook-event>\s*$/, '') };
}

/** `compact`：排队区里只画一行（图标 + 什么事 + 哪个会话），不能展开正文 */
export function AssistantEvent({ text, compact = false }) {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const { links, fileUrl, paths, cwd } = useContext(ArtifactCtx);
  const openSession = useOpenSession(navigate);
  const [open, setOpen] = useState(false);
  const ev = parseAssistantEvent(text);
  const parsed = useMemo(() => (ev && !compact ? parseAssistantEventBody(ev.body) : null), [compact, ev?.body]);
  if (!ev) return compact ? <span className="chat-aevt-raw">{t('asst.evt.unknown')}</span> : <p className="chat-event">{text.slice(0, 200)}</p>;
  const Icon = ev.kind === 'errand' && ev.type === 'turn_end' ? Search : (EVENT_ICON[ev.type] ?? Info);
  const kind = ev.type === 'turn_end' ? `turn_end_${ev.outcome === 'failed' || ev.outcome === 'interrupted' ? ev.outcome : 'done'}` : ev.type;
  const hasGit = Boolean(parsed && (parsed.branch || parsed.commits.length > 0 || parsed.uncommitted.length > 0));
  return (
    <div className={`chat-aevt${compact ? ' is-compact' : ''}`} data-kind={kind}>
      <div className="chat-aevt-line">
        <Icon size={14} aria-hidden="true" />
        {ev.kind === 'errand' && <span className="asst-chip-tag">{t('asst.errand')}</span>}
        <span className="chat-aevt-text">
          {t(`asst.evt.${kind}`, { defaultValue: ev.type })}{' '}
          {ev.session ? (
            <button type="button" className="link-btn asst-link" onClick={() => openSession(ev.session)}>
              {ev.title || ev.session}
            </button>
          ) : (
            <strong>{ev.title}</strong>
          )}
        </span>
        {ev.body && !compact && (
          <button type="button" className="chat-aevt-more" onClick={() => setOpen(!open)} aria-expanded={open} aria-label={t(open ? 'asst.evt.hide' : 'asst.evt.show')} title={t(open ? 'asst.evt.hide' : 'asst.evt.show')}>
            {open ? <ChevronUp size={14} aria-hidden="true" /> : <ChevronDown size={14} aria-hidden="true" />}
          </button>
        )}
      </div>
      {!compact && hasGit && (
        <div className="chat-aevt-facts">
          {parsed.branch && (
            <span className="chat-aevt-pill">
              <GitBranch size={11} aria-hidden="true" />
              {parsed.branch}
            </span>
          )}
          {parsed.commits.length > 0 && (
            <span className="chat-aevt-pill is-ok">
              +{parsed.commits.length} {t('asst.evt.commits')}
            </span>
          )}
          {parsed.uncommitted.length > 0 && (
            <span className="chat-aevt-pill is-warn">
              <FileDiff size={11} aria-hidden="true" />
              {t('asst.evt.uncommitted', { count: parsed.uncommitted.length })}
            </span>
          )}
        </div>
      )}
      {open && parsed && (
        <div className="chat-aevt-detail">
          {parsed.summary && (
            <div className="chat-aevt-md">
              <Markdown text={parsed.summary} links={links} fileUrl={fileUrl} paths={paths} cwd={cwd} />
            </div>
          )}
          {parsed.gitRaw && <pre className="chat-aevt-body">{parsed.gitRaw}</pre>}
          {ev.session && (
            <div className="chat-aevt-acts">
              <button type="button" className="btn btn-plain btn-sm" onClick={() => openSession(ev.session)}>
                <ExternalLink size={12} aria-hidden="true" />
                {t('asst.evt.open_session')}
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

/** 助理派来的会话（在会话页打开时）：一条窄条写着为什么派到这里，能回到助理。在助理页里打开的不显示（本来就在旁边） */
function FromAssistant({ id }) {
  const { t } = useTranslation();
  const { navigate } = useRouter();
  const asstDev = useAssistantDevice();
  const inAssistant = useContext(AssistantOpen);
  const [d, setD] = useState(null);
  const [hide, setHide] = useState(false);
  useEffect(() => {
    if (inAssistant) return undefined;
    let live = true;
    setD(null);
    deviceApi(terminalDevice(id))
      .get(`/assistant/of/${id}`)
      .then((r) => live && setD(r), () => {});
    return () => {
      live = false;
    };
  }, [id, inAssistant]);
  if (inAssistant || !d || hide) return null;
  const backToAssistant = () => {
    const dev = terminalDevice(id);
    if (dev) asstDev.select(dev);
    navigate('/assistant');
  };
  return (
    <div className="chat-from-asst" role="note">
      <Sparkles size={14} aria-hidden="true" />
      <span className="chat-from-asst-text">
        {t(d.errand ? 'asst.from_errand' : 'asst.from')}
        {d.reason && <span className="muted"> · {d.reason}</span>}
      </span>
      <button type="button" className="btn btn-plain btn-sm" onClick={backToAssistant}>
        {t('asst.back')}
      </button>
      <button type="button" className="btn btn-plain btn-icon btn-sm" onClick={() => setHide(true)} aria-label={t('action.close')}>
        <X size={14} aria-hidden="true" />
      </button>
    </div>
  );
}

function UserItem({ id, item, thumbs, editable = false, reply }) {
  const { t } = useT();
  const edit = useContext(EditCtx);
  const tr = useTranslator();
  const [sheet, setSheet] = useState(false);
  const [editing, setEditing] = useState(false);
  const trInput = tr?.enabled ? tr.lookupInputOriginal(item.text, item.uuid || item.key) : null;
  const displayRaw = trInput?.orig_text || item.text;
  const text = displayRaw.trim();
  const press = useLongPress(() => text && !editing && setSheet(true));
  const copySource = visibleUserText(displayRaw);
  const branch = useContext(BranchContext);
  const message = useMessageCopy(item, copySource);
  const rc = useContextMenu(() => text && !editing && [
    { icon: Copy, label: t('chat.copy_all'), onClick: message.copy },
    branch && item?.key && { icon: GitFork, label: t('chat.branch'), onClick: () => branch(item) },
    canEdit && !edit?.off && { icon: PencilLine, label: t('chat.edit_resend'), onClick: () => setEditing(true) },
    { icon: CornerDownLeft, label: t('chat.fill_back'), onClick: () => fillInput(id, text) },
  ]);
  // 很长的（贴进来的日志、文档）先收起，只露开头几行，点了再展开
  const long = text.length > LONG_CHARS || text.split('\n').length > LONG_LINES;
  const [expanded, setExpanded] = useState(false);
  const canEdit = editable && !!edit;
  const startEdit = canEdit ? () => setEditing(true) : null;
  return (
    <div className="chat-user" data-mid={item.mid ? '' : undefined} data-key={item.key} data-editing={editing ? '' : undefined}>
      {/* Claude 在忙时发的：这一步做完就并进了这一轮 */}
      {item.mid && (
        <span className="chat-mid-tag">
          <CornerDownRight size={12} aria-hidden="true" />
          {t('chat.mid_tag')}
        </span>
      )}
      {/* 图片小图：从记录里取（Claude 的 transcript、Codex 的 rollout 里都有图片本身） */}
      {thumbs && <UserImages id={id} itemKey={item.key} n={item.images} />}
      {editing ? (
        <EditUser id={id} item={item} text={displayRaw} onDone={() => setEditing(false)} />
      ) : (
        <>
          {(text || (item.images > 0 && !thumbs)) && (
            <div className="chat-bubble" data-clip={long && !expanded ? '' : undefined} {...press} {...rc.bind}>
              <UserText id={id} text={displayRaw} />
              {item.images > 0 && !thumbs && <span className="chat-note">{t('chat.images', { n: item.images })}</span>}
              {trInput && trInput.sent_text !== trInput.orig_text && (
                <SentTranslation trInput={trInput} displayMode={tr?.displayMode} />
              )}
            </div>
          )}
          {long && (
            <button type="button" className="chat-more chat-user-more" onClick={() => setExpanded(!expanded)} aria-expanded={expanded}>
              {expanded ? <ChevronUp size={14} aria-hidden="true" /> : <ChevronDown size={14} aria-hidden="true" />}
              {expanded ? t('chat.user_collapse') : t('chat.user_expand', { n: text.length.toLocaleString() })}
            </button>
          )}
          {(() => {
            const tsText = chatTime(item.ts);
            const hasActs = text || canEdit;
            if (!hasActs && !tsText && !reply) return null;
            return (
              <div className="chat-user-foot">
                {reply}
                {hasActs && <UserActs id={id} text={text} copyButton={<>{message.button}<BranchButton item={item}/></>} onEdit={startEdit} editOff={edit?.off} />}
                {tsText && (
                  <time className="chat-msg-time" dateTime={item.ts} title={formatTime(item.ts, { seconds: true })}>
                    {tsText}
                  </time>
                )}
              </div>
            );
          })()}
        </>
      )}
      {rc.menu}
      {message.dialog}
      {sheet && <MessageSheet onBranch={branch && (()=>branch(item))} text={copySource} onCopy={message.hasChoice ? message.copy : null} onFill={() => fillInput(id, text)} onEdit={edit?.off ? null : startEdit} onClose={() => setSheet(false)} />}
    </div>
  );
}

/**
 * 编辑重发：就地改这句话，发出后丢掉它和之后的对话、从这里重新来（文件改动不撤回）。
 * 跟输入框一样：电脑上 Enter 发送、Shift+Enter 换行（Ctrl/⌘+Enter 也能发），手机上 Enter 换行、点按钮发；Esc 取消。
 * 这一轮还在跑也能改：先停下这一轮再重发。原来带图片的可以选要不要一起再发。
 */
function EditUser({ id, item, text, onDone }) {
  const { t } = useT();
  const toast = useToast();
  const edit = useContext(EditCtx);
  const { sessionId } = useContext(AgentCtx);
  const [draft, setDraft] = useState(text);
  const [keep, setKeep] = useState(true);
  const [saving, setSaving] = useState(false);
  const [trFail, setTrFail] = useState(null);
  const area = useRef(null);
  useEffect(() => {
    const el = area.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, []);
  // 跟着内容长高（最多半屏，再多就滚动）
  useLayoutEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight + 2, Math.round(window.innerHeight * 0.5))}px`;
  }, [draft]);
  const images = keep ? item.images : 0;
  const empty = !draft.trim() && !images;
  const send = async (bypassTranslation = false) => {
    if (empty || saving || edit?.off) return;
    setSaving(true);
    setTrFail(null);
    try {
      await edit.run(
        item.key,
        draft.trimEnd(),
        images > 0,
        Array.from({ length: images }, (_, i) => userImageUrl(id, item.key, i, sessionId)),
        bypassTranslation,
      );
      onDone();
    } catch (e) {
      if (e?.code === 'TRANSLATOR_FAILED') {
        setTrFail(e?.params?.detail || e?.message || 'failed');
      } else {
        toast(errorText(t, e), 'error');
      }
      setSaving(false);
    }
  };
  const onKey = (e) => {
    if (imeComposing(e)) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onDone();
    } else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey || (!e.shiftKey && !e.altKey && !isTouch()))) {
      e.preventDefault();
      send();
    }
  };
  return (
    <div className="chat-edit">
      <textarea
        ref={area}
        className="chat-edit-text"
        value={draft}
        onChange={(e) => {
          setDraft(e.target.value);
          if (trFail) setTrFail(null);
        }}
        onKeyDown={onKey}
        aria-label={t('chat.edit_label')}
        disabled={saving}
        rows={2}
      />
      {trFail && (
        <TranslatorFailBar
          error={trFail}
          onRetry={() => send(false)}
          onSendOriginal={() => send(true)}
          onDismiss={() => setTrFail(null)}
        />
      )}
      {item.images > 0 && (
        <label className="chat-edit-keep small">
          <input type="checkbox" checked={keep} onChange={(e) => setKeep(e.target.checked)} disabled={saving} />
          {t('chat.edit_keep_images', { n: item.images })}
        </label>
      )}
      <p className="chat-edit-note">{edit?.running ? t('chat.edit_note_running') : t('chat.edit_note')}</p>
      <div className="chat-edit-acts">
        <button type="button" className="btn btn-ghost" onClick={onDone} disabled={saving}>
          {t('action.cancel')}
        </button>
        <button type="button" className="btn btn-primary" onClick={() => send(false)} disabled={empty || saving || !!edit?.off} title={edit?.off || (isTouch() ? undefined : t('chat.edit_send_key'))}>
          {saving ? t('chat.edit_sending') : t('chat.edit_send')}
        </button>
      </div>
    </div>
  );
}

const thinkingMeta = new Map();
function saveThinkingMeta(key, patch) {
  if (!key) return;
  const cur = thinkingMeta.get(key) || {};
  thinkingMeta.delete(key);
  thinkingMeta.set(key, { ...cur, ...patch });
  if (thinkingMeta.size > 500) thinkingMeta.delete(thinkingMeta.keys().next().value);
}

const Thinking = memo(function Thinking({ id, scope = '', itemKey, text, streaming = false }) {
  const { t } = useT();
  const { sessionId } = useContext(AgentCtx);
  const metaKey = itemKey ? `${id ?? ''}:${sessionId ?? ''}:${scope}:${itemKey}` : null;
  const saved = metaKey ? thinkingMeta.get(metaKey) : null;
  const manualRef = useRef(Boolean(saved?.manual));
  const startRef = useRef(saved?.start || (streaming ? Date.now() : 0));
  const prevStreamingRef = useRef(streaming);
  const [opened, setOpened] = useState(() => (saved?.manual ? Boolean(saved.opened) : streaming));
  const expectedOpenRef = useRef(opened);
  const [secs, setSecs] = useState(() => saved?.secs || 0);
  useEffect(() => {
    if (streaming) {
      if (!startRef.current) {
        startRef.current = Date.now();
        saveThinkingMeta(metaKey, { start: startRef.current });
      }
      if (!manualRef.current) {
        expectedOpenRef.current = true;
        setOpened(true);
      }
      const tick = () => {
        const next = Math.max(1, Math.floor((Date.now() - startRef.current) / 1000));
        setSecs(next);
        saveThinkingMeta(metaKey, { start: startRef.current, secs: next });
      };
      const timer = setInterval(tick, 1000);
      prevStreamingRef.current = true;
      return () => clearInterval(timer);
    }
    if (prevStreamingRef.current && startRef.current) {
      const finalSecs = Math.max(1, Math.floor((Date.now() - startRef.current) / 1000));
      setSecs(finalSecs);
      saveThinkingMeta(metaKey, { start: startRef.current, secs: finalSecs });
      if (!manualRef.current) {
        expectedOpenRef.current = false;
        setOpened(false);
      }
    }
    prevStreamingRef.current = false;
    return undefined;
  }, [metaKey, streaming]);
  // 收起时标题后面跟着第一句，不用点开也知道在想什么
  const first = String(text ?? '').trim().split('\n')[0];
  return (
    <details
      className="chat-thinking"
      data-streaming={streaming ? '' : undefined}
      open={opened}
      onToggle={(e) => {
        const next = e.currentTarget.open;
        if (next === expectedOpenRef.current) return;
        expectedOpenRef.current = next;
        manualRef.current = true;
        saveThinkingMeta(metaKey, { manual: true, opened: next });
        setOpened(next);
      }}
    >
      <summary>
        <Brain size={14} aria-hidden="true" />
        <span className="chat-thinking-label">{t('chat.thinking')}</span>
        {secs > 0 && <span className="chat-thinking-time">{duration(secs * 1000)}</span>}
        <span className="chat-thinking-peek ellipsis">{first}</span>
      </summary>
      {itemKey ? (
        <TranslatedBlock
          itemKey={itemKey}
          field="thinking"
          blockType="thinking_on_expand"
          text={text}
          domain="Claude thinking summary"
          lazy={!opened}
          compact
          renderContent={(txt) => <Pre text={txt} />}
        />
      ) : (
        <Pre text={text} />
      )}
    </details>
  );
});

/** 用户消息里第 i 张图片的地址（`chat/image`：从记录里取出来）；带上会话号避免 Codex 换新会话复用行号 key 时命中旧缓存或沿用旧图状态 */
const userImageUrl = (id, key, i, sessionId = null) => `/instances/${id}/chat/image?key=${encodeURIComponent(key)}&n=${i}${sessionId ? `&s=${encodeURIComponent(sessionId)}` : ''}`;

/** 用户发的图片：气泡上方一排小图，点开看大图 */
function UserImages({ id, itemKey, n }) {
  const { t } = useT();
  const { sessionId } = useContext(AgentCtx);
  const urls = useMemo(() => Array.from({ length: n }, (_, i) => userImageUrl(id, itemKey, i, sessionId)), [id, itemKey, n, sessionId]);
  return (
    <div className="chat-user-imgs">
      {urls.map((url, i) => (
        <UserThumb key={url} url={url} label={t('chat.image_n', { n: i + 1, total: n })} />
      ))}
    </div>
  );
}

function UserThumb({ url, label }) {
  const src = useGenSrc(url);
  const [broken, setBroken] = useState(false);
  return (
    <button type="button" className="chat-user-img" data-chat-image={url} aria-label={label} title={label} disabled={broken}>
      {broken ? <ImageIcon size={18} aria-hidden="true" /> : src ? <img src={src} alt="" loading="lazy" decoding="async" onError={() => setBroken(true)} /> : <LoaderCircle size={16} className="spin" aria-hidden="true" />}
    </button>
  );
}

/** 链接地址 → 预览用的接口和文件路径：`/api/instances/{id}/preview|download?path=`（对话里提到的文件）、
 *  `/api/instances/{id}/chat/artifact?path=`（Codex 产出的文件） */
function previewTarget(href) {
  let u;
  try {
    u = new URL(href, window.location.origin);
  } catch {
    return null;
  }
  if (u.origin !== window.location.origin) return null;
  const m = u.pathname.match(/^\/api\/instances\/([^/]+)\/(preview|download|chat\/artifact)$/);
  const path = u.searchParams.get('path');
  if (!m || !path) return null;
  const id = decodeURIComponent(m[1]);
  // 回复里的 `a.rs:12`、`#L12-L20`：打开后标出那几行
  const line = Number(u.searchParams.get('line')) || 0;
  const focus = line ? { from: line, to: Math.max(line, Number(u.searchParams.get('to')) || line) } : undefined;
  if (m[2] !== 'chat/artifact') return { ep: fileEndpoints(id), path, focus };
  const art = (p, dl) => `/instances/${id}/chat/artifact?path=${encodeURIComponent(p)}${dl ? '&download=1' : ''}`;
  return { ep: { preview: (p) => art(p), download: (p) => art(p, true), plain: plainLinksWork() }, path, artifact: id };
}

/** 路径用的分隔符、文件名（Windows 路径里只有反斜杠） */
const pathSep = (path) => (path.includes('\\') && !path.includes('/') ? '\\' : '/');
const fileName = (path) => path.split(/[\\/]/).pop() || path;

/**
 * 打开页面里的文件预览：`open({ ep, path, focus?, list? })`（focus：标出的行 { from, to }；list：前后翻的那组文件）；
 * `cwd` 是对话所在的目录，补全相对路径；`files`：对话里读过、改过的文件（ChatView 提供）
 */
const PreviewCtx = createContext({ open: null, cwd: null, files: null });

/** 相对路径按对话所在的目录补全 */
function absPath(path, cwd) {
  if (!cwd || /^([\\/]|[A-Za-z]:[\\/]|~)/.test(path)) return path;
  const sep = pathSep(cwd);
  return `${cwd.replace(/[\\/]+$/, '')}${sep}${path.replace(/^\.[\\/]/, '')}`;
}

/** 对话里读过、改过的文件（按最后一次碰到的先后，最近的在后），文件查看器里前后翻用 */
function conversationFiles(items, cwd) {
  const out = new Map();
  for (const it of items) {
    if (it.k !== 'assistant') continue;
    for (const b of it.blocks ?? []) {
      const p = b.t === 'tool_use' && FILE_TOOLS.has(b.name) && (b.input?.file_path ?? b.input?.notebook_path);
      if (!p || typeof p !== 'string') continue;
      const abs = absPath(p, cwd);
      out.delete(abs);
      out.set(abs, true);
    }
  }
  return [...out.keys()];
}
const FILE_TOOLS = new Set(['Read', 'Edit', 'MultiEdit', 'Write', 'NotebookEdit']);

/**
 * 对话里点开的文件：手机上整屏（返回键关）；电脑上停靠在对话右边，可以一边看一边聊，最多开 8 个标签。
 * 电脑上三档大小（docs/FILE_VIEWER_LAYOUT_2026-11-27.md）：停靠（左边能拖宽）/ 放大（对话缩成 360 px 的窄栏）/
 * 全屏（盖住整个页面）；还能在新标签页打开（/view）。Esc 一档一档退：全屏 → 原来那档 → 停靠 → 关掉。
 * 文字带行号，`focus` 那几行标出来并滚过去（读的那段、改的地方）；能复制路径、在“文件”标签里显示；
 * `list`（同一组文件：改动列表，或者对话里读过、改过的文件）里有它时，标题栏和 ← → 前后翻。
 */
function FileViewer({ active, tabs, cur, docked, size, roomy, onSize, dockW, onDockW, onTarget, onPick, onCloseTab, onClose }) {
  const { t } = useT();
  const confirm = useConfirm();
  const { files } = useContext(PreviewCtx);
  const box = useRef(null);
  const tab = tabs.find((x) => x.key === cur) ?? tabs[tabs.length - 1];
  const full = docked && size === 'full';
  const fh = useFullHost(full);
  const prevSize = useRef('dock');
  const setSize = useCallback(
    (next) => {
      if (next === 'full' && size !== 'full') prevSize.current = size;
      onSize(next);
    },
    [size, onSize],
  );
  const toggle = useCallback((which) => setSize(size === which ? (which === 'full' ? prevSize.current : 'dock') : which), [size, setSize]);
  // 换了大小（全屏挪进挪出会丢焦点）：焦点放回查看器，Esc、← → 接着能用
  const sizeSeen = useRef(size);
  useEffect(() => {
    if (sizeSeen.current === size) return;
    sizeSeen.current = size;
    const el = box.current;
    if (docked && el && !el.contains(document.activeElement)) el.focus({ preventScroll: true });
  }, [size, docked]);
  // 返回键关掉文件查看器（docs/REMOTE_UX_2026-11-07.md §7.2）：只有整屏的时候
  useLayer(active && !docked, onClose);
  const dirty = useRef(new Map());
  const { path, ep } = tab.target;
  const list = (tab.target.list ?? files ?? []).includes(path) ? tab.target.list ?? files : null;
  const at = list ? list.indexOf(path) : -1;
  const go = useCallback(
    (d) => {
      const next = list?.[at + d];
      if (next) onTarget({ ep, path: next, list: tab.target.list, diff: tab.target.diff });
    },
    [list, at, ep, tab.target.list, tab.target.diff, onTarget],
  );
  const closeTab = async (key) => {
    if (dirty.current.get(key) && !(await confirm({ title: t('fb.edit_discard_title'), body: t('fb.edit_discard_body'), confirm: t('fb.edit_discard'), danger: true }))) return;
    dirty.current.delete(key);
    onCloseTab(key);
  };
  useEffect(() => {
    const key = (e) => {
      if (e.key === 'Escape') {
        if (e.target.closest?.('.cm-panels, .fv-goto, .menu-pop-list, .modal-backdrop')) return;
        // 焦点在非空的对话输入框里时把 Esc 留给输入框（斜杠/取消）；其他任何地方按 Esc 直接轻收起预览画布
        const inInput = e.target.closest?.('input, textarea, [contenteditable="true"]');
        if (docked && !full && inInput && !box.current?.contains(e.target) && (inInput.value || inInput.textContent)) return;
        e.preventDefault();
        e.stopPropagation();
        // 一档一档退
        if (full) setSize(prevSize.current);
        else if (docked && size === 'wide' && roomy) setSize('dock');
        else onClose();
        return;
      }
      // 停靠时其余快捷键（大小切换、← →）只在焦点在查看器内或全屏时生效
      if (docked && !full && !box.current?.contains(e.target)) return;
      const k = docked && sizeKey(e);
      if (k && (k === 'full' || roomy)) {
        e.preventDefault();
        e.stopPropagation();
        toggle(k);
        return;
      }
      // ← →：前后翻（在输入框里、编辑器里、按着修饰键时不管）
      if ((e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.target.closest?.('input, textarea, .cm-editor')) return;
      if (!list || list.length < 2) return;
      e.preventDefault();
      e.stopPropagation();
      go(e.key === 'ArrowLeft' ? -1 : 1);
    };
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, [onClose, go, list, docked, full, size, roomy, setSize, toggle]);
  const isHtml = /\.html?$/i.test(path);
  const openTab = () => openViewTab({ id: tab.target.artifact ?? ep.id, artifact: Boolean(tab.target.artifact), path, focus: tab.target.focus, diff: tab.target.diff });
  const revealInFiles = () => {
    onClose();
    window.dispatchEvent(new CustomEvent(`ll-files-reveal:${ep.id}`, { detail: { path } }));
  };
  const extra = (
    <>
      {list && list.length > 1 && (
        <span className="chat-fv-nav">
          <button type="button" className="btn btn-plain btn-icon" onClick={() => go(-1)} disabled={at <= 0} aria-label={t('chat.file_prev')} title={`${t('chat.file_prev')} (←)`}>
            <ChevronLeft size={16} />
          </button>
          <span className="chat-note">
            {at + 1}/{list.length}
          </span>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => go(1)} disabled={at >= list.length - 1} aria-label={t('chat.file_next')} title={`${t('chat.file_next')} (→)`}>
            <ChevronRight size={16} />
          </button>
        </span>
      )}
      {ep.id && (
        // 会话的“文件”标签里打开它所在的文件夹并预览（TerminalView 的 useSideTabs）
        <button
          type="button"
          className="btn btn-plain btn-icon fv-opt"
          onClick={revealInFiles}
          aria-label={t('chat.reveal_file')}
          title={t('chat.reveal_file')}
        >
          <FolderSearch size={16} />
        </button>
      )}
      {docked && (
        <SizeButtons
          wide={size === 'wide'}
          onWide={roomy ? () => toggle('wide') : undefined}
          full={full}
          onFull={() => toggle('full')}
          onNewTab={isHtml ? undefined : openTab}
        />
      )}
    </>
  );
  const extraMenu = [
    { icon: Copy, label: t('chat.copy_path'), onClick: () => copyText(path).then((ok) => !ok && showManualCopy(path)) },
    ep.id && { icon: FolderSearch, label: t('chat.reveal_file'), onClick: revealInFiles },
    docked && { icon: ExternalLink, label: t('fv.new_tab'), onClick: openTab },
  ].filter(Boolean);
  const strip = tabs.length > 1 && (
    <div className="fv-tabs" role="tablist">
      {tabs.map((x) => (
        <span key={x.key} className="fv-tab" role="tab" aria-selected={x.key === tab.key} title={x.target.path}>
          <button type="button" className="fv-tab-name ellipsis" onClick={() => onPick(x.key)}>
            {fileName(x.target.path)}
          </button>
          <button type="button" className="fv-tab-x" onClick={() => closeTab(x.key)} aria-label={t('action.close')}>
            <X size={12} />
          </button>
        </span>
      ))}
    </div>
  );
  // 每个标签的预览都留着（编辑到一半切走再切回来还在），看不见的不动
  const body = (
    <div
      className={docked ? `chat-file-dock ${full ? 'chat-file-full' : ''}` : 'chat-fv-modal'}
      ref={box}
      role={docked ? (full ? 'dialog' : 'complementary') : undefined}
      aria-modal={full || undefined}
      aria-label={fileName(path)}
      tabIndex={docked ? -1 : undefined}
      style={docked && size === 'dock' && dockW ? { '--fv-w': `${dockW}px` } : undefined}
    >
      {docked && size === 'dock' && <DockResizer box={box} width={dockW} onWidth={onDockW} onWide={() => setSize('wide')} />}
      {strip}
      {tabs.map((x) => {
        const on = x.key === tab.key;
        return (
          <div key={x.key} className="chat-fv-pane" hidden={!on}>
            <FilePreview
              key={x.gen}
              ep={x.target.ep}
              device={terminalDevice(x.target.artifact ?? x.target.ep.id)}
              entry={{ name: fileName(x.target.path), path: x.target.path }}
              sep={pathSep(x.target.path)}
              onClose={() => (tabs.length > 1 ? closeTab(x.key) : onClose())}
              focus={x.target.focus}
              extra={on ? extra : null}
              extraMenu={on ? extraMenu : null}
              edit={x.target.edit}
              diff={x.target.diff}
              active={on && active}
              onDirty={(d) => dirty.current.set(x.key, d)}
            />
          </div>
        );
      })}
    </div>
  );
  if (docked)
    return (
      <>
        {fh.slot}
        {fh.portal(body)}
      </>
    );
  return createPortal(
    <div className="chat-file-viewer" role="dialog" aria-modal="true" aria-label={fileName(path)} onClick={(e) => e.target === e.currentTarget && onClose()}>
      {body}
    </div>,
    document.body,
  );
}

/** 电脑上够宽（停靠查看器旁边还放得下对话）：优先按 .chat-view 实际宽度判断（>= 860px），避免侧栏展开或嵌入助理页时误判 */
function useRoomy(hostRef) {
  const [ok, setOk] = useState(() => !touchUiDevice && (typeof window === 'undefined' || window.innerWidth >= 1000));
  useEffect(() => {
    if (touchUiDevice) return undefined;
    const el = hostRef?.current;
    if (el && typeof ResizeObserver !== 'undefined') {
      const sync = () => setOk(el.getBoundingClientRect().width >= 860);
      sync();
      const ro = new ResizeObserver(sync);
      ro.observe(el);
      return () => ro.disconnect();
    }
    const m = window.matchMedia?.('(min-width: 1000px)');
    if (!m) return undefined;
    const on = () => setOk(m.matches);
    on();
    m.addEventListener('change', on);
    return () => m.removeEventListener('change', on);
  }, [hostRef]);
  return ok;
}
const touchUiDevice = typeof window !== 'undefined' && Boolean(window.matchMedia?.('(hover: none) and (pointer: coarse)').matches);
const TABS_MAX = 8;
let tabSeq = 0;
const DOCK_W_KEY = 'll-chat-fv-w';
const readDockW = () => {
  try {
    return Number(localStorage.getItem(DOCK_W_KEY)) || null;
  } catch {
    return null;
  }
};

/** 停靠的查看器左边那条分隔线：拖宽、拖窄（记住宽度），双击放大。最窄 360 px，最宽给对话留 360 px（CSS 里再夹一次） */
function DockResizer({ box, width, onWidth, onWide }) {
  const { t } = useT();
  const view = () => box.current?.parentElement?.closest('.chat-view') ?? box.current?.parentElement;
  const clamp = (w) => {
    const total = view()?.getBoundingClientRect().width ?? window.innerWidth;
    return Math.round(Math.min(Math.max(360, w), Math.max(360, total - 360)));
  };
  const start = (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const el = box.current;
    if (!el) return;
    const right = el.getBoundingClientRect().right;
    let last = null;
    const move = (ev) => {
      last = clamp(right - ev.clientX);
      el.style.setProperty('--fv-w', `${last}px`);
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      document.body.classList.remove('fv-resizing');
      if (last) onWidth(last);
    };
    document.body.classList.add('fv-resizing');
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };
  const cur = () => width ?? Math.round(box.current?.getBoundingClientRect().width ?? 480);
  return (
    <div
      className="fv-resize"
      role="separator"
      aria-orientation="vertical"
      aria-label={t('fv.resize')}
      title={t('fv.resize_hint')}
      aria-valuenow={width ?? undefined}
      tabIndex={0}
      onPointerDown={start}
      onDoubleClick={onWide}
      onKeyDown={(e) => {
        if (e.key === 'ArrowLeft') onWidth(clamp(cur() + 32));
        else if (e.key === 'ArrowRight') onWidth(clamp(cur() - 32));
      }}
    />
  );
}

/** 复制文件的完整路径（图标按钮，复制好了打个勾） */
function CopyPath({ path, className = '' }) {
  const { t } = useT();
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return undefined;
    const timer = setTimeout(() => setDone(false), 1500);
    return () => clearTimeout(timer);
  }, [done]);
  const copy = async () => {
    if (await copyText(path)) setDone(true);
    else showManualCopy(path);
  };
  return (
    <button type="button" className={`btn btn-plain btn-icon ${className}`.trim()} onClick={copy} aria-label={t('chat.copy_path')} title={`${t('chat.copy_path')}\n${path}`}>
      {done ? <Check size={16} /> : <Copy size={16} />}
    </button>
  );
}

// 只在点开时按阅读顺序取快照。Markdown 在 React 外生成，按元素定位可区分重复出现的同一张图。
const IMAGE_TRIGGER = 'button[data-chat-image]:enabled, figure[data-chat-image], .md img[src]:not([src="data:,"])';
const IMAGE_GROUP = '.chat-items, .chat-gen, .chat-sidechat-list';

function chatGallery(trigger) {
  const section = trigger.closest(IMAGE_GROUP);
  const group = section ?? trigger.closest('.md');
  const nodes = group ? group.querySelectorAll(`${IMAGE_TRIGGER}, a[href*="/api/instances/"]`) : [trigger];
  const images = [];
  let index = 0;
  for (const node of nodes) {
    if (node !== trigger && (node.closest(IMAGE_GROUP) !== section || node.closest('[hidden], details:not([open])'))) continue;
    let image;
    if (node.matches('a')) {
      // 图片外层的链接不再占一张。
      if (node !== trigger && (node.hasAttribute('download') || node.querySelector('img'))) continue;
      const target = previewTarget(node.getAttribute('href'));
      if (!target || !VIEW_IMAGE.test(target.path)) continue;
      image = { url: target.ep.download(target.path), name: fileName(target.path) };
    } else if (node.matches('img')) {
      const src = node.getAttribute('data-api-src') || node.getAttribute('src');
      image = { url: src.startsWith('/api/') ? src.slice(4) : src, name: node.alt || undefined };
    } else {
      image = { url: node.dataset.chatImage, name: node.dataset.name };
    }
    if (node === trigger) index = images.length;
    images.push(image);
  }
  return { images, index };
}

/** 对话里点到的这台电脑上的文件：在页面里预览（和“文件”页同一个预览），不用跳到新标签页或者直接下载。
 *  按着 Ctrl / ⌘ / Shift 点、或者中键点，照旧按链接本来的方式打开 */
function usePreviewLinks(hostRef, active) {
  const [tabs, setTabs] = useState([]);
  const [cur, setCur] = useState(null);
  const [gallery, setGallery] = useState(null);
  // 电脑上总是停靠（容器不够宽时按放大排）；手机上整屏
  const docked = !touchUiDevice;
  const roomy = useRoomy(hostRef);
  const [size0, setSize] = useState('dock');
  const size = size0 === 'dock' && !roomy ? 'wide' : size0;
  const [dockW, setDockW0] = useState(readDockW);
  const setDockW = useCallback((w) => {
    setDockW0(w);
    try {
      localStorage.setItem(DOCK_W_KEY, String(w));
    } catch {}
  }, []);
  // 打开一个文件：已经开着就切过去（要标的行变了就重新打开那个标签），没开就加一个标签（电脑上最多 8 个，手机上只有一个）
  const open = useCallback(
    (target) => {
      setTabs((list) => {
        const hit = list.find((x) => x.target.path === target.path);
        if (hit) {
          setCur(hit.key);
          const same = (hit.target.focus?.from ?? 0) === (target.focus?.from ?? 0) && Boolean(hit.target.diff) === Boolean(target.diff);
          return list.map((x) => (x.key === hit.key ? { ...x, target, gen: same ? x.gen : tabSeq++ } : x));
        }
        const tab = { key: `t${tabSeq++}`, gen: tabSeq++, target };
        setCur(tab.key);
        const max = docked ? TABS_MAX : 1;
        return [...list, tab].slice(-max);
      });
    },
    [docked],
  );
  // 前后翻：换掉当前标签里的文件
  const onTarget = useCallback(
    (target) =>
      setTabs((list) => {
        const i = list.findIndex((x) => x.key === cur);
        if (i < 0) return list;
        const next = [...list];
        next[i] = { ...next[i], target, gen: tabSeq++ };
        return next;
      }),
    [cur],
  );
  // 电脑上 Ctrl / ⌘ 点、中键点：在新标签页的查看页（/view）打开，不是打开裸文件
  const newTab = useCallback((e) => {
    if (!sizeable || e.defaultPrevented || e.shiftKey || e.altKey) return false;
    if (!(e.button === 1 || (e.button === 0 && (e.metaKey || e.ctrlKey)))) return false;
    const a = e.target.closest?.('a[href]');
    const tgt = a && previewTarget(a.getAttribute('href'));
    if (!tgt) return false;
    e.preventDefault();
    openViewTab({ id: tgt.artifact ?? tgt.ep.id, artifact: Boolean(tgt.artifact), path: tgt.path, focus: tgt.focus });
    return true;
  }, []);
  const onAuxClick = useCallback((e) => void newTab(e), [newTab]);
  const onClick = useCallback(
    (e) => {
      if (newTab(e)) return;
      if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      // 停靠的查看器里的点击不管（预览里的 Markdown 有自己的链接）
      if (e.target.closest?.('.chat-file-dock')) return;
      const trigger = e.target.closest?.(IMAGE_TRIGGER);
      if (trigger && (!trigger.matches('figure') || e.target.closest('button'))) {
        e.preventDefault();
        setGallery(chatGallery(trigger));
        return;
      }
      const a = e.target.closest?.('a[href]');
      if (!a) return;
      const tgt = previewTarget(a.getAttribute('href'));
      if (!tgt) return;
      e.preventDefault();
      if (VIEW_IMAGE.test(tgt.path)) setGallery(chatGallery(a));
      else open(tgt);
    },
    [open, newTab],
  );
  const close = useCallback(() => {
    setTabs([]);
    setCur(null);
    // 下次打开从停靠开始（全屏 / 放大是这一次看的时候选的）
    setSize('dock');
  }, []);
  const closeTab = useCallback((key) => {
    setTabs((list) => {
      const next = list.filter((x) => x.key !== key);
      setCur((c) => (c === key ? next[next.length - 1]?.key ?? null : c));
      return next;
    });
  }, []);
  const closeImage = useCallback(() => setGallery(null), []);
  const shown = tabs.length > 0 && (
    <FileViewer active={active} tabs={tabs} cur={cur} docked={docked} size={size} roomy={roomy} onSize={setSize} dockW={dockW} onDockW={setDockW} onTarget={onTarget} onPick={setCur} onCloseTab={closeTab} onClose={close} />
  );
  const viewer = (
    <>
      {!docked && shown}
      {active && gallery && <ImageViewer {...gallery} onClose={closeImage} />}
    </>
  );
  // 查看器开着时对话怎么排：放大 = 对话缩成窄栏（chat-view 的 data-fv）
  return { onClick, onAuxClick, open, viewer, dock: docked ? shown : null, size: docked && tabs.length > 0 ? size : null };
}
const VIEW_IMAGE = /\.(png|jpe?g|gif|webp|bmp|ico|avif)$/i;

/** 不是 assistant 回复的条目（用户消息、单独的工具结果、分隔线、提示……） */
function Item({ id, item, editable = false, reply }) {
  const { t } = useT();
  const { id: agent, caps } = useContext(AgentCtx);
  // 老版本的 Codex 端取不出图片（不带 caps.user_images）：照旧只写几张
  const thumbs = item.images > 0 && (agent === 'claude' || caps?.user_images === true);
  switch (item.k) {
    case 'user':
      // 助理收到的通知（看看代码送进去的，不是用户说的）：画成一张小卡片
      if (isAssistantEvent(item.text)) return <AssistantEvent text={item.text} />;
      return <UserItem id={id} item={item} thumbs={thumbs} reply={reply} editable={editable && caps?.edit === true && !item.mid && !item.truncated} />;
    case 'task':
      return (
        <div className="chat-event" title={item.summary}>
          <Layers size={13} aria-hidden="true" />
          <TranslatedBlock
            itemKey={item.key}
            field="task_summary"
            blockType="summary_and_notices"
            text={item.summary}
            domain="background task summary"
            compact
            renderContent={(txt) => (
              <span className="ellipsis">
                {t(`chat.task_${['completed', 'failed', 'killed'].includes(item.status) ? item.status : 'other'}`, { status: item.status })} · {txt}
              </span>
            )}
          />
        </div>
      );
    case 'tool_result':
      // 对应的工具调用不在已加载的范围里：单独显示
      return (
        <div className="chat-tool" data-state={item.is_error ? 'err' : 'ok'}>
          <div className="chat-tool-body">
            <ResultText id={id} result={item} />
          </div>
        </div>
      );
    case 'interrupt':
      return <p className="chat-event">{t('chat.interrupted')}</p>;
    case 'command':
      return (
        <Copyable text={item.text}>
          <Pre text={item.text} className="chat-command" />
        </Copyable>
      );
    case 'divider':
      return <p className="chat-divider">{t('chat.compacted')}</p>;
    case 'summary':
      return <SummaryDetails item={item} />;
    case 'model_fallback':
      return (
        <div className="chat-fallback" role="status">
          <TriangleAlert size={15} aria-hidden="true" />
          <div>
            {t('chat.model_fallback', { from: item.original_model, to: item.fallback_model })}
            {item.text && <details><summary>{t('chat.fallback_reason')}</summary>{item.text}</details>}
          </div>
        </div>
      );
    case 'info':
      return (
        <div className="chat-event">
          <TranslatedBlock
            itemKey={item.key}
            field="info"
            blockType="summary_and_notices"
            text={item.text}
            domain="system info notice"
            compact
            renderContent={(txt) => <span>{txt}</span>}
          />
        </div>
      );
    case 'agent_dispatch_error':
      return <div className="chat-event chat-warn">{t('chat.codex_dispatch_error', { reason: t(`chat.codex_wait_${item.reason}`) })}</div>;
    case 'error':
      // 这一轮出错结束了（接口报错等），没有回复
      return (
        <div className="chat-event chat-warn chat-turn-error">
          <TranslatedBlock
            itemKey={item.key}
            field="error"
            blockType="summary_and_notices"
            text={item.text}
            domain="assistant error notice"
            compact
            renderContent={(txt) => <span>{t('chat.turn_error', { reason: txt })}</span>}
          />
        </div>
      );
    case 'turn':
      return <p className="chat-turn">{t('chat.turn', { s: Math.max(1, Math.round(item.ms / 1000)) })}</p>;
    default:
      return null;
  }
}

// ---------------- 划词评论（docs/CHAT_UX_2026-11-06.md §1） ----------------

/** 选区在不在可以评论的地方：对话列表里，不在用户自己的消息、输入框、等你处理的卡片里 */
function quotableRange(root) {
  const sel = document.getSelection();
  if (!sel || sel.isCollapsed || !sel.rangeCount || !root) return null;
  const r = sel.getRangeAt(0);
  const el = (n) => (n?.nodeType === 1 ? n : n?.parentElement);
  const a = el(r.startContainer);
  const b = el(r.endContainer);
  if (!a || !b || !root.contains(a) || !root.contains(b)) return null;
  const skip = '.chat-user, .chat-pending, textarea, input, button, .chat-quote-mark';
  if (a.closest(skip) || b.closest(skip)) return null;
  const text = sel.toString().replace(/\n{3,}/g, '\n\n').trim();
  if (!text) return null;
  const rect = r.getBoundingClientRect();
  if (!rect.width && !rect.height) return null;
  return { text, range: r.cloneRange(), alignment: selectionQuote(a, b, text) };
}

/**
 * 挂到输入框上的划词评论在原文里的位置：一直高亮着（CSS Custom Highlight，不改 DOM），旁边标上和输入框里一样的序号。
 * 输入框（Composer）改了列表就 `setQuoteMarks`，对话里的 QuoteMarks 和高亮跟着变。
 */
const quoteMarks = new Map(); // 对话 id → [{ key, n, range }]
const liveRange = (r) => r && !r.collapsed && r.startContainer?.isConnected && r.endContainer?.isConnected;
function paintQuotes() {
  const hl = globalThis.CSS?.highlights;
  if (!hl || typeof globalThis.Highlight !== 'function') return;
  const all = [...quoteMarks.values()].flat().map((x) => x.range).filter(liveRange);
  if (all.length) hl.set('ll-quote', new globalThis.Highlight(...all));
  else hl.delete('ll-quote');
}
function setQuoteMarks(id, marks) {
  if (marks.length) quoteMarks.set(id, marks);
  else quoteMarks.delete(id);
  paintQuotes();
  window.dispatchEvent(new CustomEvent(`ll-chat-quote-marks:${id}`));
}
/** 让原文里那段滚到中间（点输入框上方的引用时） */
function revealRange(range, onJump) {
  if (!liveRange(range)) return false;
  onJump?.();
  const el = range.startContainer.nodeType === 1 ? range.startContainer : range.startContainer.parentElement;
  el?.scrollIntoView({ block: 'center', behavior: 'smooth' });
  return true;
}

/** 原文里被评论的那段末尾的小序号（滚动层里绝对定位，跟着内容走）；点它跳到输入框上方对应的那条 */
function QuoteMarks({ id, list, inner }) {
  const { t } = useT();
  const [spots, setSpots] = useState([]);
  useEffect(() => {
    let raf = 0;
    const measure = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        const el = list.current;
        const marks = quoteMarks.get(id) ?? [];
        if (!el || !marks.length) return setSpots([]);
        const box = el.getBoundingClientRect();
        paintQuotes();
        setSpots(
          marks.filter((m) => liveRange(m.range)).map((m) => {
            const rects = m.range.getClientRects();
            const r = rects[rects.length - 1] ?? m.range.getBoundingClientRect();
            return { key: m.key, n: m.n, top: r.top - box.top + el.scrollTop - 9, left: Math.min(r.right - box.left + el.scrollLeft + 2, el.clientWidth - 22) };
          }),
        );
      });
    };
    measure();
    const ro = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null;
    if (inner.current) ro?.observe(inner.current);
    window.addEventListener(`ll-chat-quote-marks:${id}`, measure);
    window.addEventListener('resize', measure);
    return () => {
      cancelAnimationFrame(raf);
      ro?.disconnect();
      window.removeEventListener(`ll-chat-quote-marks:${id}`, measure);
      window.removeEventListener('resize', measure);
    };
  }, [id, list, inner]);
  return spots.map((s) => (
    <button
      key={s.key}
      type="button"
      className="chat-quote-mark"
      style={{ top: s.top, left: s.left }}
      onClick={() => window.dispatchEvent(new CustomEvent(`ll-chat-quote-focus:${id}`, { detail: s.key }))}
      aria-label={t('chat.quote_mark', { n: s.n })}
      title={t('chat.quote_mark', { n: s.n })}
    >
      {s.n}
    </button>
  ));
}

/**
 * 在 AI 的回复里选中文字：选区上方弹一个气泡“评论 / 问这段 / 旁聊 / 复制”，箭头指着选区；上方放不下才放到下方。
 * 手机上：长按用系统的选字（拖手柄改范围），操作条贴在对话区底部（不和系统自己的复制菜单抢位置），按钮大一些。
 * 旁聊：选的这段挂到右边旁聊的输入框上方，在旁边问，不进主对话。
 * 评论：引用挂到输入框上方（可以挂几条，带序号，原文里那段一直高亮），评论就写在那条里，随时改、删；
 * 和下一句一起发出去（Composer 收 `ll-chat-quote:{id}`）。
 */
function SelectionActions({ id, list, disabled }) {
  const { t } = useT();
  const toast = useToast();
  const [sel, setSel] = useState(null);
  const down = useRef(false);
  // 手机上点操作条的按钮，系统会先把选区清掉；刚按过就别跟着把操作条收了
  const pressing = useRef(0);
  const touch = touchUiDevice;
  useEffect(() => {
    const root = list.current;
    if (!root || disabled) return undefined;
    let timer = null;
    const update = () => {
      if (down.current) return;
      const next = quotableRange(list.current);
      if (!next && Date.now() - pressing.current < 800) return;
      setSel(next);
    };
    const later = () => {
      clearTimeout(timer);
      timer = setTimeout(update, touch ? 180 : 0);
    };
    const onDown = () => {
      down.current = true;
    };
    const onUp = () => {
      if (!down.current) return;
      down.current = false;
      later();
    };
    // 双击的最终选区可能晚于 pointerup。捕获释放事件，避免子组件拦截后一直处于拖选状态。
    const finish = () => {
      down.current = false;
      later();
    };
    document.addEventListener('selectionchange', later);
    root.addEventListener('pointerdown', onDown, true);
    root.addEventListener('dblclick', finish, true);
    window.addEventListener('pointerup', onUp, true);
    window.addEventListener('pointercancel', onUp, true);
    window.addEventListener('blur', onUp);
    return () => {
      down.current = false;
      clearTimeout(timer);
      document.removeEventListener('selectionchange', later);
      root.removeEventListener('pointerdown', onDown, true);
      root.removeEventListener('dblclick', finish, true);
      window.removeEventListener('pointerup', onUp, true);
      window.removeEventListener('pointercancel', onUp, true);
      window.removeEventListener('blur', onUp);
    };
  }, [list, disabled, touch]);
  const add = (focus) => {
    window.dispatchEvent(new CustomEvent(`ll-chat-quote:${id}`, { detail: { quote: sel.text, alignment: sel.alignment, note: '', range: sel.range, focus } }));
    document.getSelection()?.removeAllRanges();
    setSel(null);
  };
  const side = () => {
    window.dispatchEvent(new CustomEvent(`ll-side-quote:${id}`, { detail: sel.text }));
    document.getSelection()?.removeAllRanges();
    setSel(null);
  };
  const keep = (e) => e.preventDefault(); // 点按钮时不让选区消失
  const bar = useRef(null);
  const [pos, setPos] = useState(null);
  useLayoutEffect(() => {
    if (!sel) return setPos(null);
    const place = () => {
      const el = bar.current;
      const root = list.current;
      if (!el || !root || !liveRange(sel.range)) return;
      const rects = sel.range.getClientRects();
      const first = rects[0] ?? sel.range.getBoundingClientRect();
      const last = rects[rects.length - 1] ?? first;
      const box = root.getBoundingClientRect();
      const w = el.offsetWidth;
      const h = el.offsetHeight;
      if (touch) {
        // 贴在对话区底部，左右撑满
        setPos({ left: box.left + 8, top: box.bottom - h - 8, width: box.width - 16, dock: true });
        return;
      }
      const gap = 10;
      const vw = document.documentElement.clientWidth;
      const minX = Math.max(8, box.left + 8);
      const maxX = Math.min(vw - 8, box.right - 8);
      const above = first.top - h - gap >= Math.max(8, box.top + 4);
      const anchor = above ? first : last;
      const cx = (anchor.left + anchor.right) / 2;
      const left = Math.max(minX, Math.min(cx - w / 2, maxX - w));
      let top = above ? first.top - h - gap : last.bottom + gap;
      top = Math.max(box.top + 4, Math.min(top, box.bottom - h - 4));
      const arrow = Math.max(14, Math.min(cx - left, w - 14));
      setPos({ left, top, above, arrow });
    };
    place();
    const root = list.current;
    root?.addEventListener('scroll', place, { passive: true });
    window.addEventListener('resize', place);
    return () => {
      root?.removeEventListener('scroll', place);
      window.removeEventListener('resize', place);
    };
  }, [sel, list, touch]);
  if (!sel) return null;
  return (
    <div
      ref={bar}
      className="chat-sel-bar"
      data-side={pos?.dock ? 'dock' : pos?.above === false ? 'below' : 'above'}
      data-touch={touch ? '' : undefined}
      style={pos ? { left: pos.left, top: pos.top, width: pos.width, '--arrow-x': `${pos.arrow}px` } : { visibility: 'hidden', left: 0, top: 0 }}
      role="toolbar"
      aria-label={t('chat.sel_actions')}
      onMouseDown={keep}
      onPointerDown={() => {
        pressing.current = Date.now();
      }}
    >
      {sel.alignment && <span className="quote-scope" title={sel.alignment.source}>{t(`chat.scope_${sel.alignment.kind}`)}</span>}
      {!touch && !sel.alignment && <span className="chat-sel-count">{t('chat.sel_count', { count: [...sel.text].length })}</span>}
      <button type="button" onMouseDown={keep} onClick={() => add('note')}>
        <MessageSquarePlus size={15} aria-hidden="true" />
        {t('chat.sel_comment')}
      </button>
      <button type="button" onMouseDown={keep} onClick={() => add('input')}>
        <MessageCircle size={15} aria-hidden="true" />
        {t('chat.sel_ask')}
      </button>
      <button type="button" onMouseDown={keep} onClick={side} title={t('chat.sel_side_hint')}>
        <MessagesSquare size={15} aria-hidden="true" />
        {t('chat.sel_side')}
      </button>
      <button
        type="button"
        onMouseDown={keep}
        onClick={() =>
          copyText(sel.text).then((ok) => (ok ? toast(t('chat.sel_copied')) : toast(t('chat.sel_copy_failed'), 'error')))
        }
      >
        <Copy size={15} aria-hidden="true" />
        {t('chat.sel_copy')}
      </button>
      <button
        type="button"
        className="chat-sel-x"
        onMouseDown={keep}
        onClick={() => {
          document.getSelection()?.removeAllRanges();
          setSel(null);
        }}
        aria-label={t('action.close')}
        title={t('action.close')}
      >
        <X size={15} />
      </button>
    </div>
  );
}

// ---------------- 等你处理的卡片（在对话流的最后） ----------------

/** 输入框、按钮以外的地方按回车：等于点了卡片上的主按钮 */
function useEnterKey(active, onEnter, card) {
  useEffect(() => {
    if (!active) return undefined;
    const on = (e) => {
      if (e.defaultPrevented || e.repeat || e.key !== 'Enter' || e.shiftKey || imeComposing(e)) return;
      // 双面板或弹窗下无法唯一确定目标时，只接受明确的按钮操作。
      const dialogs = [...document.querySelectorAll('[role="dialog"]')].filter(node => node.getClientRects().length);
      const root = dialogs[dialogs.length - 1] ?? document;
      const targets = [...root.querySelectorAll('[data-enter-card]')].filter((node) =>
        node.getClientRects().length && !node.closest('[hidden], [inert]'));
      if (targets.length !== 1 || targets[0] !== card.current) return;
      const el = shownFocus();
      if (el && (el.closest('input, textarea, select, button, [contenteditable="true"]') || el.isContentEditable)) return;
      e.preventDefault();
      onEnter();
    };
    document.addEventListener('keydown', on);
    return () => document.removeEventListener('keydown', on);
  }, [active, onEnter]);
}

/** Codex 的提问带了自动往下走的时间（autoResolutionMs）：没人回答到点它就按自己的判断继续 */
function QuestionAutoIn({ at }) {
  const { t } = useT();
  const [, tick] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    const iv = setInterval(tick, 1000);
    return () => clearInterval(iv);
  }, []);
  const s = Math.max(0, Math.ceil((at - Date.now()) / 1000));
  return <span className="chat-note chat-q-auto">{t('chat.q_auto_in', { s })}</span>;
}

/** 一个选项写成一行字：标题 — 说明（说明和标题一样就只要标题） */
const optionText = (o) => (o.description && o.description !== o.label ? `${o.label} — ${o.description}` : o.label);
/** 整道题连选项写成文字，复制出去自己整理 */
const questionText = (q, opts) => [q, '', ...opts.map((o, i) => `${i + 1}. ${optionText(o)}`)].join('\n');
/** 往自己填的框里加一段：原来有字就另起一行接在后面 */
const appendText = (cur, add) => (cur?.trim() ? `${cur.replace(/\s+$/, '')}\n${add}` : add);

/**
 * 自己填的回答框：跟着内容长高（最多约 40% 屏高，再多就滚动），可以放大成大框写长文。
 * 回车换行，Ctrl/⌘+回车提交。focusKey 变了就聚焦并把光标放到最后（点“拿来改”之后接着写）。
 */
function AnswerField({ value, onChange, onFocus, onSubmit, placeholder, className = '', on, focusKey, autoFocus, disabled }) {
  const { t } = useT();
  const area = useRef(null);
  const [big, setBig] = useState(false);
  useLayoutEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = 'auto';
    const max = Math.round(window.innerHeight * (big ? 0.6 : 0.4));
    const min = big ? Math.round(window.innerHeight * 0.3) : 0;
    el.style.height = `${Math.max(min, Math.min(el.scrollHeight + 2, max))}px`;
    el.style.overflowY = el.scrollHeight + 2 > max ? 'auto' : 'hidden';
  }, [value, big]);
  useEffect(() => {
    if (!focusKey) return;
    const el = area.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
    el.scrollTop = el.scrollHeight;
  }, [focusKey]);
  const long = big || (value ?? '').length > 60 || (value ?? '').includes('\n');
  return (
    <div className={`chat-answer ${className}`} data-on={on ? '' : undefined} data-big={big ? '' : undefined}>
      <textarea
        ref={area}
        className="chat-field chat-answer-field"
        rows={1}
        // eslint-disable-next-line jsx-a11y/no-autofocus -- 选了“自己填”就是要打字
        autoFocus={autoFocus}
        disabled={disabled}
        placeholder={placeholder}
        value={value ?? ''}
        onFocus={onFocus}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !imeComposing(e)) {
            e.preventDefault();
            e.stopPropagation();
            onSubmit?.();
          }
        }}
      />
      {long && (
        <button
          type="button"
          className="btn btn-plain btn-icon chat-answer-big"
          onClick={() => {
            setBig((b) => !b);
            area.current?.focus();
          }}
          aria-label={t(big ? 'chat.q_field_small' : 'chat.q_field_big')}
          title={t(big ? 'chat.q_field_small' : 'chat.q_field_big')}
        >
          {big ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
        </button>
      )}
    </div>
  );
}

/** 题目右上角：复制整道题和选项 / 全部选项放进自己填的框 */
function QuestionTools({ text, onFill }) {
  const { t } = useT();
  const toast = useToast();
  return (
    <span className="chat-q-tools">
      <button type="button" className="btn btn-plain btn-icon" onClick={() => copyText(text).then((ok) => toast(t(ok ? 'chat.q_copied' : 'chat.sel_copy_failed'), ok ? undefined : 'error'))} aria-label={t('chat.q_copy_all')} title={t('chat.q_copy_all')}>
        <Copy size={14} />
      </button>
      {onFill && (
        <button type="button" className="btn btn-plain btn-icon" onClick={onFill} aria-label={t('chat.q_fill_all')} title={t('chat.q_fill_all')}>
          <PencilLine size={14} />
        </button>
      )}
    </span>
  );
}

/** 选项右边的“拿来改”：把这一项的字放进自己填的框接着改 */
function OptionEdit({ onClick, disabled }) {
  const { t } = useT();
  return (
    <button type="button" className="btn btn-plain btn-icon chat-opt-edit" disabled={disabled} onClick={onClick} aria-label={t('chat.q_use_option')} title={t('chat.q_use_option')}>
      <PencilLine size={14} />
    </button>
  );
}

function QuestionForm({ pending, onAnswer, busy, spin }) {
  const { t } = useT();
  const { id: agentId, caps } = useContext(AgentCtx);
  const questions = pending.input?.questions ?? [];
  const [picked, setPicked] = useState({});
  // Codex 可切换的题默认多选，每道题单独记住用户的选择。
  const [multiOn, setMultiOn] = useState({});
  const toggle = (n, label, multi) =>
    setPicked((p) => {
      const cur = p[n]?.labels ?? [];
      const labels = multi ? (cur.includes(label) ? cur.filter((x) => x !== label) : [...cur, label]) : [label];
      // 单选：“自己填”也是其中一个选项（和 Claude Code 的 Other 一样），点了别的选项它就不算了（字留着，再点回来还在）
      return { ...p, [n]: { ...p[n], labels, ...(multi ? {} : { otherOn: false }) } };
    });
  // 单选点进/打字到“自己填”：选中它、取消别的选项；多选和 Claude Code 一样，填的和勾的一起发
  const pickOther = (n, multi, other) => setPicked((p) => ({ ...p, [n]: { ...p[n], ...(other === undefined ? {} : { other }), otherOn: true, ...(multi ? {} : { labels: [] }) } }));
  // “拿来改”：把选项的字接到自己填的框里、选中自己填并聚焦；多选里改写的那项就不再勾着（不然原文和改写的一起发）
  const [focusAt, setFocusAt] = useState({});
  const takeText = (n, multi, add, drop) => {
    setPicked((p) => {
      const cur = p[n] ?? {};
      const labels = multi ? (cur.labels ?? []).filter((x) => !drop?.includes(x)) : [];
      return { ...p, [n]: { ...cur, other: appendText(cur.other, add), otherOn: true, labels } };
    });
    setFocusAt((f) => ({ ...f, [n]: (f[n] ?? 0) + 1 }));
  };
  const arrays = agentId !== 'claude';
  const reply = questionReply(questions, picked, { arrays });
  const ready = questions.every((q) => Object.hasOwn(reply.answers, arrays ? q.answerKey ?? q.question : q.question));
  return (
    <>
      {questions.map((q, n) => {
        const canToggle = !q.multiSelect && caps?.q_multi_toggle === true && (q.options ?? []).length > 1;
        const multi = Boolean(q.multiSelect) || (canToggle && (multiOn[n] ?? true));
        return (
          <fieldset key={q.answerKey ?? q.question} className="chat-q">
            <legend>
              <TranslatedBlock
                itemKey={`pending:${pending.id}`}
                field={`q_${n}`}
                blockType="questions"
                text={q.question}
                domain="AskUserQuestion prompt"
                compact
                renderContent={(txt) => <span>{txt}</span>}
              />
              {q.multiSelect && <span className="chat-q-tag">{t('chat.q_multi')}</span>}
              <QuestionTools
                text={questionText(q.question, q.options ?? [])}
                onFill={q.other !== false && (q.options ?? []).length > 0 ? () => takeText(n, multi, (q.options ?? []).map((o) => `- ${optionText(o)}`).join('\n'), (q.options ?? []).map((o) => o.label)) : null}
              />
            </legend>
            {canToggle && (
              <label className="chat-q-multi">
                <input
                  type="checkbox"
                  checked={multi}
                  onChange={(e) => {
                    const on = e.target.checked;
                    setMultiOn((m) => ({ ...m, [n]: on }));
                    // 从多选改回单选：只留第一项
                    if (!on) setPicked((p) => ({ ...p, [n]: { ...p[n], labels: (p[n]?.labels ?? []).slice(0, 1), ...(p[n]?.labels?.length ? { otherOn: false } : {}) } }));
                  }}
                />
                {t('chat.q_multi_toggle')}
              </label>
            )}
            {(q.options ?? []).map((o, oi) => {
              const on = (picked[n]?.labels ?? []).includes(o.label);
              return (
                <div key={o.label} className="chat-opt-row">
                  <button type="button" className="chat-opt" role={multi ? 'checkbox' : 'radio'} aria-checked={on} data-multi={multi ? '' : undefined} onClick={() => toggle(n, o.label, multi)}>
                    <span className="chat-opt-dot" aria-hidden="true">{on && multi && <Check size={12} />}</span>
                    <span className="chat-opt-text">
                      <TranslatedBlock
                        itemKey={`pending:${pending.id}`}
                        field={`q_${n}_opt_${oi}_label`}
                        blockType="questions"
                        text={o.label}
                        domain="AskUserQuestion option label"
                        compact
                        renderContent={(txt) => <b>{txt}</b>}
                      />
                      {o.description && o.description !== o.label && (
                        <TranslatedBlock
                          itemKey={`pending:${pending.id}`}
                          field={`q_${n}_opt_${oi}_desc`}
                          blockType="questions"
                          text={o.description}
                          domain="AskUserQuestion option description"
                          compact
                          renderContent={(txt) => <span className="chat-note">{txt}</span>}
                        />
                      )}
                    </span>
                  </button>
                  {q.other !== false && <OptionEdit onClick={() => takeText(n, multi, optionText(o), [o.label])} />}
                </div>
              );
            })}
            {/* Codex 的提问可以不让自己填（isOther: false）；Claude 的总能填 */}
            {q.other !== false && (
              <AnswerField
                className="chat-q-other"
                on={!multi && picked[n]?.otherOn}
                placeholder={t(multi ? 'chat.q_other_multi' : 'chat.q_other')}
                value={picked[n]?.other ?? ''}
                focusKey={focusAt[n]}
                onFocus={() => !multi && !picked[n]?.otherOn && pickOther(n, multi)}
                onChange={(v) => pickOther(n, multi, v)}
                onSubmit={() => !busy && ready && onAnswer('answer', reply)}
              />
            )}
          </fieldset>
        );
      })}
      <div className="chat-acts">
        <Button busy={spin} disabled={busy || !ready} onClick={() => onAnswer('answer', reply)}>
          {t('chat.q_submit')}
        </Button>
        {questions.some((q) => q.other !== false) && <span className="chat-note chat-q-keys">{t('chat.q_field_keys')}</span>}
        {pending.input?.auto_at > 0 && <QuestionAutoIn at={pending.input.auto_at} />}
      </div>
    </>
  );
}

/** MCP 服务要用户填的表（elicitation）：按 JSON Schema 的平铺字段出输入框；url 模式 = 打开网址做完再回来点完成 */
function ElicitForm({ pending, onAnswer, busy, spin }) {
  const { t } = useT();
  const input = pending.input ?? {};
  const props = input.schema?.properties ?? {};
  const keys = (input.order?.length ? input.order : Object.keys(props)).filter((k) => props[k]);
  const required = input.schema?.required ?? [];
  const init = () => Object.fromEntries(keys.map((k) => [k, props[k].default ?? (props[k].type === 'boolean' ? false : props[k].type === 'array' ? [] : '')]));
  const [vals, setVals] = useState(init);
  useEffect(() => setVals(init()), [pending.id]);
  const set = (k, v) => setVals((x) => ({ ...x, [k]: v }));
  const options = (s) => s.enum ?? s.oneOf?.map((o) => o.const) ?? s.anyOf?.map((o) => o.const) ?? null;
  const label = (s, v) => s.enumNames?.[s.enum.indexOf(v)] ?? (s.oneOf ?? s.anyOf)?.find((o) => o.const === v)?.title ?? String(v);
  const content = () => {
    const out = {};
    for (const k of keys) {
      const s = props[k];
      let v = vals[k];
      if (v === '' || v == null) continue;
      if (s.type === 'number' || s.type === 'integer') v = Number(v);
      out[k] = v;
    }
    return out;
  };
  const missing = keys.some((k) => required.includes(k) && (vals[k] === '' || vals[k] == null || (Array.isArray(vals[k]) && !vals[k].length)));
  const url = input.mode === 'url';
  return (
    <>
      {input.message && <Markdown text={input.message} />}
      {url && input.url && (
        <div className="chat-qr-card chat-qr-url">
          <QrCode text={input.url} size={160} />
          <p className="chat-note ellipsis" style={{ maxWidth: '100%' }}>
            <a href={input.url} target="_blank" rel="noreferrer noopener">
              {input.url}
            </a>
          </p>
        </div>
      )}
      {!url &&
        keys.map((k) => {
          const s = props[k];
          const opts = options(s);
          const items = s.type === 'array' ? options(s.items ?? {}) : null;
          const name = (
            <>
              {s.title || k}
              {required.includes(k) && ' *'}
            </>
          );
          return (
            <fieldset key={k} className="chat-q">
              <legend>{name}</legend>
              {s.description && <p className="chat-note">{s.description}</p>}
              {s.type === 'boolean' ? (
                <label className="chat-q-multi">
                  <input type="checkbox" checked={!!vals[k]} onChange={(e) => set(k, e.target.checked)} />
                  {s.title || k}
                </label>
              ) : items ? (
                items.map((v) => {
                  const on = (vals[k] ?? []).includes(v);
                  return (
                    <button key={v} type="button" className="chat-opt" role="checkbox" aria-checked={on} data-multi="" onClick={() => set(k, on ? vals[k].filter((x) => x !== v) : [...(vals[k] ?? []), v])}>
                      <span className="chat-opt-dot" aria-hidden="true">{on && <Check size={12} />}</span>
                      <span className="chat-opt-text"><b>{label(s.items, v)}</b></span>
                    </button>
                  );
                })
              ) : opts ? (
                opts.map((v) => (
                  <button key={v} type="button" className="chat-opt" role="radio" aria-checked={vals[k] === v} onClick={() => set(k, v)}>
                    <span className="chat-opt-dot" aria-hidden="true" />
                    <span className="chat-opt-text"><b>{label(s, v)}</b></span>
                  </button>
                ))
              ) : (
                <input
                  className="chat-field"
                  type={s.type === 'number' || s.type === 'integer' ? 'number' : s.format === 'email' ? 'email' : s.format === 'date' ? 'date' : 'text'}
                  value={vals[k] ?? ''}
                  onChange={(e) => set(k, e.target.value)}
                />
              )}
            </fieldset>
          );
        })}
      <div className="chat-acts">
        <Button busy={spin('accept')} disabled={busy || (!url && missing)} onClick={() => onAnswer('accept', url ? {} : { answers: content() })}>
          {t(url ? 'chat.elicit_done' : 'chat.elicit_submit')}
        </Button>
        <Button variant="secondary" busy={spin('deny')} disabled={busy} onClick={() => onAnswer('deny')}>
          {t('chat.elicit_decline')}
        </Button>
        <Button variant="ghost" busy={spin('cancel')} disabled={busy} onClick={() => onAnswer('cancel')}>
          {t('chat.elicit_cancel')}
        </Button>
      </div>
    </>
  );
}

/** 权限审批、Claude 的提问、计划审批 */
function PendingCard({ id, pending, active }) {
  const { t } = useT();
  const { id: agentId, caps } = useContext(AgentCtx);
  const toast = useToast();
  // 点一下就锁住：答复送到、等状态更新把卡片收走的这段时间按的那个按钮一直转圈、其余按钮不能点（不然看着像没点上，用户会连点）
  const lock = useSubmitLock(pending.id);
  const busy = lock.busy;
  const sent = lock.sent;
  const spin = (what) => lock.what === what;
  const [reason, setReason] = useState('');
  const [change, setChange] = useState('');
  const [open, setOpen] = useState(false);
  const [trFail, setTrFail] = useState(null);
  // Reset for the new request before the field can receive input. A
  // passive effect can otherwise overwrite the first edit on a fast tap.
  useLayoutEffect(() => {
    setReason('');
    setChange('');
    setOpen(false);
    setTrFail(null);
  }, [pending.id]);
  const send = (what, url, body, after) => {
    setTrFail(null);
    return lock
      .run(what, async () => {
        await api.post(url, body);
        after?.();
      })
      .catch((e) => {
        if (e?.code === 'TRANSLATOR_FAILED') {
          setTrFail({
            error: e?.params?.detail || e?.message || 'failed',
            onRetry: () => send(what, url, body, after),
            onSendOriginal: () => send(what, url, { ...body, bypass_translation: true }, after),
          });
        } else {
          toast(errorText(t, e), 'error');
        }
      });
  };
  const answer = (decision, extra = {}) => {
    if (!pending.asyncInput) return send(decision, `/instances/${id}/chat/permission`, { id: pending.id, decision, ...extra });
    const text = asyncQuestionText(pending.input.questions, extra.answers);
    const submitAsync = (bypassTranslation = false) => {
      setTrFail(null);
      const payload = { text, images: [] };
      if (bypassTranslation) payload.bypass_translation = true;
      return lock.run(decision, async () => {
        const result = await api.post(`/instances/${id}/chat/input`, payload);
        if (result?.delivered === false) throw new Error('not_delivered');
      }).catch((e) => {
        if (e?.code === 'TRANSLATOR_FAILED') {
          setTrFail({
            error: e?.params?.detail || e?.message || 'failed',
            onRetry: () => submitAsync(false),
            onSendOriginal: () => submitAsync(true),
          });
        } else {
          toast(e.message === 'not_delivered' ? t('chat.not_delivered') : errorText(t, e), 'error');
        }
      });
    };
    return submitAsync(false);
  };
  const plan = (choice, feedback) => send(`plan${choice}`, `/instances/${id}/chat/plan`, {
    choice, feedback, pending_id: pending.id,
  }, () => setChange(''));
  const kind = pending.kind;
  const choices = commandChoices(agentId, pending);
  const enter = useCallback(() => {
    if (busy) return;
    // 命令规则拦下的命令要点按钮确认，不能顺手按回车放过去
    if (kind === 'permission' && choices.allow) answer('allow');
    else if (kind === 'plan') plan(1);
  }, [busy, kind, pending.id, choices.allow]);
  const card = useRef(null);
  const enterShortcut = active && kind !== 'question';
  useEnterKey(enterShortcut, enter, card);
  const input = pending.input ?? {};
  const dirs = (pending.suggestions ?? []).filter?.((s) => s.type === 'addDirectories') ?? [];
  let body;
  if (kind === 'question') {
    body = <QuestionForm pending={pending} onAnswer={answer} busy={busy} spin={spin('answer')} />;
  } else if (kind === 'elicitation') {
    body = <ElicitForm pending={pending} onAnswer={answer} busy={busy} spin={spin} />;
  } else if (kind === 'plan') {
    body = (
      <>
        <div className="chat-plan">
          <TranslatedBlock
            itemKey={`pending:${pending.id}`}
            field="plan"
            blockType="plan"
            text={input.plan ?? ''}
            domain="Claude implementation plan"
            renderContent={(txt) => <Markdown text={txt} />}
          />
        </div>
        <div className="chat-acts">
          <Button busy={spin('plan1')} disabled={busy} onClick={() => plan(1)}>
            {t('chat.plan_auto')} <kbd className="chat-kbd">↵</kbd>
          </Button>
          <Button variant="secondary" busy={spin('plan2')} disabled={busy} onClick={() => plan(2)}>
            {t('chat.plan_manual')}
          </Button>
        </div>
        <form
          className="chat-acts"
          onSubmit={(e) => {
            e.preventDefault();
            if (!busy && change.trim()) plan(3, change.trim());
          }}
        >
          <AnswerField className="grow" placeholder={t('chat.plan_change')} value={change} onChange={setChange} onSubmit={() => !busy && change.trim() && plan(3, change.trim())} />
          <Button type="submit" variant="ghost" busy={spin('plan3')} disabled={busy || !change.trim()}>
            {t('chat.plan_send_change')}
          </Button>
        </form>
      </>
    );
  } else {
    const diff = DIFF_TOOLS.includes(pending.tool) ? diffLines(pending.tool, input) : null;
    body = (
      <>
        {pending.tool === 'Bash' ? (
          <ApprovalBashCmd command={input.command ?? ''} />
        ) : pending.tool === 'apply_patch' && Array.isArray(input.changes) ? (
          // Codex 要改文件：列出文件，展开看改动
          <>
            <button type="button" className="chat-tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
              {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
              <span className="chat-tool-sum ellipsis">{input.changes.length === 1 ? input.changes[0].path : t('chat.patch_files', { n: input.changes.length })}</span>
            </button>
            {open && <Pre text={input.changes.map((c) => `${c.path}\n${c.diff ?? ''}`).join('\n')} />}
          </>
        ) : (
          <button type="button" className="chat-tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
            {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
            <span className="chat-tool-sum ellipsis">{toolSummary(pending.tool, input) || t('chat.details')}</span>
          </button>
        )}
        {pending.tool !== 'apply_patch' && (open || (diff && diff.length <= 40)) && (diff ? <DiffView lines={diff} /> : <Pre text={JSON.stringify(input, null, 2)} />)}
        {input.description && <p className="chat-note">{input.description}</p>}
        <div className="chat-acts">
          {choices.allow && <Button busy={spin('allow')} disabled={busy} onClick={() => answer('allow')}>
            {t('chat.allow')} <kbd className="chat-kbd">↵</kbd>
          </Button>}
          {choices.session && (caps.allow_session !== false || (Array.isArray(pending.suggestions) && pending.suggestions.some((o) => o.kind === 'allow_always'))) && (
            <Button variant="secondary" busy={spin('allow_session')} disabled={busy} onClick={() => answer('allow_session')} title={t('chat.allow_session_hint')}>
              {t('chat.allow_session')}
            </Button>
          )}
          {caps.allow_dirs !== false && dirs.length > 0 && (
            <Button variant="secondary" busy={spin('allow_dirs')} disabled={busy} onClick={() => answer('allow_dirs')} title={dirs.flatMap((d) => d.directories ?? []).join('\n')}>
              {t('chat.allow_dirs')}
            </Button>
          )}
          {choices.stop && (
            <Button variant="ghost" busy={spin('cancel')} disabled={busy} onClick={() => answer('cancel')}>
              {t('chat.stop')}
            </Button>
          )}
        </div>
        {choices.deny && <form
          className="chat-acts"
          onSubmit={(e) => {
            e.preventDefault();
            if (!busy) answer('deny', { message: reason });
          }}
        >
          {/* agy 的审批只能答允许 / 拒绝，带不了原因 */}
          {agentId !== 'agy' && <input className="chat-field grow" placeholder={t('chat.deny_reason')} value={reason} onChange={(e) => setReason(e.target.value)} />}
          <Button type="submit" variant={agentId === 'agy' ? 'secondary' : 'ghost'} busy={spin('deny')} disabled={busy}>
            {t('chat.deny')}
          </Button>
        </form>}
      </>
    );
  }
  const title =
    kind === 'question'
      ? t('chat.q_title')
      : kind === 'plan'
        ? t('chat.plan_title')
        : kind === 'elicitation'
          ? t('chat.elicit_title', { server: pending.tool })
          : pending.tool === 'permissions'
            ? t('chat.perm_more_title')
            : t('chat.perm_title', { tool: pending.tool });
  const Icon = kind === 'permission' ? ShieldCheck : kind === 'plan' ? ListTodo : MessageCircleQuestion;
  return (
    <section ref={card} data-enter-card={active ? '' : undefined} className="chat-ask" aria-live="polite" aria-busy={busy || undefined} data-sent={sent ? '' : undefined}>
      <header>
        <Icon size={16} aria-hidden="true" />
        <b>{title}</b>
        {sent && (
          <span className="chat-ask-sent">
            <Spinner size={14} /> {t('chat.ask_sent')}
          </span>
        )}
      </header>
      <div className="chat-ask-body">
        {trFail && (
          <TranslatorFailBar
            error={trFail.error}
            onRetry={trFail.onRetry}
            onSendOriginal={trFail.onSendOriginal}
            onDismiss={() => setTrFail(null)}
          />
        )}
        {body}
      </div>
    </section>
  );
}

// ---------------- Codex 要先处理的：待确认的 hook、还没登录 ----------------

/** 用第三方接口的会话里登录了 OpenAI 账号，后台把会话换成了官方账号：模型菜单重新取（见 codex_login_switch） */
function profileSwitched(id) {
  window.dispatchEvent(new CustomEvent(`ll-chat-profile:${id}`));
}

/** 还没登录：在这里登录（浏览器在线登录 + 回调 URL 回填、ChatGPT 设备码，或者填 API Key），不用去终端 */
function CodexLogin({ id, onTab, onDone, onSuccess, again }) {
  const { t } = useT();
  const toast = useToast();
  const [loginErrorCode, setLoginErrorCode] = useState(null);
  const [flow, setFlow] = useState(null);
  const [key, setKey] = useState(null);
  const [callbackUrl, setCallbackUrl] = useState('');
  const [manualOpen, setManualOpen] = useState(() => isRemoteLogin(rtcMode));
  const [checking, setChecking] = useState(false);
  const [busy, setBusy] = useState(null);
  const successRef = useRef(onSuccess);
  successRef.current = onSuccess;
  const flowRef = useRef(flow);
  flowRef.current = flow;
  const lastPollAt = useRef(0);

  const pollOnce = useCallback(async (manual = false) => {
    const cur = flowRef.current;
    if (!cur) return;
    const now = Date.now();
    if (!manual && now - lastPollAt.current < 400) return;
    lastPollAt.current = now;
    if (manual) setChecking(true);
    try {
      const r = await onDone();
      if (flowRef.current?.login_id !== cur.login_id) return;
      const login = r && loginProgress(cur.login_id, r.login);
      if (!login || login.state === 'running') {
        if (login?.callback_sent && !cur.callback_sent) {
          setFlow((prev) => (prev?.login_id === cur.login_id ? { ...prev, callback_sent: true } : prev));
        }
        return;
      }
      setFlow(null);
      setCallbackUrl('');
      if (login.state === 'ok') successRef.current?.();
      else setLoginErrorCode(login.error_code || login.error || 'OAUTH_CALLBACK_FAILED');
    } finally {
      if (manual) setChecking(false);
    }
  }, [onDone]);

  // 浏览器在线登录 / 设备码登录等着：定期检查 + 切回窗口（Alt+Tab）立即检查（app-server 自己在等）
  useEffect(() => {
    if (!flow) return undefined;
    let stopped = false;
    let timer;
    const tick = async () => {
      await pollOnce(false);
      if (stopped || !flowRef.current) return;
      timer = setTimeout(tick, flowRef.current?.callback_sent ? 1200 : 2000);
    };
    timer = setTimeout(tick, flow.callback_sent ? 1200 : 2000);
    const onBack = () => {
      if (document.visibilityState === 'visible') pollOnce(false);
    };
    document.addEventListener('visibilitychange', onBack);
    window.addEventListener('focus', onBack);
    return () => {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', onBack);
      window.removeEventListener('focus', onBack);
    };
  }, [flow?.login_id, flow?.callback_sent, pollOnce]);
  const start = async (how, body = {}) => {
    setBusy(how);
    setLoginErrorCode(null);
    try {
      const r = await api.post(`/instances/${id}/chat/codex-login`, { how, ...body });
      if (r?.switched) profileSwitched(id);
      if (how === 'device' || how === 'browser') {
        setCallbackUrl('');
        setFlow({ ...r, how: r?.how || how, callback_sent: false });
      } else if (r?.state === 'ok' && onSuccess) {
        onSuccess();
      } else {
        onDone();
      }
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  const submitCallback = async (e) => {
    e.preventDefault();
    const u = callbackUrl.trim();
    if (!u || !flowRef.current || flowRef.current.callback_sent) return;
    const lid = flowRef.current.login_id;
    setBusy('callback');
    setManualOpen(true);
    try {
      await api.post(`/instances/${id}/chat/oauth-forward`, { url: u });
      if (flowRef.current?.login_id === lid) {
        setFlow((prev) => (prev?.login_id === lid ? { ...prev, callback_sent: true } : prev));
        await pollOnce(true);
      }
    } catch (err) {
      toast(errorText(t, err), 'error');
      await pollOnce(true);
    } finally {
      setBusy(null);
    }
  };
  const cancel = () => {
    if (flow?.login_id) api.post(`/instances/${id}/chat/codex-login/cancel`, { login_id: flow.login_id }).catch(() => {});
    setFlow(null);
    setCallbackUrl('');
  };
  return (
    <section className="chat-ask chat-login">
      <header>
        {again ? <UserRound size={16} aria-hidden="true" /> : <TriangleAlert size={16} aria-hidden="true" />}
        <b>{t(again ? 'chat.codex_login_again' : 'chat.codex_login_required')}</b>
      </header>
      <div className="chat-ask-body">
        {loginErrorCode && <p className="chat-note" role="alert">{errorText(t, { code: loginErrorCode })}</p>}
        {flow?.how === 'browser' ? (
          <>
            <p className="chat-note">{t('chat.codex_login_browser_open')}</p>
            <div className="cprof-url">
              <code className="mono">{flow.url}</code>
              <span className="inline">
                <Button variant="primary" icon={ExternalLink} onClick={() => window.open(flow.url, '_blank', 'noopener')}>
                  {t('chat.codex_login_open_browser')}
                </Button>
                <CopyButton text={flow.url} variant="secondary" />
              </span>
            </div>
            <div className="codex-login-status" role="status" aria-live="polite">
              <span className="small muted">
                <Spinner size={14} /> {t(flow.callback_sent ? 'chat.codex_login_verifying' : 'chat.codex_login_auto_wait')}
              </span>
              <Button type="button" variant="secondary" className="btn-sm" busy={checking} disabled={!!busy} onClick={() => pollOnce(true)}>
                {t('chat.codex_login_check_now')}
              </Button>
            </div>
            <details
              className="codex-login-fallback"
              open={manualOpen || Boolean(callbackUrl)}
              onToggle={(e) => setManualOpen(e.currentTarget.open)}
            >
              <summary>{t('chat.codex_login_callback_toggle')}</summary>
              <p className="chat-note">{t('chat.codex_login_callback_hint')}</p>
              <form className="chat-acts" onSubmit={submitCallback}>
                <input
                  className="chat-field grow mono"
                  type="text"
                  inputMode="url"
                  autoComplete="off"
                  autoCorrect="off"
                  spellCheck={false}
                  autoCapitalize="none"
                  enterKeyHint="done"
                  placeholder={t('chat.codex_login_callback_ph')}
                  value={callbackUrl}
                  onChange={(e) => setCallbackUrl(e.target.value)}
                  disabled={!!busy || Boolean(flow.callback_sent)}
                />
                <Button type="submit" variant="secondary" busy={busy === 'callback' || Boolean(flow.callback_sent)} disabled={!!busy || Boolean(flow.callback_sent) || !callbackUrl.trim()}>
                  {t('chat.codex_login_callback_submit')}
                </Button>
              </form>
            </details>
            <div className="chat-acts">
              <Button variant="ghost" onClick={cancel}>
                {t('chat.codex_login_cancel')}
              </Button>
              {flow.callback_sent && (
                <Button variant="secondary" disabled={!!busy} onClick={() => start('browser')}>
                  {t('cprof.login_retry')}
                </Button>
              )}
            </div>
          </>
        ) : flow ? (
          <>
            <p className="chat-note">{t('chat.codex_login_open')}</p>
            <div className="cprof-url">
              <a href={flow.url} target="_blank" rel="noreferrer noopener" className="mono">
                {flow.url}
              </a>
              <span className="inline">
                <Button variant="secondary" icon={ExternalLink} onClick={() => window.open(flow.url, '_blank', 'noopener')}>
                  {t('action.open')}
                </Button>
                <CopyButton text={flow.url} variant="secondary" />
              </span>
            </div>
            <p className="inline" style={{ alignItems: 'center', gap: 8 }}>
              <code className="chat-login-code">{flow.code}</code>
              {flow.code && <CopyButton text={flow.code} variant="secondary" />}
            </p>
            <p className="chat-note">{t('chat.codex_login_device_hint')}</p>
            <div className="chat-acts">
              <span className="chat-note">
                <Spinner size={14} /> {t('chat.codex_login_wait')}
              </span>
              <Button variant="ghost" onClick={cancel}>
                {t('chat.codex_login_cancel')}
              </Button>
            </div>
          </>
        ) : key != null ? (
          <form
            className="chat-acts"
            onSubmit={(e) => {
              e.preventDefault();
              if (key.trim()) start('api_key', { api_key: key.trim() });
            }}
          >
            <input className="chat-field grow" type="password" autoComplete="off" placeholder={t('chat.codex_login_key_ph')} value={key} onChange={(e) => setKey(e.target.value)} />
            <Button type="submit" busy={busy === 'api_key'} disabled={!!busy || !key.trim()}>
              {t('chat.codex_login_submit')}
            </Button>
            <Button variant="ghost" onClick={() => setKey(null)}>
              {t('chat.codex_login_cancel')}
            </Button>
          </form>
        ) : (
          <div className="chat-acts">
            <Button busy={busy === 'browser'} disabled={!!busy} onClick={() => start('browser')}>
              {t('chat.codex_login_browser')}
            </Button>
            <Button variant="secondary" busy={busy === 'device'} disabled={!!busy} onClick={() => start('device')}>
              {t('chat.codex_login_device')}
            </Button>
            <Button variant="secondary" disabled={!!busy} onClick={() => setKey('')}>
              {t('chat.codex_login_key')}
            </Button>
            {onTab && (
              <button type="button" className="chat-more" onClick={() => onTab('term')}>
                {t('chat.codex_login_go')}
              </button>
            )}
          </div>
        )}
      </div>
    </section>
  );
}

/**
 * 终端里的 Codex 启动时会停下来问、对话页原本看不到的事（docs/CODEX_UI.md）：
 * - 还没登录：对话发不出去，登录要在终端里做（Codex 自己的登录页）；
 * - 工作目录里新的、改过的 hook（用户的、项目 `.codex/` 的、插件的）：Codex 只运行信任过的，没信任的在对话里也不运行，
 *   终端里启动时会问（“Hooks need review”）。在这里列出来，信任或跳过；不挡着输入。
 * 打开对话、每一轮做完时重新看一次（hook 文件随时可能被改）。
 */
function CodexSetup({ id, phase, onTab }) {
  const { t } = useT();
  const [setup, setSetup] = useState(null);
  const load = useCallback(async () => {
    try {
      const r = await api.get(`/instances/${id}/chat/setup`);
      if (r?.switched) profileSwitched(id);
      setSetup(r);
      return r;
    } catch {
      // 读不到（app-server 还没起来、旧版 Codex 没有 hooks/list）：不显示，下次再看
    }
  }, [id]);
  const idle = phase === 'idle';
  useEffect(() => {
    if (idle) load();
  }, [idle, load]);
  return (
    <>
      {setup?.login_required && <CodexLogin id={id} onTab={onTab} onDone={load} />}
      {setup?.update && <CodexUpdate id={id} update={setup.update} onDone={load} />}
      {setup?.hooks?.length > 0 && <HooksCard id={id} items={setup.hooks} onDone={load} />}
    </>
  );
}

/**
 * Codex 有新版本（终端里的 TUI 不再自己弹更新提示，见 codex_app.rs 的 NO_UPDATE_PROMPT）。
 * npm 装的一键更新：和新建会话时装 Codex 是同一个后台任务，看得到进度；装好后对话空闲时自动换成新版本。
 */
function CodexUpdate({ id, update, onDone }) {
  const { t } = useT();
  const toast = useToast();
  const [job, setJob] = useState(null);
  const [busy, setBusy] = useState(false);
  const running = job?.state === 'running';
  const pageActive = useContext(PageActive);
  useEffect(() => {
    if (!pageActive || !running) return undefined;
    const timer = setInterval(async () => {
      const j = await deviceApi(terminalDevice(id)).get('/tools/install/codex').catch(() => null);
      if (j) setJob(j);
    }, 1500);
    return () => clearInterval(timer);
  }, [pageActive, running, id]);
  const act = async (install) => {
    setBusy(true);
    try {
      const r = await api.post(`/instances/${id}/chat/codex-update`, { install });
      if (install) setJob(r);
      else onDone();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  if (job?.state === 'ok') {
    return (
      <p className="chat-event">
        <Check size={13} aria-hidden="true" /> {t('chat.codex_updated', { version: update.latest })}
      </p>
    );
  }
  return (
    <div className="chat-event chat-update">
      <span>
        <Sparkle size={13} aria-hidden="true" /> {running ? t('chat.codex_updating', { version: update.latest }) : t('chat.codex_update', { latest: update.latest, current: update.current })}
        {!update.npm && !running && ` ${t('chat.codex_update_manual')}`}
      </span>
      {running && <LoaderCircle size={13} className="spin" aria-hidden="true" />}
      {!running && update.npm && (
        <button type="button" className="chat-more" disabled={busy} onClick={() => act(true)}>
          {job?.state === 'failed' ? t('chat.codex_update_retry') : t('chat.codex_update_now')}
        </button>
      )}
      {!running && (
        <button type="button" className="chat-more" disabled={busy} onClick={() => act(false)}>
          {t('chat.codex_update_skip')}
        </button>
      )}
      {job?.state === 'failed' && (
        <>
          <span className="chat-note">{t('chat.codex_update_failed')}</span>
          <Pre text={(job.output ?? '').split('\n').slice(-12).join('\n')} />
        </>
      )}
    </div>
  );
}

function HooksCard({ id, items, onDone }) {
  const { t } = useT();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const answer = async (trust) => {
    setBusy(true);
    try {
      await api.post(`/instances/${id}/chat/hooks`, { trust, hooks: items.map((h) => ({ key: h.key, hash: h.hash })) });
      if (trust) toast(t('chat.hooks_trusted', { count: items.length }));
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
      onDone();
    }
  };
  return (
    <section className="chat-ask chat-hooks">
      <header>
        <ShieldAlert size={16} aria-hidden="true" />
        <b>{t('chat.hooks_title', { count: items.length })}</b>
      </header>
      <div className="chat-ask-body">
        <p className="chat-note">{t('chat.hooks_note')}</p>
        <button type="button" className="chat-tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
          {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
          <span className="chat-tool-sum ellipsis">{open ? t('chat.hooks_hide') : t('chat.hooks_show')}</span>
        </button>
        {open &&
          items.map((h) => (
            <div key={h.key} className="chat-hook">
              <div className="chat-note">
                {t('chat.hooks_when', { event: t(`chat.hook_event.${h.event}`, { defaultValue: h.event }), matcher: h.matcher || '*' })}
                {h.modified && ` · ${t('chat.hooks_modified')}`}
              </div>
              <Pre text={h.command ? `$ ${h.command}` : h.type} className="cmd" />
              <div className="chat-note ellipsis" title={h.path}>
                {h.plugin ? t('chat.hooks_from_plugin', { plugin: h.plugin }) : h.path}
              </div>
            </div>
          ))}
        <div className="chat-acts">
          <Button busy={busy} onClick={() => answer(true)}>
            {t('chat.hooks_trust')}
          </Button>
          <Button variant="secondary" busy={busy} onClick={() => answer(false)}>
            {t('chat.hooks_skip')}
          </Button>
        </div>
      </div>
    </section>
  );
}

// ---------------- Claude Code 的选择框（原生弹窗） ----------------

/**
 * Claude Code 显示了选择框（信任文件夹、切换模型的确认、/rewind……）：读出来的选项显示成弹窗，选中的那项按方向键移过去再回车。
 * 读不出选项时只能取消（Esc）。
 */
// ---------------- 额度用完 ----------------

/**
 * Claude Code 额度用完时的菜单（`/rate-limit-options`，2.1.310）：标题、选项是英文，这里换成中文。
 * “等重置后自动继续”只在关掉了 autoContinueAtUsageLimit 时出现（开着时不弹菜单，直接等）。
 */
const LIMIT_AUTO = 'Wait here, then continue automatically';
const LIMIT_OPTIONS = {
  'Stop and wait for limit to reset': 'stop',
  Stop: 'stop',
  'Switch to usage credits': 'credits',
  'Upgrade your plan': 'upgrade',
  'Ask your admin for more usage': 'admin',
  'Don\u2019t continue automatically': 'no_auto',
  "Don't continue automatically": 'no_auto',
};
const isLimitDialog = (d) => Boolean(d?.options?.some((o) => o.label.startsWith(LIMIT_AUTO) || o.label === 'Stop and wait for limit to reset'));
function limitOption(t, label) {
  if (label.startsWith(LIMIT_AUTO)) return t('chat.limit.opt_auto');
  const k = LIMIT_OPTIONS[label];
  return k ? t(`chat.limit.opt_${k}`) : label;
}

/** 额度什么时候重置：优先用后端给出的准确重置时间；没有时按用量接口里用完的窗口（5 小时和 7 天都满时取更晚的），按浏览器时区显示。
 *  不拿没满的 7 天兜底：5 小时的刚重置完时接口里没有它的时间，会显示成几天后 */
function LimitReset({ id, resetAt, resumeAt }) {
  const { data } = useCachedUsage(id, { enabled: !(resetAt > 0) });
  const at = limitResetAt({ limits: data?.limits, resetAt, resumeAt });
  return at ? <ResetAt at={at} /> : null;
}

/** 看看替用户选“自动继续”的倒计时 */
function AutoIn({ at }) {
  const { t } = useT();
  const [, tick] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    const iv = setInterval(tick, 1000);
    return () => clearInterval(iv);
  }, []);
  const s = Math.max(0, Math.ceil((at - Date.now()) / 1000));
  return <p className="chat-limit-auto">{t('chat.limit.auto_in', { s })}</p>;
}

/** 额度用完、正在等重置后自动继续：输入框上面一张卡片，可以取消 */
/** 终端里开着这里读不出来的界面：只提示，不锁输入框（认不出来不等于要用户处理，Claude Code 改版、新加的面板都会这样） */
function OtherScreen({ id, onTab }) {
  const { t } = useT();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const close = async () => {
    setBusy(true);
    try {
      await api.post(`/instances/${id}/chat/dialog`, {});
    } catch (e) {
      if (e.code !== 'CHAT_STALE') toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="chat-limit is-stopped" role="status">
      <span className="chat-limit-head">
        <SquareTerminal size={15} aria-hidden="true" />
        {t('chat.other_screen')}
      </span>
      <div className="chat-acts">
        {onTab && (
          <Button variant="ghost" onClick={() => onTab('term')}>
            {t('chat.other_screen_open')}
          </Button>
        )}
        <Button variant="secondary" onClick={close} busy={busy}>
          {t('chat.dialog_close')}
        </Button>
      </div>
    </div>
  );
}

/** 距离自动继续还有多久（每 30 秒刷新，用于顶眉单行精简展示） */
function useResumeLeft(resumeAt) {
  const { t } = useT();
  const [, tick] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    if (!(resumeAt > 0)) return undefined;
    const iv = setInterval(tick, 30_000);
    return () => clearInterval(iv);
  }, [resumeAt]);
  if (!(resumeAt > 0)) return '';
  const ms = resumeAt - Date.now();
  return Number.isFinite(ms) && ms > 0 ? spanText(t, ms) : '';
}

/** 顶眉详情浮层开关：点外部或按 Esc 自动收起 */
function useDockPop() {
  const [open, setOpen] = useState(false);
  const ref = useRef(null);
  useEffect(() => {
    if (!open) return undefined;
    const onDown = (e) => {
      if (ref.current && !ref.current.contains(e.target)) setOpen(false);
    };
    const onKey = (e) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('pointerdown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);
  return [open, setOpen, ref];
}

/** 额度用完、在等重置后自动继续（与输入框合体的单行顶眉，点击左侧查看精确重置时间与说明）。
 *  `wait.waiting`：TUI 里 Claude Code 自己在等（屏幕上的原话）；
 *  `wait.resume_at`：对话模式里看看替它等，默认到点核验额度后自动发“继续”；若 `wait.authorized === false`（未启用自动继续）则展示手动确认按钮 */
function LimitWait({ id, agent = 'claude', wait, diagnostic, readOnly = false }) {
  const { t } = useT();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const [open, setOpen, popRef] = useDockPop();
  const { waiting, resume_at: resumeAt, reset_at: resetAt, guess, authorized, operation } = wait;
  const manualOnly = !waiting && authorized === false;
  const left = useResumeLeft(manualOnly ? 0 : resumeAt);
  const when = resumeAt > 0 ? clockAt(resumeAt) : '';
  const cancel = async () => {
    setBusy(true);
    try {
      await api.post(`/instances/${id}/chat/interrupt`);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const resumeOnce = async () => {
    setBusy(true);
    try {
      await api.post(`/instances/${id}/chat/resume-once`, { at: resumeAt, operation });
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  if (manualOnly) {
    const expected = guess ? '' : new Date(resetAt || resumeAt).toLocaleString();
    return (
      <div className="chat-limit-dock" role="status" ref={popRef}>
        <button type="button" className="chat-limit-dock-trigger" aria-expanded={open} title={t('chat.limit.details_label')} onClick={() => setOpen((v) => !v)}>
          <Hourglass size={14} className="chat-limit-ico" aria-hidden="true" />
          <strong>{t('chat.limit.paused')}</strong>
          <Info size={13} className="chat-limit-dock-info" aria-hidden="true" />
        </button>
        {!readOnly && (
          <div className="chat-limit-dock-acts">
            {operation && (
              <button type="button" className="btn btn-ghost" disabled={busy} onClick={resumeOnce}>
                {t('chat.limit.once')}
              </button>
            )}
            <button type="button" className="btn btn-ghost chat-limit-cancel" onClick={cancel} disabled={busy} aria-label={t('chat.limit.cancel_wait')} title={t('chat.limit.cancel_wait')}>
              <span className="chat-limit-cancel-text">{t('chat.limit.cancel_short')}</span>
              <X size={14} className="chat-limit-cancel-ico" aria-hidden="true" />
            </button>
          </div>
        )}
        {open && (
          <div className="chat-limit-pop" role="dialog" aria-label={t('chat.limit.details_label')}>
            <p>{expected ? t('chat.limit.expected', { when: expected }) : t('chat.limit.unknown')}</p>
            <p>{t('chat.limit.manual')}</p>
            {diagnostic && <p>{diagnostic}</p>}
            {!readOnly && <SwitchProfile id={id} agent={agent} compact manage />}
          </div>
        )}
      </div>
    );
  }
  const fullSub = waiting
    ? waiting
    : when
      ? t(guess ? 'chat.limit.compact_guess' : 'chat.limit.compact_at', { when }) + (left ? `（${t('chat.usage_left', { in: left })}）` : '')
      : t('chat.limit.waiting');
  const shortMain = when ? t('chat.limit.compact_short', { when }) : t('chat.limit.compact_head');
  return (
    <div className="chat-limit-dock" role="status" ref={popRef}>
      <button type="button" className="chat-limit-dock-trigger" aria-expanded={open} title={t('chat.limit.details_label')} onClick={() => setOpen((v) => !v)}>
        <Hourglass size={14} className="chat-limit-ico" aria-hidden="true" />
        <span className="chat-limit-dock-text">
          <span className="chat-limit-dock-full">
            <strong>{t('chat.limit.compact_head')}</strong>
            <span className="chat-limit-dock-sub"> · {fullSub}</span>
          </span>
          <span className="chat-limit-dock-short">
            <strong>{shortMain}</strong>
            {left && <span className="chat-limit-dock-sub"> · {left}</span>}
          </span>
        </span>
        <Info size={13} className="chat-limit-dock-info" aria-hidden="true" />
      </button>
      {!readOnly && (
        <div className="chat-limit-dock-acts">
          <SwitchProfile id={id} agent={agent} compact manage={agent === 'codex'} />
          <button type="button" className="btn btn-ghost chat-limit-cancel" onClick={cancel} disabled={busy} aria-label={t('chat.limit.cancel_wait')} title={t('chat.limit.cancel_wait')}>
            <span className="chat-limit-cancel-text">{t('chat.limit.cancel_short')}</span>
            <X size={14} className="chat-limit-cancel-ico" aria-hidden="true" />
          </button>
        </div>
      )}
      {open && (
        <div className="chat-limit-pop" role="dialog" aria-label={t('chat.limit.details_label')}>
          <div className="chat-limit-pop-head">
            <Hourglass size={14} className="chat-limit-ico" aria-hidden="true" />
            <span>{t('chat.limit.waiting')}</span>
          </div>
          {diagnostic && <p>{diagnostic}</p>}
          <div className="chat-limit-when">
            {!guess && <LimitReset id={id} resetAt={resetAt} resumeAt={resumeAt} />}
            {waiting ? (
              <span className="chat-note">{t('chat.limit.terminal_says', { when: waiting })}</span>
            ) : guess ? (
              // 第三方接口多半不说什么时候重置：照实说是试试看，不装作知道
              <span className="chat-note">{t('chat.limit.guess_at', { when })}</span>
            ) : (
              <span className="chat-note">{t('chat.limit.resume_at', { when })}</span>
            )}
          </div>
          <p className="chat-note">{t('chat.limit.keep_open')}</p>
        </div>
      )}
    </div>
  );
}

/** 这一轮因为账号的问题停了（StopFailure 的 error，官方 hooks 文档）：订阅到期 / 欠费、账号被暂停、登录失效、余额不足、额度用完后没在等 */
const ACCOUNT_ERRORS = ['oauth_org_not_allowed', 'account_on_hold', 'billing_error', 'authentication_failed', 'rate_limit', 'quota_expired'];

/** 账号用不了、这一轮停下了：输入框上面一张卡片，可以换个账号接着这段对话 */
function AccountFail({ id, error }) {
  const { t } = useT();
  return (
    <div className="chat-limit is-stopped" role="status">
      <span className="chat-limit-head">
        <TriangleAlert size={15} aria-hidden="true" />
        {t(`chat.limit.fail_${error}`)}
      </span>
      <p className="chat-note">{t('chat.limit.fail_hint')}</p>
      <div className="chat-acts">
        <SwitchProfile id={id} manage />
      </div>
    </div>
  );
}

/** Codex 额度中断时只保留一条提示，原始诊断按需展开。 */
function CodexQuotaOut({ id, error, readOnly }) {
  const { t } = useT();
  const [open, setOpen, popRef] = useDockPop();
  return (
    <div className="chat-limit-dock is-stopped" role="status" ref={popRef}>
      <button type="button" className="chat-limit-dock-trigger" disabled={!error} aria-expanded={open}
        title={t('chat.limit.details_label')} onClick={() => setOpen(v => !v)}>
        <TriangleAlert size={14} className="chat-limit-ico" aria-hidden="true" />
        <strong>{t('chat.limit.compact_head')}</strong>
        {error && <Info size={13} className="chat-limit-dock-info" aria-hidden="true" />}
      </button>
      {!readOnly && <div className="chat-limit-dock-acts">
        <SwitchProfile id={id} agent="codex" compact manage />
      </div>}
      {open && error && <div className="chat-limit-pop" role="dialog" aria-label={t('chat.limit.details_label')}>
        <p>{error}</p>
      </div>}
    </div>
  );
}

function AccountSwitched({ sw, agent = 'agy', id }) {
  useEffect(() => {
    if (id) profileSwitched(id);
  }, [id, sw.to.id]);
  const { t } = useT();
  return (
    <p className="chat-note chat-agyq-done" role="status">
      <UserRound size={14} aria-hidden="true" />
      <span>{t('chat.agyq.switched', { from: profileName(t, sw.from, agent), to: profileName(t, sw.to, agent) })}</span>
    </p>
  );
}

/**
 * /login、/logout：会话所在那台电脑的账号管理，不离开对话页。跟设置页的“账号”是同一套（登录、重新登录、添加、删除），
 * 上面多一行：这段对话在用哪个、换一个接着聊（Claude Code）；Codex 的 ChatGPT / API Key 登录在这里直接做（app-server 的
 * account/login，已经登录时就是换一个登录）；Antigravity（agy）显示当前账号并在支持多账号时列出账号管理。
 */
function AccountsDialog({ id, agent, onClose }) {
  const { t } = useT();
  const client = deviceApi(terminalDevice(id));
  const codex = agent === 'codex';
  const agy = agent === 'agy';
  const [setup] = useLoad(() => (codex ? api.get(`/instances/${id}/chat/setup`).catch(() => ({})) : Promise.resolve(null)), [id, codex]);
  const toast = useToast();
  const codexDone = useCallback(async () => {
    const r = await api.get(`/instances/${id}/chat/setup`).catch(() => null);
    if (r?.switched) profileSwitched(id);
    return r;
  }, [id]);
  const signedIn = useCallback(() => {
    toast(t('chat.codex_login_done'), 'ok');
    onClose();
  }, [toast, t, onClose]);
  return (
    <Modal open wide className={`chat-acct-modal${codex ? ' chat-acct-codex' : agy ? ' chat-acct-agy' : ''}`} onClose={onClose} title={t(codex ? 'chat.accounts_title_codex' : agy ? 'chat.accounts_title_agy' : 'chat.accounts_title')}>
      <SessionAccount id={id} client={client} agent={agent} />
      {codex && (setup ? <CodexLogin id={id} onDone={codexDone} onSuccess={signedIn} again={!setup.login_required} /> : <Skeleton height={60} />)}
      <ProfilesApi value={client}>
        <ProfilesList agent={agent} />
      </ProfilesApi>
      <div className="modal-actions">
        <Button variant="ghost" onClick={onClose}>
          {t('action.close')}
        </Button>
      </div>
    </Modal>
  );
}

/** /skills：会话所在那台电脑上装的技能（跟 AI 助手页“技能”同一套：看内容、删、撤销）+ 这个会话项目里的（只能看），先按这个会话的工具筛 */
function SkillsDialog({ id, agent, onClose }) {
  const { t } = useT();
  return (
    <Modal open wide onClose={onClose} title={t('skills.title')}>
      <SkillsApi value={deviceApi(terminalDevice(id))}>
        <SkillsSection bare initialTool={agent} instance={id} />
      </SkillsApi>
      <div className="modal-actions">
        <Button variant="ghost" onClick={onClose}>
          {t('action.close')}
        </Button>
      </div>
    </Modal>
  );
}

/** 账号弹窗顶上：这段对话在用的 Claude Code 账号，旁边“换个账号”（换了接着同一段对话） */
function SessionAccount({ id, client, agent = 'claude' }) {
  const { t } = useT();
  const base = agent === 'agy' ? '/agy-profiles' : agent === 'codex' ? '/codex-profiles' : '/claude-profiles';
  const [data, , reload] = useLoad(() => Promise.all([client.get(base), api.get(`/instances/${id}`)]).catch(() => null), [id, agent]);
  useEffect(() => {
    const on = () => reload();
    window.addEventListener('ll-profiles-changed', on);
    window.addEventListener(`ll-chat-profile:${id}`, on);
    return () => {
      window.removeEventListener('ll-profiles-changed', on);
      window.removeEventListener(`ll-chat-profile:${id}`, on);
    };
  }, [id, reload]);
  if (!data) return null;
  const [{ profiles, default: def }, inst] = data;
  if (inst.container) return <p className="chat-note">{t('chat.accounts_container')}</p>;
  const cur = profiles.find((p) => p.id === ((agent === 'agy' ? inst.agy_profile : agent === 'codex' ? inst.codex_profile : inst.claude_profile) ?? def));
  return (
    <div className="chat-acct-cur">
      <span className="grow">
        <span className="chat-note">{t('chat.accounts_using')}</span>{' '}
        {cur && (
          <b>
            <KindIcon p={cur} /> {profileName(t, cur, agent)}
          </b>
        )}
      </span>
      <SwitchProfile id={id} agent={agent} />
    </div>
  );
}

/** 读取会话所在电脑上的账号列表与当前会话绑定，并监听切号/配置变更事件。 */
function useSessionProfiles(id, agent = 'claude', enabled = true) {
  const base = agent === 'agy' ? '/agy-profiles' : agent === 'codex' ? '/codex-profiles' : '/claude-profiles';
  const reqKey = `${id}:${base}`;
  const [rev, bump] = useReducer((n) => n + 1, 0);
  const [state, setState] = useState({ data: null, error: null, loading: Boolean(enabled) });
  useEffect(() => {
    if (!enabled) return undefined;
    const on = () => bump();
    window.addEventListener('ll-profiles-changed', on);
    window.addEventListener(`ll-chat-profile:${id}`, on);
    return () => {
      window.removeEventListener('ll-profiles-changed', on);
      window.removeEventListener(`ll-chat-profile:${id}`, on);
    };
  }, [id, enabled]);
  useEffect(() => {
    if (!enabled) return undefined;
    let alive = true;
    setState((prev) => ({ data: prev.data?.__key === reqKey ? prev.data : null, error: null, loading: true }));
    (async () => {
      try {
        const inst = await api.get(`/instances/${id}`);
        if (inst.container) {
          if (alive) setState({ data: { __key: reqKey, inst }, error: null, loading: false });
          return;
        }
        const accounts = await deviceApi(terminalDevice(id)).get(base);
        if (alive) setState({ data: { __key: reqKey, inst, accounts }, error: null, loading: false });
      } catch (error) {
        if (alive) setState({ data: null, error, loading: false });
      }
    })();
    return () => { alive = false; };
  }, [id, base, reqKey, rev, enabled]);
  const reload = useCallback(() => bump(), []);
  return { ...state, reload };
}

function resolveAccountInfo(t, agent, accountData, usage) {
  const { profiles = [], default: def } = accountData?.data?.accounts ?? {};
  const inst = accountData?.data?.inst;
  const curId = inst?.[`${agent}_profile`] ?? def;
  const profile = profiles.find((p) => p.id === curId) ?? null;
  const prefix = agent === 'agy' ? 'aprof' : agent === 'codex' ? 'xprof' : 'cprof';
  return resolveSessionAccount({
    profile,
    usageProfileId: usage?.profile_id ?? null,
    usageAccount: usage?.account ?? null,
    limitsAccount: usage?.limits?.account ?? null,
    limitsPlan: usage?.limits?.plan ?? null,
    builtinLabel: t(`${prefix}.builtin`),
    unnamedLabel: t(agent === 'agy' ? 'aprof.unnamed' : 'cprof.unnamed'),
    apiLabel: t('usage.account_api'),
  });
}

/** “换个账号继续”：这台电脑上另外的账号 / 接口，选了就用它接着同一段对话。
 *  `goOn`（额度用完、账号用不了时）：起来后自动发 continue。`manage`：没有别的账号时也给一个去添加账号的按钮
 *  `compact`：输入框顶眉里的紧凑模式；`subtle`：侧栏账号条里的安静样式；`recommend`：把推荐账号置顶并标出剩余额度（不盲切） */
function SwitchProfile({ id, agent = 'claude', manage, compact = false, subtle = false, recommend = null, canSwitch = true, accountData = null, status = null, current = false }) {
  const goOn = Boolean(useContext(AgentCtx).interrupted) && !current;
  const { t } = useT();
  const confirm = useConfirm();
  const { navigate } = useRouter();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const devices = useDevices();
  const sessionUi = useSessionUi();
  const dev = terminalDevice(id);
  const device = devices.byId(dev);
  const deviceLabel = device ? deviceName(t, device) : dev || t('model.route_local_device');
  const anchor = agent === 'agy' ? 'agy-accounts' : agent === 'codex' ? 'codex-profiles' : 'claude-accounts';
  const nameOf = (p) => profileName(t, p, agent);
  // 侧栏里多个位置复用同一份 accountData，避免展开侧栏时重复发请求。
  const own = useSessionProfiles(id, agent, !accountData);
  const { data, error, reload, loading } = accountData ?? own;
  // 去“账号”页之前先切到会话那台电脑，不然管的是另一台的账号
  const manageAccounts = () => {
    const dev = terminalDevice(id);
    if (dev && devices.multi && dev !== devices.selected) devices.select(dev);
    navigate(`/ai#${anchor}`);
  };
  // 容器里的会话不用看看的账号
  if (data?.inst.container) return null;
  const { profiles = [], default: def } = data?.accounts ?? {};
  const cur = data?.inst[`${agent}_profile`] ?? def;
  const pending = status ? status.next_profile : data?.inst?.chat?.next_profile;
  const next = profiles.find((p) => p.id === pending);
  const defer = !goOn && Boolean((status ?? data?.inst?.chat)?.caps?.route_selection);
  const activeProfile = profiles.find((p) => p.id === cur);
  const others = profiles.filter((p) => p.id !== cur);
  if (recommend?.id) {
    others.sort((a, b) => (a.id === recommend.id ? -1 : b.id === recommend.id ? 1 : 0));
  }
  if (!pending && !loading && !error && !others.length && !manage) return null;
  const pick = async (p) => {
    const scope = defer ? 'model.switch_next_hint' : goOn ? 'xprof.switch_continue' : agent === 'codex' ? 'xprof.switch_confirm_body' : 'model.switch_hint';
    const ok = await confirm({
      title: t('xprof.switch_confirm_title', { name: nameOf(p) }),
      body: agent === 'agy' ? t(scope) : <>
        {t('model.route_target', { device: deviceLabel, route: routeSummary(t, p, agent) })}
        <br /><br />{t(scope)}<br />{t('model.route_context')}
      </>,
      confirm: t(defer ? 'model.switch_next_menu' : 'action.confirm'),
    });
    if (!ok) return;
    setBusy(true);
    try {
      await api.post(`/instances/${id}/chat/switch-profile`, {
        profile: p.id, continue: goOn, after_turn: defer,
        route_revision: p.route_revision,
      });
      profileSwitched(id);
      toast(t(defer ? 'model.switch_next' : goOn ? 'chat.limit.switched' : 'chat.limit.switched_plain', { name: nameOf(p) }), 'ok');
    } catch (e) {
      reload();
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const setDeviceDefault = async (p) => {
    if (!(await confirm({
      title: t('model.route_make_default', { name: nameOf(p) }),
      body: t('model.route_default_hint', { device: deviceLabel, route: routeSummary(t, p, agent) }),
      confirm: t('cprof.make_default'),
    }))) return;
    setBusy(true);
    try {
      await deviceApi(dev).put(`/${agent}-profiles/default`, { id: p.id, route_revision: p.route_revision });
      window.dispatchEvent(new Event('ll-profiles-changed'));
      toast(t('model.route_default_saved', { device: deviceLabel, name: nameOf(p) }), 'ok');
    } catch (e) {
      reload();
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const items = [];
  if (loading) {
    items.push({ label: t('common.loading'), disabled: true });
  } else if (error) {
    items.push({ label: t('chat.limit.switch_retry'), hint: errorText(t, error), onClick: reload });
  } else {
    if (pending) items.push({
      label: t('model.cancel_next', { name: next ? nameOf(next) : pending }),
      onClick: async () => {
        setBusy(true);
        try {
          await api.post(`/instances/${id}/chat/switch-profile`, { profile: pending, cancel: true });
          profileSwitched(id);
        } catch (e) { toast(errorText(t, e), 'error'); } finally { setBusy(false); }
      },
    });
    if (current && activeProfile && agent !== 'agy') {
      items.push({ label: t('model.route_target', { device: deviceLabel, route: nameOf(activeProfile) }), hint: routeSummary(t, activeProfile, agent), disabled: true });
    }
    if (defer && others.length) items.push({ head: t('model.switch_next_menu') });
    else if (!canSwitch && others.length) items.push({ head: t('chat.limit.switch_idle') });
    for (const p of others) {
      items.push({
        icon: (x) => <KindIcon p={p} {...x} />,
        label: nameOf(p),
        hint: agent === 'agy'
          ? (p.id === def ? t('cprof.default') : undefined)
          : [routeSummary(t, p, agent), p.id === def && t('cprof.default'),
            recommend?.id === p.id && recommend.left != null && t('chat.limit.recommended_left', { left: Math.round(recommend.left) })].filter(Boolean).join(' · '),
        disabled: (!canSwitch && !defer) || (p.kind === 'api' && p.key_set === false),
        onClick: () => pick(p),
      });
    }
    if (current && sessionUi && agent !== 'agy') {
      const candidates = profiles.filter((p) => p.route_revision && p.key_set !== false);
      if (candidates.length) {
        items.push('sep', { head: t('model.route_new_scope') });
        for (const p of candidates) {
          items.push({
            label: t('model.route_new', { name: nameOf(p) }),
            onClick: () => sessionUi.newSession({ device: dev, launch: agent, routeProfile: p.id, routeRevision: p.route_revision }),
          });
        }
      }
      const defaultCandidate = next ?? activeProfile;
      if (defaultCandidate?.route_revision && defaultCandidate.key_set !== false && defaultCandidate.id !== def) {
        items.push({ label: t('model.route_make_default', { name: nameOf(defaultCandidate) }), onClick: () => setDeviceDefault(defaultCandidate) });
      }
    }
    // 即使当前是唯一账号，也保留下拉入口，方便添加或编辑配置。
    if (items.length) items.push('sep');
    items.push({ label: t('cprof.manage'), onClick: manageAccounts });
  }
  return (
    <PopMenu
      className={subtle ? 'btn btn-plain chat-side-switch' : compact ? 'btn chat-limit-switch' : 'btn btn-ghost'}
      icon={subtle ? null : UserRound}
      text={current && next ? t('model.switch_next', { name: nameOf(next) }) : current && activeProfile ? nameOf(activeProfile) : t(subtle || compact || !goOn ? 'chat.limit.switch_short' : 'chat.limit.switch')}
      label={t(agent === 'codex' ? (goOn ? 'xprof.switch_continue' : 'xprof.switch_plain_hint') : agent === 'agy' ? (goOn ? 'chat.limit.switch_hint_agy' : 'chat.limit.switch_plain_hint_agy') : goOn ? 'chat.limit.switch_hint' : 'chat.limit.switch_plain_hint')}
      disabled={busy}
      items={items}
    />
  );
}

/** 认出来的确认框换成当前语言：回给后端的还是原文 */
function knownText(t, { kind, path }) {
  return {
    title: t(`chat.known.${kind}_title`),
    body: t(`chat.known.${kind}_body`, { path }),
    option: (label) => (label === KNOWN_DIALOGS[kind] ? t(`chat.known.${kind}_yes`) : label === 'No, exit' ? t(`chat.known.${kind}_no`) : label),
  };
}

/** AskUserQuestion 选择框里自己填的那一项（Claude Code 的“Type something.”）：要带着内容提交，空着回车会让这一轮停掉 */
const isFreeText = (label) => /^(type something|other)[.…]*$/i.test(String(label ?? '').trim());

function TuiDialog({ id, dialog, limit }) {
  const { t } = useT();
  const toast = useToast();
  const [pick, setPick] = useState(dialog?.selected ?? 0);
  const [freeText, setFreeText] = useState('');
  const box = useRef(null);
  const sig = dialog ? `${dialog.title}|${dialog.options.map((o) => o.label).join('|')}` : '';
  // 点一下就锁住，直到屏幕上的选择框换了 / 收走（请求很快返回，框要等下一次抓屏才消失，中间连点会把回车按给下一个界面）
  const lock = useSubmitLock(sig);
  const busy = lock.busy;
  const isLimit = isLimitDialog(dialog);
  const kd = knownDialog(dialog);
  const known = kd ? knownText(t, kd) : null;
  useEffect(() => {
    setPick(dialog?.selected ?? 0);
    setFreeText('');
  }, [sig]);
  const free = dialog ? isFreeText(dialog.options[pick]?.label) : false;
  // 有“自己填”这一项的（AskUserQuestion）：每个选项能“拿来改”，整道题能复制
  const freeAt = dialog && !isLimit && !known ? dialog.options.findIndex((o) => isFreeText(o.label)) : -1;
  const [focusAt, setFocusAt] = useState(0);
  const takeText = (add) => {
    setPick(freeAt);
    setFreeText((cur) => appendText(cur, add));
    setFocusAt((k) => k + 1);
  };
  const realOpts = dialog ? dialog.options.filter((o) => !isFreeText(o.label)).map((o) => ({ label: o.label, description: o.hint })) : [];
  const [trFail, setTrFail] = useState(null);
  useEffect(() => {
    setTrFail(null);
    box.current?.focus();
  }, [sig]);
  const send = (what, body) => {
    setTrFail(null);
    return lock.run(what, () => api.post(`/instances/${id}/chat/dialog`, body)).catch((e) => {
      if (e?.code === 'TRANSLATOR_FAILED') {
        setTrFail({
          error: e?.params?.detail || e?.message || 'failed',
          onRetry: () => send(what, body),
          onSendOriginal: () => send(what, { ...body, bypass_translation: true }),
        });
      } else {
        toast(errorText(t, e), 'error');
      }
    });
  };
  const choose = () => {
    if (free && !freeText.trim()) return;
    send('choose', { index: pick, title: dialog.title, label: dialog.options[pick]?.label ?? '', ...(free ? { text: freeText.trim() } : {}) });
  };
  const cancel = () => send('cancel', {});
  const onKey = (e) => {
    if (busy) {
      if (e.key === 'Enter' || e.key === 'Escape' || e.key === 'ArrowDown' || e.key === 'ArrowUp') e.preventDefault();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      cancel();
    } else if (dialog && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      setPick((p) => Math.max(0, Math.min(dialog.options.length - 1, p + (e.key === 'ArrowDown' ? 1 : -1))));
    } else if (dialog && e.key === 'Enter' && !e.target.closest('button, textarea')) {
      e.preventDefault();
      choose();
    }
  };
  return (
    <div className="chat-scrim">
      <div className="chat-dialog" aria-busy={busy || undefined} data-sent={lock.sent ? '' : undefined} role="dialog" aria-modal="true" aria-label={known?.title || dialog?.title || t('chat.dialog_title')} tabIndex={-1} ref={box} onKeyDown={onKey}>
        {dialog ? (
          <>
            <h3 className="chat-dialog-head">
              <span>{isLimit ? t('chat.limit.title') : (known?.title ?? dialog.title)}</span>
              {freeAt >= 0 && <QuestionTools text={questionText(dialog.title, realOpts)} onFill={realOpts.length ? () => takeText(realOpts.map((o) => `- ${optionText(o)}`).join('\n')) : null} />}
            </h3>
            {known ? <p className="chat-dialog-body">{known.body}</p> : dialog.body.length > 0 && <p className="chat-dialog-body">{dialog.body.join('\n').trim()}</p>}
            {isLimit && (
              <div className="chat-limit-when">
                <LimitReset id={id} />
              </div>
            )}
            {isLimit && limit?.auto_at > 0 && <AutoIn at={limit.auto_at} />}
            <div className="chat-dialog-opts" role="radiogroup">
              {dialog.options.map((o, n) => (
                // eslint-disable-next-line react/no-array-index-key -- 选项按位置对应 TUI 里的顺序
                <div key={n} className="chat-opt-row">
                <button type="button" className="chat-opt" role="radio" aria-checked={pick === n} disabled={busy} onClick={() => setPick(n)} onDoubleClick={() => !isFreeText(o.label) && (setPick(n), send('choose', { index: n, title: dialog.title, label: o.label }))}>
                  <span className="chat-opt-dot" aria-hidden="true" />
                  <span className="chat-opt-text">
                    <b>
                      {isLimit ? limitOption(t, o.label) : known ? known.option(o.label) : isFreeText(o.label) ? t('chat.q_other') : o.label}
                      {o.current && <Check size={13} className="chat-opt-cur" aria-label={t('chat.dialog_current')} />}
                    </b>
                    {isLimit && o.label !== limitOption(t, o.label) && <span className="chat-note">{o.label}</span>}
                    {o.hint && <span className="chat-note">{o.hint}</span>}
                  </span>
                </button>
                {freeAt >= 0 && !isFreeText(o.label) && <OptionEdit disabled={busy} onClick={() => takeText(optionText({ label: o.label, description: o.hint }))} />}
                </div>
              ))}
            </div>
            {free && (
              <AnswerField className="chat-dialog-free" autoFocus focusKey={focusAt} placeholder={t('chat.q_other')} value={freeText} onChange={setFreeText} onSubmit={choose} />
            )}
            {trFail && (
              <TranslatorFailBar
                error={trFail.error}
                onRetry={trFail.onRetry}
                onSendOriginal={trFail.onSendOriginal}
                onDismiss={() => setTrFail(null)}
              />
            )}
            <div className="chat-acts chat-dialog-acts">
              {lock.sent && (
                <span className="chat-ask-sent">
                  <Spinner size={14} /> {t('chat.ask_sent')}
                </span>
              )}
              <Button variant="ghost" onClick={cancel} busy={lock.what === 'cancel'} disabled={busy}>
                {t('action.cancel')}
              </Button>
              <Button onClick={choose} busy={lock.what === 'choose'} disabled={busy || (free && !freeText.trim())}>
                {t('action.confirm')}
              </Button>
            </div>
          </>
        ) : (
          <>
            <h3>{t('chat.dialog_title')}</h3>
            <p className="chat-dialog-body">{t('chat.dialog_unknown')}</p>
            <div className="chat-acts chat-dialog-acts">
              <Button variant="secondary" onClick={cancel} busy={busy}>
                {t('chat.dialog_close')}
              </Button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}

// ---------------- 输入框 ----------------

let attachSeq = 0;

/** 弹出层：贴着输入框上沿往上展开，空间不够时限高或改贴底部工具栏上沿，点外面或按 Esc 关掉 */
function Popover({ onClose, className = '', children, label }) {
  useLayer(true, onClose, { history: touchUi });
  const ref = useRef(null);
  const [boxStyle, setBoxStyle] = useState(null);
  useEffect(() => {
    const away = (e) => e.target?.isConnected && !ref.current?.contains(e.target) && !e.target.closest?.('[data-pop-anchor]') && onClose();
    const esc = (e) => e.key === 'Escape' && onClose();
    document.addEventListener('pointerdown', away);
    document.addEventListener('keydown', esc);
    return () => {
      document.removeEventListener('pointerdown', away);
      document.removeEventListener('keydown', esc);
    };
  }, [onClose]);
  useLayoutEffect(() => {
    const el = ref.current;
    const composer = el?.closest('.chat-composer');
    if (!el || !composer) return undefined;
    const view = composer.closest('.chat-view');
    const measure = () => {
      const compRect = composer.getBoundingClientRect();
      const viewRect = view?.getBoundingClientRect();
      const toolsRect = composer.querySelector('.chat-input-tools')?.getBoundingClientRect();
      const vv = window.visualViewport;
      const next = popoverLayout({
        viewTop: viewRect ? viewRect.top : 0,
        viewportTop: vv?.offsetTop ?? 0,
        viewportHeight: vv?.height ?? window.innerHeight,
        composerTop: compRect.top,
        composerBottom: compRect.bottom,
        toolsTop: toolsRect?.top ?? null,
      });
      setBoxStyle((prev) =>
        prev && prev.maxHeight === next.maxHeight && prev.bottom === next.bottom ? prev : next,
      );
    };
    measure();
    const ro = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null;
    ro?.observe(composer);
    if (view) ro?.observe(view);
    window.addEventListener('resize', measure);
    const vv = window.visualViewport;
    vv?.addEventListener('resize', measure);
    vv?.addEventListener('scroll', measure);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', measure);
      vv?.removeEventListener('resize', measure);
      vv?.removeEventListener('scroll', measure);
    };
  }, []);
  const style = boxStyle
    ? {
        maxHeight: `${boxStyle.maxHeight}px`,
        ...(boxStyle.bottom !== undefined ? { bottom: `${boxStyle.bottom}px` } : {}),
      }
    : undefined;
  return (
    <div ref={ref} className={`chat-pop ${className}`} style={style} role="menu" aria-label={label} {...pressMenu}>
      {children}
    </div>
  );
}

function refreshDraftChoice(id, agent) {
  const device = terminalDevice(id) ?? selectedDevice();
  invalidateDraftModels(device, agent);
  if (device && isLocalDevice(device)) invalidateDraftModels(null, agent);
}

const MODEL_RE = /^[A-Za-z0-9._\-:[\]]{1,80}$/;

function SwarmBoard({ id, channel, onClose }) {
  const { t } = useT();
  const query = channel ? `?channel=${encodeURIComponent(channel)}` : '';
  const { data, error } = usePoll(`/instances/${id}/chat/swarm-board${query}`, { every: 3000 });
  return (
    <Modal open wide showClose title={[t('chat.swarm_board'), channel].filter(Boolean).join(' · ')} onClose={onClose}>
      {error && <p role="alert">{errorText(t, error)}</p>}
      {!data && !error && <p>{t('common.loading')}</p>}
      {data && !data.members && <p>{t(data.remote ? 'chat.swarm_remote' : 'chat.swarm_empty')}</p>}
      {data?.members && (
        <>
          {data.title && <h3>{data.title}</h3>}
          <ul>
            {data.members.map(m => (
              <li key={m.name}><strong>{m.name}</strong> {[m.role, m.model,
                m.stopped ? t('chat.swarm_stopped') : m.waiting && t('chat.swarm_waiting')].filter(Boolean).join(' · ')}</li>
            ))}
          </ul>
          {!data.posts.length && <p>{t('chat.swarm_no_posts')}</p>}
          {data.posts.map((post, i) => (
            <article className="swarm-post" key={post.seq ?? i}>
              <strong>{post.agent}</strong> {!channel && post.channel && <small>#{post.channel} </small>}{post.time && <small>{post.time}</small>}
              <div>{post.text}</div>
            </article>
          ))}
          {data.truncated && <small>{t('chat.swarm_recent')}</small>}
        </>
      )}
    </Modal>
  );
}

/** 模型菜单：Claude Code / Codex / Antigravity 的选项（支持按模型组展示）、服务商的其他模型、自定义模型 ID，下面是这个模型的思考强度。 */
function ModelMenu({ id, status, models, view, onClose }) {
  const { t } = useT();
  const toast = useToast();
  const [busy, setBusy] = useState(null);
  const [custom, setCustom] = useState('');
  const [more, setMore] = useState(false);
  const [effortHelp, setEffortHelp] = useState(false);
  const effortHelpId = useId();
  const { id: agentId, caps } = useContext(AgentCtx);
  // Codex、Claude（stream-json）运行中也能改，下一轮 / 下一次请求起生效；老的 TUI 会话要等这一轮做完
  const live = caps?.live_settings === true && (status?.phase === 'running' || status?.phase === 'approval');
  const idle = status?.phase === 'idle' || live;
  const options = models?.options ?? [];
  // 先在界面上选中（不等请求回来），请求慢（远程线路）时才转圈
  const [pendingModel, setPendingModel] = useState(null);
  const [slow, setSlow] = useState(false);
  const set = async (kind, value) => {
    setBusy(`${kind}:${value}`);
    if (kind === 'model') setPendingModel(value);
    const timer = setTimeout(() => setSlow(true), 600);
    try {
      await api.post(`/instances/${id}/chat/setting`, { kind, value });
      if (kind === 'model' || kind === 'effort') refreshDraftChoice(id, agentId);
      if (kind !== 'model' || !effortsFor(agentId, options.find(o => o.value === value)).length) onClose();
    } catch (e) {
      if (kind === 'model') setPendingModel(pendingModel);
      toast(errorText(t, e), 'error');
    } finally {
      clearTimeout(timer);
      setSlow(false);
      setBusy(null);
    }
  };
  useEffect(() => setPendingModel(null), [status?.model]);
  const curOpt = effortOption(agentId, options, pendingModel ?? view.checked, pendingModel ?? status?.model);
  const efforts = effortsFor(agentId, curOpt);
  const hasPersistent = agentId === 'codex' && efforts.includes('persistent');
  const persistentDetail = hasPersistent ? t('chat.effort_persistent_detail') : '';
  const changedModel = pendingModel && pendingModel !== view.checked;
  const current = !changedModel && efforts.includes(status?.effort) ? status : null;
  const shown = effortShown(current, curOpt, models?.effort_setting);
  const ready = status?.phase === 'idle' || status?.phase === 'running';
  const row = (o) => (
    <button key={o.value} type="button" className="chat-mi" role="menuitemradio" aria-checked={(pendingModel ?? view.checked) === o.value} disabled={!idle || busy != null} onClick={() => set('model', o.value)}>
      <span className="chat-mi-text">
        <span className="chat-mi-label">
          <span className={o.section === 'provider' ? 'mono' : ''}>{o.value === 'default' ? t('chat.model_default') : o.label}</span>
          {o.is_group && <span className="badge chat-mi-group-badge">{t('chat.model_group_badge')}</span>}
        </span>
        {o.min_version && <small className={o.needs_update ? 'chat-warn' : ''}>{t(o.needs_update ? 'chat.model_upgrade' : 'chat.model_min', { version: o.min_version })}</small>}
        {(o.value === 'default' ? o.description && t('chat.model_default_is', { name: o.description }) : o.description) && <small>{o.value === 'default' ? t('chat.model_default_is', { name: o.description }) : o.description}</small>}
      </span>
      {slow && busy === `model:${o.value}` ? <LoaderCircle size={15} className="spin" /> : <Check size={15} className="chat-mi-check" aria-hidden="true" />}
    </button>
  );
  const presets = agentId === 'agy' ? options.filter(isOrchestrator) : [];
  const main = options.filter((o) => o.section === 'main' && !presets.includes(o));
  const mainGroups = groupModelOptions(main);
  const hasGroups = mainGroups.some((g) => g.groupName);
  const older = options.filter((o) => o.section === 'more' && !presets.includes(o));
  const provider = options.filter((o) => o.section === 'provider' && !presets.includes(o));
  const olderOpen = more || older.some((o) => o.value === view.checked);
  return (
    <Popover onClose={onClose} className="chat-pop-right chat-pop-model" label={t('chat.model_pick')}>
      <div className="chat-pop-model-list">
        {presets.length > 0 && <Orchestrators options={presets} selected={pendingModel ?? view.checked}
          disabled={!idle || busy != null} onPick={value => set('model', value)} />}
        <div className="chat-pop-h">
          <span>{t('chat.model')}</span>
          {models?.provider?.name && <span>{models.provider.name}</span>}
        </div>
        {!models && <LoaderCircle size={16} className="spin chat-pop-wait" />}
        {hasGroups
          ? mainGroups.map((g, i) => (
              <div key={g.group ?? g.groupName ?? i} className="chat-pop-group">
                {i > 0 && <div className="chat-pop-sep" />}
                {g.groupName && (
                  <div className="chat-pop-h chat-pop-group-h">
                    <span>{g.groupName}</span>
                  </div>
                )}
                {g.options.map(row)}
              </div>
            ))
          : main.map(row)}
        {older.length > 0 &&
          (olderOpen ? (
            older.map(row)
          ) : (
            <button type="button" className="chat-mi chat-mi-more" onClick={() => setMore(true)}>
              <span className="chat-mi-text">{t('chat.model_older', { n: older.length })}</span>
              <ChevronDown size={14} aria-hidden="true" />
            </button>
          ))}
        {provider.length > 0 && (
          <>
            <div className="chat-pop-sep" />
            <div className="chat-pop-h">
              <span>{t('chat.model_provider')}</span>
            </div>
            <div className="chat-pop-scroll">{provider.map(row)}</div>
          </>
        )}
        <form
          className="chat-pop-custom"
          onSubmit={(e) => {
            e.preventDefault();
            const v = custom.trim();
            if (MODEL_RE.test(v)) set('model', v);
          }}
        >
          <input className="chat-field mono" placeholder={t('chat.model_custom')} value={custom} onChange={(e) => setCustom(e.target.value)} disabled={!idle || busy != null} spellCheck={false} />
          <Button type="submit" variant="secondary" disabled={!idle || busy != null || !MODEL_RE.test(custom.trim())}>
            {t('chat.model_use')}
          </Button>
        </form>
      </div>
      <div className="chat-pop-model-foot">
        <div className="chat-pop-sep" />
        {efforts.length > 0 ? (
          <>
            <div className="chat-pop-h">
              <span>{t('chat.effort_pick')}</span>
              <span>{shown.value ? (shown.isDefault ? t('chat.effort_default_is', { name: t(`chat.effort_${shown.value}`, { defaultValue: shown.value }) }) : t(`chat.effort_${shown.value}`, { defaultValue: shown.value })) : ''}</span>
            </div>
            <div className="chat-effort-options">
              <div className="chat-seg" role="radiogroup" aria-label={t('chat.effort_pick')}>
                {efforts.map((x) => (
                  <button key={x} type="button" role="radio" aria-checked={busy?.startsWith('effort:') ? busy === `effort:${x}` : shown.value === x} data-default={shown.isDefault && shown.value === x ? '' : undefined} disabled={!idle || busy != null} onClick={() => set('effort', x)}>
                    {slow && busy === `effort:${x}` ? <LoaderCircle size={13} className="spin" /> : t(`chat.effort_${x}`, { defaultValue: x })}
                  </button>
                ))}
              </div>
              {hasPersistent && (
                <button type="button" className="chat-effort-help" title={persistentDetail}
                  aria-label={t('chat.effort_persistent_help')} aria-expanded={effortHelp} aria-controls={effortHelpId}
                  onFocus={(e) => { if (e.currentTarget.matches(':focus-visible')) setEffortHelp(true); }}
                  onClick={() => setEffortHelp((open) => !open)}
                  onKeyDown={(e) => { if (e.key === 'Escape' && effortHelp) { e.stopPropagation(); setEffortHelp(false); } }}>
                  <span aria-hidden="true">?</span>
                </button>
              )}
            </div>
            {hasPersistent && <p id={effortHelpId} className="chat-effort-detail" hidden={!effortHelp}>{persistentDetail}</p>}
          </>
        ) : (
          agentId !== 'agy' && <p className="chat-pop-note">{t('chat.effort_none')}</p>
        )}
        {agentId === 'codex' && typeof status?.predictions === 'boolean' && (
          <button type="button" role="menuitem" className="chat-mi" disabled={busy != null}
            onClick={() => set('predictions', status.predictions ? 'off' : 'on')}>
            <Sparkle size={16} aria-hidden="true" />
            {t(status.predictions ? 'chat.predictions_disable' : 'chat.predictions_enable')}
          </button>
        )}
        {agentId === 'codex' && models?.fast && <FastChip id={id} on={!!status?.fast} why={models.fast.why} disabled={!ready} row />}
        {!idle && <p className="chat-pop-note">{t('chat.model_wait')}</p>}
        {live && <p className="chat-pop-note">{t(agentId === 'codex' ? 'chat.model_live_codex' : 'chat.model_live')}</p>}
        {status?.actual_model && <p className="chat-pop-note">{t('chat.model_actual', { model: status.actual_model })}</p>}
      </div>
    </Popover>
  );
}

function ModeMenu({ id, status, onClose, onModeChanged }) {
  const { t } = useT();
  const toast = useToast();
  const { id: agentId } = useContext(AgentCtx);
  // Codex：界面三档 + 助理派活用的两档（任何 Codex 会话都能用，Shift+Tab 只在三档里轮换）
  const choices = agentId === 'codex' ? [...CODEX_MODE_CHOICES, ...CODEX_DISPATCH_MODES] : MODE_CHOICES;
  const [busy, setBusy] = useState(null);
  // Codex 等待确认时也允许切权限：新模式允许的话后端会立刻放行当前卡着的审批
  const ready = status?.phase === 'idle' || status?.phase === 'running' || (agentId === 'codex' && status?.phase === 'approval');
  const set = async (m) => {
    setBusy(m);
    try {
      await api.post(`/instances/${id}/chat/setting`, { kind: 'mode', value: m });
      onModeChanged?.(m);
      onClose();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  return (
    <Popover onClose={onClose} className="chat-pop-left" label={t('chat.mode_pick')}>
      <div className="chat-pop-h">
        <span>{t('chat.mode_pick')}</span>
        <span>Shift+Tab</span>
      </div>
      {choices.map((m) => (
        <button key={m} type="button" className="chat-mi" role="menuitemradio" aria-checked={status?.mode === m} disabled={!ready || busy != null} onClick={() => set(m)}>
          <span className="chat-mi-text">
            <span>{t(`chat.mode_${m}`)}</span>
            <small>{t(agentId === 'agy' && m === 'auto' ? 'asst.mode_hint_agy_auto' : `chat.mode_hint_${m}`)}</small>
          </span>
          {busy === m ? <LoaderCircle size={15} className="spin" /> : <Check size={15} className="chat-mi-check" aria-hidden="true" />}
        </button>
      ))}
      {/* Codex 换权限从下一轮开始算 */}
      {agentId === 'codex' && status?.phase === 'running' && <p className="chat-pop-note">{t('chat.mode_next_turn')}</p>}
    </Popover>
  );
}

/** 以前说过的话（Ctrl+R）：搜索框 + 列表，上下键选、回车或点一下接到输入框里。 */
function InputsMenu({ all, onPick, onClose }) {
  const { t } = useT();
  const [q, setQ] = useState('');
  const [pick, setPick] = useState(0);
  const list = useMemo(() => searchInputs(all, q).slice(0, 100), [all, q]);
  const box = useRef(null);
  useEffect(() => setPick(0), [q]);
  useEffect(() => {
    box.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [pick]);
  const onKey = (e) => {
    if (imeComposing(e)) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || (e.key === 'r' && e.ctrlKey)) {
      // Ctrl+R 再按一下：往更早的找（像命令行）
      e.preventDefault();
      if (list.length) setPick((p) => (p + (e.key === 'ArrowUp' ? -1 : 1) + list.length) % list.length);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (list[pick]) onPick(list[pick].text);
    }
  };
  return (
    <Popover onClose={onClose} className="chat-pop-left chat-inputs" label={t('chat.inputs')}>
      <label className="chat-inputs-search">
        <Search size={14} aria-hidden="true" />
        <input autoFocus={!isTouch()} type="search" value={q} onChange={(e) => setQ(e.target.value)} onKeyDown={onKey} placeholder={t('chat.inputs_search')} aria-label={t('chat.inputs_search')} spellCheck={false} />
      </label>
      <div className="chat-inputs-list" ref={box} role="listbox">
        {list.map((x, n) => (
          <button key={x.text} type="button" role="option" className="chat-inputs-row" aria-selected={n === pick} onPointerMove={() => setPick(n)} onClick={() => onPick(x.text)} title={x.text}>
            <span className="chat-inputs-text">{x.text}</span>
            <small>{x.here ? t('chat.inputs_here') : x.at ? relativeTime(t, x.at) : ''}</small>
          </button>
        ))}
        {!list.length && <p className="chat-note chat-inputs-empty">{t(q.trim() ? 'chat.inputs_no_match' : 'chat.inputs_empty')}</p>}
      </div>
      <div className="chat-pop-h chat-inputs-foot">
        <span>{t('chat.inputs_foot')}</span>
      </div>
    </Popover>
  );
}

/**
 * /resume：这台电脑、这个项目里同一个工具以前的对话，选一个在这里接着（不离开这一页）。
 * 当前这段标出来、不能选；已经开在别的看看会话里的，点了打开那个会话。
 */
/** Codex 的 /goal：目标、状态、用了多少；能暂停、继续、清掉（Codex 自己一轮轮接着做，直到完成） */
function GoalBar({ id, goal }) {
  const { t } = useT();
  const toast = useToast();
  const [busy, setBusy] = useState(null);
  const send = async (arg) => {
    setBusy(arg);
    try {
      await api.post(`/instances/${id}/chat/input`, { text: `/goal ${arg}`, images: [] });
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  const st = goal.status;
  return (
    <div className="chat-goal" data-status={st}>
      <ListTodo size={14} aria-hidden="true" />
      <span className="ellipsis" title={goal.objective}>
        {goal.objective}
      </span>
      <span className="badge">{t(`chat.goal_${st}`, { defaultValue: st })}</span>
      {goal.tokensUsed > 0 && <span className="chat-note">{t('chat.goal_used', { tokens: Math.round(goal.tokensUsed / 1000), min: Math.round((goal.timeUsedSeconds ?? 0) / 60) })}</span>}
      {(st === 'active' || st === 'paused') && (
        <button type="button" className="chat-more" disabled={!!busy} onClick={() => send(st === 'active' ? 'pause' : 'resume')}>
          {t(st === 'active' ? 'chat.goal_pause' : 'chat.goal_resume')}
        </button>
      )}
      <button type="button" className="chat-more" disabled={!!busy} onClick={() => send('clear')} aria-label={t('chat.goal_clear')} title={t('chat.goal_clear')}>
        <X size={13} aria-hidden="true" />
      </button>
    </div>
  );
}

/** Codex 的 /review：审查什么（和 TUI 的菜单一样：未提交的改动、和某个分支比、某个提交、自己写要求） */
function ReviewMenu({ id, onClose }) {
  const { t } = useT();
  const toast = useToast();
  const [busy, setBusy] = useState(null);
  const [ask, setAsk] = useState(null);
  const [val, setVal] = useState('');
  const go = async (key, text) => {
    setBusy(key);
    try {
      await api.post(`/instances/${id}/chat/input`, { text, images: [] });
      onClose();
    } catch (e) {
      toast(errorText(t, e), 'error');
      setBusy(null);
    }
  };
  const wait = (key) => (busy === key ? <LoaderCircle size={15} className="spin" /> : null);
  const opts = [
    ['base', 'chat.review_base', 'chat.review_base_ph'],
    ['commit', 'chat.review_commit', 'chat.review_commit_ph'],
    ['custom', 'chat.review_custom', 'chat.review_custom_ph'],
  ];
  return (
    <Popover onClose={onClose} className="chat-pop-left chat-resume" label={t('chat.review_title')}>
      <div className="chat-pop-h">
        <span>{t('chat.review_title')}</span>
      </div>
      <div className="chat-inputs-list">
        <button type="button" className="chat-mi" disabled={!!busy} onClick={() => go('changes', '/review')}>
          <span className="chat-mi-text">
            <span>{t('chat.review_changes')}</span>
          </span>
          {wait('changes')}
        </button>
        {opts.map(([key, label, ph]) =>
          ask === key ? (
            <form
              key={key}
              className="chat-acts chat-review-ask"
              onSubmit={(e) => {
                e.preventDefault();
                const v = val.trim();
                if (v) go(key, key === 'custom' ? `/review ${v}` : `/review --${key} ${v}`);
              }}
            >
              {/* eslint-disable-next-line jsx-a11y/no-autofocus -- 刚点开要填的就是这个 */}
              <input className="chat-field grow" autoFocus placeholder={t(ph)} value={val} onChange={(e) => setVal(e.target.value)} />
              <Button type="submit" busy={busy === key} disabled={!!busy || !val.trim()}>
                {t('chat.review_go')}
              </Button>
            </form>
          ) : (
            <button
              key={key}
              type="button"
              className="chat-mi"
              disabled={!!busy}
              onClick={() => {
                setAsk(key);
                setVal('');
              }}
            >
              <span className="chat-mi-text">
                <span>{t(label)}</span>
              </span>
            </button>
          ),
        )}
      </div>
    </Popover>
  );
}

function WorktreeMenu({ id, status, onClose }) {
  const { t } = useT();
  const toast = useToast();
  const [data, setData] = useState(null);
  const [busy, setBusy] = useState(null);
  useEffect(() => {
    let alive = true;
    api.get(`/instances/${id}/chat/worktrees`).then(
      (r) => alive && setData(r ?? { items: [] }),
      (e) => alive && setData({ error: e }),
    );
    return () => {
      alive = false;
    };
  }, [id]);
  const run = async (mode, root) => {
    if (busy) return;
    setBusy(root ?? mode);
    if (mode === 'new') startFresh(id, status?.session_id);
    try {
      const r = await api.post(`/instances/${id}/chat/worktree`, root ? { mode, root } : { mode });
      if (mode !== 'open') toast(t('chat.wt_created', { path: r?.cwd ?? '' }), 'ok');
      onClose();
    } catch (e) {
      if (mode === 'new') startFresh(id, null, true);
      toast(errorText(t, e), 'error');
      setBusy(null);
    }
  };
  const running = status?.phase === 'running';
  const items = Array.isArray(data?.items) ? data.items : [];
  const name = (p) => String(p ?? '').split(/[\\/]/).filter(Boolean).slice(-2).join('/');
  const wait = (key) => (busy === key ? <LoaderCircle size={15} className="spin" /> : null);
  const title = t('chat.wt_title');
  return (
    <Popover onClose={onClose} className="chat-pop-left chat-resume" label={title}>
      <div className="chat-pop-h">
        <span>{title}</span>
        {data?.repo && <span className="ellipsis" title={data.repo}>{name(data.repo)}</span>}
      </div>
      {running && <p className="chat-note chat-resume-note">{t('chat.resume_running')}</p>}
      <div className="chat-inputs-list">
        {data === null ? (
          <LoaderCircle size={16} className="spin chat-pop-wait" />
        ) : data.error ? (
          <p className="chat-note chat-inputs-empty">{errorText(t, data.error)}</p>
        ) : !data.available ? (
          <p className="chat-note chat-inputs-empty">{t('chat.wt_no_repo')}</p>
        ) : (
          <>
            <button type="button" className="chat-mi" disabled={running || !!busy || !status?.session_id} onClick={() => run('fork')}>
              <GitFork size={15} aria-hidden="true" />
              <span className="chat-mi-text">
                <span>{t('chat.wt_fork')}</span>
                <small className="ellipsis">{t('chat.wt_fork_hint')}</small>
              </span>
              {wait('fork')}
            </button>
            <button type="button" className="chat-mi" disabled={running || !!busy} onClick={() => run('new')}>
              <Plus size={15} aria-hidden="true" />
              <span className="chat-mi-text">
                <span>{t('chat.wt_new_conv')}</span>
                <small className="ellipsis">{t('chat.wt_new_hint')}</small>
              </span>
              {wait('new')}
            </button>
            {items.length > 0 && <div className="chat-pop-h"><span>{t('chat.wt_existing')}</span></div>}
            {items.map((w) => (
              <button key={w.root} type="button" className="chat-mi chat-resume-row" aria-current={w.current || undefined} disabled={w.current || !w.owner || running || !!busy} onClick={() => run('open', w.root)} title={w.cwd}>
                <span className="chat-mi-text">
                  <span className="ellipsis">{name(w.root)}</span>
                  <small className="ellipsis">{[w.head?.slice(0, 7), !w.owner && t('chat.wt_no_owner')].filter(Boolean).join(' · ')}</small>
                </span>
                {busy === w.root ? <LoaderCircle size={15} className="spin" /> : w.current ? <span className="badge badge-brand">{t('chat.resume_here')}</span> : null}
              </button>
            ))}
          </>
        )}
      </div>
    </Popover>
  );
}

function ResumeMenu({ id, status, onClose }) {
  const { t } = useT();
  const { id: agentId } = useContext(AgentCtx);
  const sessions = useSessions();
  const { navigate } = useRouter();
  const toast = useToast();
  const [workdir, setWorkdir] = useState(() => sessions?.known(id)?.workdir ?? null);
  const [data, setData] = useState(null);
  const [q, setQ] = useState('');
  const [busy, setBusy] = useState(null);
  useEffect(() => {
    if (workdir) return undefined;
    let alive = true;
    api.get(`/instances/${id}`).then(
      (r) => alive && (r?.workdir ? setWorkdir(r.workdir) : setData({ items: [] })),
      (e) => alive && setData({ error: e }),
    );
    return () => {
      alive = false;
    };
  }, [id, workdir]);
  useEffect(() => {
    if (!workdir) return undefined;
    let alive = true;
    deviceApi(terminalDevice(id))
      // 按工具在电脑上筛：以前取最近 50 个（各工具混在一起）再在这里筛，常用另一个工具时这里就只剩几个
      .get(`/history?workdir=${encodeURIComponent(workdir)}&agent=${encodeURIComponent(agentId)}&limit=200`)
      .then(
        (r) => alive && setData(r ?? { items: [] }),
        (e) => alive && setData({ error: e }),
      );
    return () => {
      alive = false;
    };
  }, [id, workdir, agentId]);
  const running = status?.phase === 'running';
  const isHere = (c) => c.instance_id === id || (status?.session_id && c.id === status.session_id);
  const words = q.trim().toLowerCase();
  const list = (Array.isArray(data?.items) ? data.items : []).filter((c) => c.agent === agentId && (!words || [c.title, c.last, c.branch].filter(Boolean).join('\n').toLowerCase().includes(words)));
  const go = async (c) => {
    if (isHere(c) || busy) return;
    if (c.instance_id) {
      onClose();
      navigate(`/s/${c.instance_id}`);
      return;
    }
    setBusy(c.id);
    startFresh(id, status?.session_id, false, { to: c.id, title: c.title });
    try {
      await api.post(`/instances/${id}/chat/input`, { text: `/resume ${c.id}`, images: [] });
      onClose();
    } catch (e) {
      startFresh(id, null, true);
      toast(errorText(t, e), 'error');
      setBusy(null);
    }
  };
  return (
    <Popover onClose={onClose} className="chat-pop-left chat-resume" label={t('chat.resume_title')}>
      <div className="chat-pop-h">
        <span>{t('chat.resume_title')}</span>
        {workdir && <span className="ellipsis" title={workdir}>{workdir.split(/[\\/]/).filter(Boolean).pop()}</span>}
      </div>
      {(Array.isArray(data?.items) ? data.items.length : 0) > 6 && (
        <label className="chat-inputs-search">
          <Search size={14} aria-hidden="true" />
          <input autoFocus={!isTouch()} type="search" value={q} onChange={(e) => setQ(e.target.value)} placeholder={t('chat.resume_search')} aria-label={t('chat.resume_search')} spellCheck={false} />
        </label>
      )}
      {running && <p className="chat-note chat-resume-note">{t('chat.resume_running')}</p>}
      <div className="chat-inputs-list">
        {data === null ? (
          <LoaderCircle size={16} className="spin chat-pop-wait" />
        ) : data.error ? (
          <p className="chat-note chat-inputs-empty">{errorText(t, data.error)}</p>
        ) : !list.length ? (
          <p className="chat-note chat-inputs-empty">{t(words ? 'chat.inputs_no_match' : 'chat.resume_empty')}</p>
        ) : (
          list.map((c) => {
            const here = isHere(c);
            const other = !here && c.instance_id;
            return (
              <button key={c.id} type="button" className="chat-mi chat-resume-row" aria-current={here || undefined} disabled={here || (running && !other) || (busy && busy !== c.id)} onClick={() => go(c)} title={c.last || c.title}>
                <span className="chat-mi-text">
                  <span className="ellipsis">{c.title}</span>
                  <small className="ellipsis">
                    {[c.branch, c.last].filter(Boolean).join(' · ')}
                  </small>
                </span>
                {busy === c.id ? (
                  <LoaderCircle size={15} className="spin" />
                ) : here ? (
                  <span className="badge badge-brand">{t('chat.resume_here')}</span>
                ) : other ? (
                  <span className="badge" title={t('chat.resume_other_hint')}>
                    <ExternalLink size={11} aria-hidden="true" /> {t('chat.resume_other')}
                  </span>
                ) : c.live ? (
                  <span className="badge badge-warn" title={t('hist.live')}>{t('hist.live_badge')}</span>
                ) : (
                  <small className="chat-resume-when">{relativeTime(t, c.updated_at)}</small>
                )}
              </button>
            );
          })
        )}
      </div>
    </Popover>
  );
}

/** `2.1.310` 这样的版本号不低于 min（不知道版本时当作够新，服务端还会再查） */
function versionAtLeast(v, min) {
  if (!v) return true;
  const p = String(v).split('.').map((x) => parseInt(x, 10));
  if (p.length < 3 || p.some(Number.isNaN)) return true;
  for (let i = 0; i < 3; i++) if (p[i] !== min[i]) return p[i] > min[i];
  return true;
}

/**
 * Codex 的快速模式开关（和 `/fast` 一样，下一轮起生效）。`why`：这个账号、模型开不了的原因（provider / login / model），
 * 关着时点了只说原因（手机上没有悬停提示）；已经开着的照样能关
 */
function FastChip({ id, on, why, disabled, row = false }) {
  const { t } = useT();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const blocked = !on && why;
  const title = blocked ? t('chat.fast_no', { why: t(`error:reason.fast_${why}`) }) : t(on ? 'chat.fast_off_hint' : 'chat.fast_on_hint');
  const click = async () => {
    if (blocked) {
      toast(title);
      return;
    }
    setBusy(true);
    try {
      await api.post(`/instances/${id}/chat/setting`, { kind: 'fast', value: on ? 'off' : 'on' });
      toast(t(on ? 'chat.fast_now_off' : 'chat.fast_now_on'));
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  if (row)
    return (
      <button type="button" className="chat-mi chat-mi-fast" role="switch" aria-checked={on} data-blocked={blocked ? '' : undefined} disabled={disabled || busy} onClick={click} title={title}>
        <span className="chat-mi-text">
          <span>{t('chat.fast')}</span>
          <small>{t(on ? 'chat.fast_row_on' : 'chat.fast_row_off')}</small>
        </span>
        {busy ? <LoaderCircle size={15} className="spin" aria-hidden="true" /> : <Rabbit size={15} className="chat-mi-check" aria-hidden="true" />}
      </button>
    );
  return (
    <button type="button" className="btn btn-plain chat-chip chat-chip-fast" data-on={on ? '' : undefined} data-blocked={blocked ? '' : undefined} aria-pressed={on} disabled={disabled || busy} onClick={click} title={title}>
      {busy ? <LoaderCircle size={14} className="spin" aria-hidden="true" /> : <Rabbit size={14} aria-hidden="true" />}
      <span className="ellipsis">{t('chat.fast')}</span>
    </button>
  );
}

/** 上下文用量的小圆环（点开右侧的“用量”） */
function ContextRing({ used, window: win, compact, onClick }) {
  const { t } = useT();
  if (!used) return null;
  const { at, total, p, pct, level } = contextGauge(used, win, compact);
  if (!total) {
    const label = t('chat.context_ring_unknown', { used: tokens(used) });
    return (
      <button type="button" className="btn btn-plain chat-ring" data-level="low" onClick={onClick} aria-label={label} title={label}>
        <span>{tokens(used)}</span>
      </button>
    );
  }
  const label = t(at ? 'chat.context_ring_compact' : 'chat.context_ring', { pct, used: tokens(used), total: tokens(total) });
  return (
    <button type="button" className="btn btn-plain chat-ring" data-level={level} onClick={onClick} aria-label={label} title={label}>
      <svg viewBox="0 0 36 36" width="16" height="16" aria-hidden="true">
        <circle cx="18" cy="18" r="14" fill="none" stroke="var(--line)" strokeWidth="5" />
        <circle cx="18" cy="18" r="14" fill="none" stroke="currentColor" strokeWidth="5" strokeDasharray={`${(88 * p).toFixed(1)} 88`} transform="rotate(-90 18 18)" />
      </svg>
      {/* 只有圆环时像在转圈加载，写上百分比 */}
      <span>{pct}%</span>
    </button>
  );
}

const QUEUE_FIRST_KEY = 'looklook.codex-queue-first';

/** 把光标放进对话输入框；别处正在输入（另一个输入框、弹窗）时不抢。 */
function claimFocus(el) {
  if (!el || el.disabled || !el.offsetParent) return;
  const a = shownFocus();
  const elsewhere = a && a !== el && !el.closest('.chat-composer')?.contains(a) && (a.matches?.('input, textarea, select, [contenteditable="true"]') || a.closest?.('[role="dialog"]'));
  if (!elsewhere) el.focus({ preventScroll: true });
}

// 只是打开网页的命令
const LINKS = {
  release_notes: 'https://docs.claude.com/en/release-notes/claude-code',
  upgrade: 'https://claude.ai/upgrade',
  privacy: 'https://claude.ai/settings/data-privacy-controls',
};

function RelayNotice({ relay, state, openSession }) {
  const source = relay.steps?.at(-1);
  const name = AGENT_NAMES[source?.agent];
  const failed = relay.pending && state === 'failed';
  const sending = relay.pending && state === 'sending';
  const title = !source ? '已引用历史会话'
    : failed ? '前情未送达，重发时会再次附上'
    : sending ? `正在发送 ${name} 的前情`
    : relay.pending ? `下一条消息将附上 ${name} 的前情`
    : `已附上 ${name} 的前情`;
  return (
    <details className="relay-notice" data-state={failed ? 'failed' : relay.pending ? 'pending' : 'sent'}>
      <summary>
        {sending ? <LoaderCircle size={15} className="spin" aria-hidden="true" />
          : failed ? <TriangleAlert size={15} aria-hidden="true" />
          : source ? <LaunchIcon launch={source.agent} size={15} mono /> : <History size={15} aria-hidden="true" />}
        <span aria-live="polite">{title}</span>
        <ChevronDown size={14} aria-hidden="true" />
      </summary>
      <div className="relay-sources">
        {source && <p>随消息附上原对话最近的内容（最多 6 条）。{relay.pending && '命令不会触发发送。'}</p>}
        {relay.steps?.map(step => openSession ? (
          <button type="button" key={step.id} onClick={() => openSession(step.id)}>
            <LaunchIcon launch={step.agent} mono size={16} />
            {AGENT_NAMES[step.agent]}
            <span>查看原对话</span><ChevronRight size={14} aria-hidden="true" />
          </button>
        ) : <p key={step.id}>{AGENT_NAMES[step.agent]}</p>)}
        {!!relay.labels?.length && <p>引用自 {relay.labels.join(' · ')}</p>}
      </div>
    </details>
  );
}

function HandoffDialog({ launch, device, handoff, onClose }) {
  const { t } = useTranslation();
  const client = deviceApi(device);
  const [profile, setProfile] = useState(null);
  const [form, patch] = useState({});
  const ProfilePick = { claude: ClaudeProfilePick, codex: CodexProfilePick, agy: AgyProfilePick }[launch];
  const { picker, model, effort, modelTouched, effortTouched, loadingModels } = useDraftModelPicker({
    client, device, launch, profile, pickModel: true, form, patch,
  });
  const submit = () => handoff.onPick({
    launch,
    device,
    profile,
    model,
    preset: firstModelPreset(launch, model, effort, modelTouched, effortTouched),
    onDone: onClose,
  });
  return (
    <Modal open showClose className="handoff-modal" title="换人接下一棒" onClose={() => !handoff.busy && onClose()}>
      <div className="handoff-target">
        <span className={`draft-mark draft-mark-${launch}`} aria-hidden="true">
          <LaunchIcon launch={launch} size={20} />
        </span>
        <div className="handoff-target-info">
          <div className="handoff-target-name">{AGENT_NAMES[launch]}</div>
          <div className="handoff-target-sub">同目录新建会话并附上最近上下文，原会话将停止并关闭</div>
        </div>
      </div>
      <div className="handoff-options">
        <ProfilePick client={client} device={device} value={profile} onChange={setProfile} className="draft-chip draft-account" />
        {picker}
      </div>
      <p className="handoff-foot-note">权限跟随这台电脑的系统设置。</p>
      <div className="modal-actions">
        <Button variant="ghost" disabled={handoff.busy} onClick={onClose}>
          {t('action.cancel')}
        </Button>
        <Button busy={handoff.busy} disabled={handoff.disabled || loadingModels} onClick={submit}>
          新建并接棒
        </Button>
      </div>
    </Modal>
  );
}

function Composer({ suggestedReply, rules, onRelayState, refsList, setRefsList, relay, markSent, handoff = null, id, active, status, phase, touch, online, offline, models, refreshModels, usage, items, onAction, onSide, sideOpen, onModeChanged = null, topBanner = null, messageReply = false }) {
  const [dialog, setDialog] = useState(null);
  const [reactorOn] = useReactor();
  const confirm = useConfirm();
  const sessionsCtx = useSessions();
  // 远程连接断着、恢复中：草稿照写，发送等连上（不排队自动发，docs/REMOTE_UX_2026-11-07.md 决定 2），只看这台电脑
  const dev = terminalDevice(id) ?? selectedDevice();
  const conn = useDeviceConn(dev);
  const waiting = connManaged && !isOnline(conn);
  const { t } = useT();
  // 权限模式只有 Claude Code 有；模型、思考强度、上下文用量按工具的能力（caps）显示
  const { id: agentId, caps } = useContext(AgentCtx);
  const previousRoute = useRef(null);
  useEffect(() => {
    if (previousRoute.current?.id === id && previousRoute.current.target && !status?.next_profile) profileSwitched(id);
    previousRoute.current = { id, target: status?.next_profile };
  }, [id, status?.next_profile]);
  const toast = useToast();
  const [draftEditor] = useState(() => chatDrafts.open(id));
  const [draftNotice, setDraftNotice] = useState(draftEditor.notice);
  const [text, setText] = useState(draftEditor.text);
  const [selected, setSelected] = useState(draftEditor.skills);
  const latestSkills = useRef(selected);
  latestSkills.current = selected;
  const sendingSkills = useRef([]);
  const uploads = useMemo(() => new UploadStore(id), [id]);
  const tasks = useSyncExternalStore(uploads.subscribe, uploads.getSnapshot);
  useEffect(() => () => uploads.cancelWhere((task) => task.state !== 'done'), [uploads]);
  const [attachments, setFiles] = useState([]);
  const [composing, setComposing] = useState(false);
  const [manualStop, setManualStop] = useState(null);
  const interruptLock = useRef(null);
  const sources = useMemo(() => attachments.map((f) => f.preview), [attachments]);
  const previews = usePreviewUrls(sources);
  const files = useMemo(() => attachments.map((f, i) => ({ ...attachmentState(f, tasks), url: previews[i] })), [attachments, previews, tasks]);
  const [viewImg, setViewImg] = useState(null);
  const [sending, setSending] = useState(false);
  // 同步防重入锁：防止 React 状态尚未渲染时（双击/连击/Enter 与点击重叠）并发发两遍同一条消息
  const sendLock = useRef(false);
  // 幂等键：网络超时误报失败后重发同一内容时复用，服务端直接去重不再双发
  const pendingClientId = useRef(null);
  const pendingSig = useRef('');
  const [unconfirmed, setUnconfirmed] = useState(null);
  // 立即发送：同步锁（连点两下只发一次，状态还没渲染出来时也挡得住）+ 转圈
  const nowLock = useRef(false);
  const [nowBusy, setNowBusy] = useState(false);
  // 停手 0.3 秒存一次；页面要被收起、关掉时马上存
  // 正在发送的那段：输入框已经清空，但确认送到之前存着的仍是它（发送途中页面被回收也不丢）
  const inflight = useRef('');
  const mounted = useRef(false);
  const latest = useRef(text);
  latest.current = text;
  const flushDraft = useCallback(() => {
    const value = latest.current;
    const skills = latestSkills.current;
    const result = draftEditor.save(value || inflight.current, value || skills.length ? skills : sendingSkills.current);
    if (mounted.current) setDraftNotice(result);
  }, [draftEditor]);
  useEffect(() => {
    const timer = setTimeout(flushDraft, 300);
    return () => clearTimeout(timer);
  }, [flushDraft, text, selected]);
  useEffect(() => {
    sweepExpiredDrafts();
    mounted.current = true;
    const onHide = () => document.visibilityState === 'hidden' && flushDraft();
    const onStorage = e => {
      if (!e.key || e.key === draftEditor.key) flushDraft();
    };
    window.addEventListener('storage', onStorage);
    window.addEventListener('pagehide', flushDraft);
    document.addEventListener('visibilitychange', onHide);
    return () => {
      window.removeEventListener('storage', onStorage);
      window.removeEventListener('pagehide', flushDraft);
      document.removeEventListener('visibilitychange', onHide);
      mounted.current = false;
      flushDraft();
    };
  }, [draftEditor, flushDraft, messageReply]);

  const resolveDraft = async useSaved => {
    const notice = draftNotice;
    const label = t(useSaved ? 'chat.draft_use_saved' : 'chat.draft_use_here');
    const replaced = useSaved ? { text, skills:selected } : notice.saved;
    if (!await confirm({
      title: label,
      body: <><p>{t('chat.draft_replace_hint')}</p>
        <pre style={{whiteSpace:'pre-wrap', overflowWrap:'anywhere', maxHeight:'36vh', overflow:'auto'}}>
          {withSkills(replaced.text, replaced.skills, agentId) || t('chat.draft_empty')}
        </pre></>,
      confirm: label,
    })) return;
    if (!mounted.current || latest.current !== text || latestSkills.current !== selected || sendLock.current) return;
    if (useSaved) {
      const saved = draftEditor.accept(notice);
      if (saved) {
        latest.current = saved.text;
        latestSkills.current = saved.skills;
        setText(saved.text);
        setSelected(saved.skills);
      }
    } else draftEditor.save(text, selected, notice);
    setDraftNotice(draftEditor.notice);
  };
  const [menu, setMenu] = useState(null);
  const [handoffLaunch, setHandoffLaunch] = useState(null);
  useEffect(() => {
    if (menu === 'model' && agentId === 'claude') refreshModels();
  }, [menu, agentId, refreshModels]);
  const [dropping, setDropping] = useState(false);
  const area = useRef(null);
  const picker = useRef(null);
  const draftOnly = !status || (phase === 'detached' && status.reason === 'starting') ||
    (offline && (phase === 'idle' || phase === 'running'));
  const disabled = offline || phase === 'tui' || phase === 'approval' || phase === 'detached';
  const running = phase === 'running';
  const view = modelView(status, models?.options ?? []);
  // 思考强度：没改过时显示这个模型的默认强度（淡一点）
  const chipOpt = effortOption(agentId, models?.options ?? [], view.checked, status?.model);
  const chipEffort = effortShown(status, chipOpt, models?.effort_setting);
  const bg = backgroundCounts(status);
  const lastMeasure = useRef({ text: null, width: 0, maxH: 0 });
  const syncHeight = useCallback((force = false) => {
    const el = area.current;
    if (!el) return;
    const vvH = window.visualViewport?.height || window.innerHeight || 700;
    const kb = touch && vvH < (window.innerHeight || vvH) - 100;
    const maxH = touch
      ? kb
        ? Math.max(76, Math.min(124, Math.round(vvH * 0.25)))
        : Math.max(96, Math.min(160, Math.round(vvH * 0.28)))
      : Math.max(120, Math.min(260, Math.round(vvH * 0.35)));
    const width = el.clientWidth;
    if (!width) return;
    const val = el.value;
    if (!force && lastMeasure.current.text === val && lastMeasure.current.width === width && lastMeasure.current.maxH === maxH) return;
    lastMeasure.current = { text: val, width, maxH };
    const scroll = el.scrollTop;
    el.style.height = 'auto';
    const nextH = Math.min(el.scrollHeight, maxH);
    el.style.height = `${nextH}px`;
    // 窄分栏和键盘弹起时，CSS 上限可能比 maxH 还低；中间编辑保留原阅读位置。
    const overflows = el.scrollHeight > el.clientHeight;
    el.style.overflowY = overflows ? 'auto' : 'hidden';
    if (overflows) el.scrollTop = el.selectionStart === val.length ? el.scrollHeight : scroll;
  }, [touch]);
  useLayoutEffect(() => {
    if (active) syncHeight();
  }, [text, active, syncHeight]);
  useLayoutEffect(() => {
    const el = area.current;
    if (!active || !el) return undefined;
    const vv = window.visualViewport;
    let width = el.clientWidth;
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(() => {
      if (width !== el.clientWidth) {
        width = el.clientWidth;
        syncHeight();
      } else if (el.selectionStart === el.value.length && el.scrollHeight > el.clientHeight) {
        // 软键盘先触发 visualViewport，再由外层布局收紧实际高度；别把最后一行留在下面。
        el.scrollTop = el.scrollHeight;
      }
    }) : null;
    observer?.observe(el);
    vv?.addEventListener('resize', syncHeight);
    return () => {
      observer?.disconnect();
      vv?.removeEventListener('resize', syncHeight);
    };
  }, [active, syncHeight]);
  // 外面（斜杠命令）要打开模型菜单
  useEffect(() => {
    const open = () => setMenu('model');
    window.addEventListener(`ll-chat-model:${id}`, open);
    return () => window.removeEventListener(`ll-chat-model:${id}`, open);
  }, [id]);
  // 外面（会话接不上时的“接以前的对话”）要打开以前的对话
  useEffect(() => {
    const open = () => setMenu('resume');
    window.addEventListener(`ll-chat-resume:${id}`, open);
    return () => window.removeEventListener(`ll-chat-resume:${id}`, open);
  }, [id]);
  // 电脑上：打开会话、切回这个标签、输入框从不可用变成可用（刚连上、等选择的框关掉了）时，光标放进输入框。
  // 以前只在切换的那一刻试一次，那时对话还没加载完、输入框还不可用，焦点就落空了。
  // 别处正在输入（侧栏搜索、弹窗里的框）时不抢。
  useEffect(() => {
    if (!active || disabled || touch) return undefined;
    const timer = setTimeout(() => {
      if (!document.activeElement?.matches('[data-quote-note]') && document.getSelection()?.isCollapsed) claimFocus(area.current);
    }, 30);

    return () => clearTimeout(timer);
  }, [active, disabled, touch]);
  // 换成了新会话（/new、/clear）：回到空的首页，光标放回输入框。发出命令时输入框暂时不可用，焦点已经丢了，等能用了再放
  const sid = status?.session_id ?? null;
  const seenSid = useRef(sid);
  useEffect(() => {
    if (!sid || disabled || sid === seenSid.current) return;
    const was = seenSid.current;
    seenSid.current = sid;
    if (was && !touch) requestAnimationFrame(() => area.current?.focus());
  }, [sid, disabled]);
  // “文件”标签里点了“填进输入框”：接在已经写的后面（中间空一格），光标放到最后
  useEffect(() => {
    const ins = (e) => {
      const add = e?.detail ?? '';
      if (!add) return;
      setText((cur) => (cur && !/\s$/.test(cur) ? `${cur} ${add}` : `${cur}${add}`));
      requestAnimationFrame(() => {
        const el = area.current;
        if (!el) return;
        el.focus();
        el.setSelectionRange(el.value.length, el.value.length);
      });
    };
    // “文件”页的“发给对话”：打开会话前记下的（shared/chatInsert.js）
    const take = () => ins({ detail: takeChatInsert(id) });
    take();
    window.addEventListener(`ll-chat-insert:${id}`, ins);
    window.addEventListener(`ll-chat-pending:${id}`, take);
    return () => {
      window.removeEventListener(`ll-chat-insert:${id}`, ins);
      window.removeEventListener(`ll-chat-pending:${id}`, take);
    };
  }, [id]);
  // 外面（空白对话里的常用开头）要把一句话填进输入框
  useEffect(() => {
    const fill = (e) => {
      if (e.detail?.restoredFiles) {
        // Reuse completed uploads on this instance. Only unfinished files need another upload.
        const restored = e.detail.restoredFiles.map(f => f.path ? f : enqueueAttachment(uploads, f));
        setFiles(prev => [...prev, ...restored].slice(0, ATTACH_MAX));
        if (e.detail.skills?.length) setSelected(e.detail.skills);
        if (e.detail.text) setText(e.detail.text);
      } else setText(e.detail ?? '');
      requestAnimationFrame(() => area.current?.focus());
    };
    window.addEventListener(`ll-chat-fill:${id}`, fill);
    return () => window.removeEventListener(`ll-chat-fill:${id}`, fill);
  }, [id, uploads]);
  // 划词评论（SelectionActions）挂过来的引用：发送时拼在正文前面
  const [quotes, setQuotes] = useState([]);
  // 评论多了别挤掉对话：每条平时只占一行（序号 + 原文 + 评论），正在写的那条才展开；整组还能收成一行
  const [quoteOpen, setQuoteOpen] = useState(null);
  const [quotesFold, setQuotesFold] = useState(false);
  useEffect(() => {
    const on = (e) => {
      if (!e.detail?.quote) return;
      const key = ++attachSeq;
      setQuotes((q) => [...q, { key, quote: e.detail.quote, alignment: e.detail.alignment, note: e.detail.note ?? '', range: e.detail.range ?? null }]);
      setQuotesFold(false);
      setQuoteOpen(e.detail.focus === 'note' ? key : null);
      // 评论：光标放到这条的评论框里；问这段：放到输入框里
      requestAnimationFrame(() => {
        const note = e.detail.focus === 'note' && document.querySelector(`[data-quote-note="${id}:${key}"]`);
        if (note) note.scrollIntoView({ block: 'nearest' });
        claimFocus(note || area.current);
      });
    };
    // 点原文里的序号：跳到这条的评论框
    const focus = (e) => {
      setQuotesFold(false);
      setQuoteOpen(e.detail);
      requestAnimationFrame(() => {
        const note = document.querySelector(`[data-quote-note="${id}:${e.detail}"]`);
        if (!note) return;
        note.scrollIntoView({ block: 'nearest' });
        claimFocus(note);
      });
    };
    window.addEventListener(`ll-chat-quote:${id}`, on);
    window.addEventListener(`ll-chat-quote-focus:${id}`, focus);
    return () => {
      window.removeEventListener(`ll-chat-quote:${id}`, on);
      window.removeEventListener(`ll-chat-quote-focus:${id}`, focus);
    };
  }, [id]);
  // 原文里的高亮和序号跟着这里的列表走
  useEffect(() => {
    setQuoteMarks(id, quotes.map((q, i) => ({ key: q.key, n: i + 1, range: q.range })).filter((m) => m.range));
  }, [id, quotes]);
  useEffect(() => () => setQuoteMarks(id, []), [id]);
  // 回到输入框（Enter/Esc 写完、或自己点回去）：正在写的那条收回一行
  useEffect(() => {
    const el = area.current;
    if (!el || quoteOpen == null) return undefined;
    const fold = () => setQuoteOpen(null);
    el.addEventListener('focus', fold);
    return () => el.removeEventListener('focus', fold);
  }, [quoteOpen]);
  // 普通附件留在会话附件目录，超过模型限制的文件经确认后写到工作目录。
  const addFiles = async (list) => {
    if (sendLock.current) return;
    const room = Math.max(0, ATTACH_MAX - files.length);
    if (list.length > room) toast(t('chat.attach_too_many', { n: ATTACH_MAX }), 'error');
    const selected = Array.from(list).slice(0, room);
    if (!selected.length) return;
    if (selected.some((file) => !file.localPath && file.size > attachmentLimit(agentId, file)) && !(await confirmLargeFiles(selected, confirm, t, agentId))) return;
    const added = selected.map((file) => enqueueAttachment(uploads, attachment(file, caps.images !== false, agentId)));
    setFiles((prev) => [...prev, ...added]);
  };
  const removeFiles = (items) => {
    const keys = new Set(items.map((f) => f.key));
    uploads.cancelWhere((task) => keys.has(task.key));
    setFiles((prev) => prev.filter((x) => !keys.has(x.key)));
  };
  const drop = useFileDrop({
    scope: id, local: localTarget(terminalDevice(id), sessionsCtx?.known(id)?.container),
    busy: disabled || sending, addFiles, toast, t, setDropping,
  });
  const uploading = drop.checking || files.some((f) => !f.path);
  const imageFiles = useMemo(() => files.filter((f) => f.image && f.url), [files]);
  const viewIdx = viewImg != null ? imageFiles.findIndex((f) => f.key === viewImg) : -1;
  const tr = useTranslator();
  const [translatingInput, setTranslatingInput] = useState(null);
  const [trFail, setTrFail] = useState(null);
  useEffect(() => {
    setTrFail(null);
  }, [id]);
  // 用户修改输入框后自动清空旧的翻译失败快照，防止误发旧内容
  useEffect(() => {
    if (trFail && text.trim() !== trFail.typed) {
      setTrFail(null);
    }
  }, [text, trFail]);
  // now：Claude Code 的“立即发送”（Ctrl+Enter）。不带 now 时运行中发的是排队
  // later：Codex 的 Tab，排到这一轮之后作为下一轮发出（不插话）
  const send = async (now = false, later = false, overrideText = null, bypassTranslation = false) => {
    setTrFail(null);
    const typed = (overrideText ?? text).trim();
    if (pickerIssue || skillPicker.visible || (selected.length && /^[!/]/.test(typed))) return;
    const { images, docs } = attachmentPaths(files, agentId);
    const extra = docs.length > 0 || quotes.length > 0;
    if (sendLock.current || (!typed && !selected.length && !images.length && !extra && !now) || sending || uploading || disabled || waiting) return;
    // 界面自己能做的命令（/model、/resume、/context……）不送进去
    const action = !images.length && !extra && slashAction(typed, agentId);
    if (action) {
      setText('');
      menuFor(action, typed);
      return;
    }
    // /btw、/side 问题：在右边的旁聊里问（不进对话、不打断这一轮）；只打命令不带问题的在上面 slashAction 里打开旁聊
    const btwQ = !images.length && !extra && typed.match(/^\/(?:btw|side)\s+([\s\S]+)/i)?.[1]?.trim();
    if (btwQ) {
      setText('');
      rememberInput(typed);
      askSide(id, btwQ, t, toast, sideOf(id).quote);
      onSide('btw');
      return;
    }
    // Codex 的 /review（不带参数）：先选审查什么
    if (agentId === 'codex' && !images.length && !extra && typed.toLowerCase() === '/review') {
      setText('');
      setMenu('review');
      return;
    }
    // 引用在前、附件路径在后，拼成一句发出去
    const sourceQuotes = agentId === 'claude' && tr?.enabled ? [] : undefined;
    const message = extra ? composeMessage(typed, quotes, docs, sourceQuotes) : typed;
    const rulePrefix = agentId === 'claude' && tr?.enabled ? 'Chat instructions:' : t('ct.rulePrefix');
    const body = withSkills(rules && !/^[!/]/.test(typed) ? withInstructions(message, rules, rulePrefix) : message, selected, agentId);
    const sentQuotes = quotes;
    const sendNowFlag = Boolean(now && canNow);
    const sendLaterFlag = Boolean(!sendNowFlag && later && canLater);
    const referenced = refsList.map(r => r.logical_id);
    const handoff = /^[!/]/.test(body.trimStart()) ? undefined : relay.pending || undefined;
    const sig = JSON.stringify([body, images, sendNowFlag, sendLaterFlag, referenced, handoff]);
    const clientId = pendingSig.current === sig && pendingClientId.current
      ? pendingClientId.current
      : newSubmitId();
    pendingSig.current = sig;
    pendingClientId.current = clientId;
    setManualStop(null);
    sendLock.current = true;
    // 通知权限不在这里申请：等第一次需要确认、或者跑完一轮长任务时说清楚为什么再问（ChatTips.jsx 的 NotifyAsk）
    setSending(true);
    if (selected.length && (!await skillPicker.verify() || latest.current !== text || !mounted.current)) {
      sendLock.current = false;
      setSending(false);
      return;
    }
    const local = files.some(f => f.localPath);
    if (local) {
      const reason = await checkLocalFiles(id, files);
      if (reason || latest.current !== text) {
        sendLock.current = false;
        setSending(false);
        toast(t(reason || 'chat.local_changed'), 'error');
        return;
      }
    }
    // 先清空输入框（斜杠命令也一样）；没送出去时再放回来，不丢用户打的字
    inflight.current = typed;
    sendingSkills.current = selected;
    setSelected([]);
    setText('');
    setQuotes([]);
    hist.current = -1;
    if (typed || selected.length) rememberInput(withSkills(typed, selected, agentId));
    // 空闲时发的一句：马上在对话里显示出来（见 useSentEcho）。运行中发的是排队 / 插话，下面“排队中”里已经有了；
    // 斜杠命令不一定成为对话里的一句话
    const echo = !now && !later && phase !== 'running' && phase !== 'approval' && !body.startsWith('/') && !body.startsWith('!');
    if (tr?.enabled && typed && !bypassTranslation && !/^[!/]/.test(typed)) {
      setTranslatingInput(echo ? '' : typed);
    }
    const shown = files.filter((f) => f.path && f.image);
    if (echo) window.dispatchEvent(new CustomEvent(`ll-chat-sent:${id}`, { detail: { text: body, images: shown.map((f) => f.preview) } }));
    // /new、/clear：马上清屏，等新对话起来（见 useFresh）
    const fresh = !images.length && !extra && FRESH_CMDS.test(typed);
    if (fresh) startFresh(id, status?.session_id);
    try {
      const payload = sendNowFlag
        ? { text: body, images, now: true, client_id: clientId }
        : sendLaterFlag
          ? { text: body, images, later: true, client_id: clientId }
          : { text: body, images, client_id: clientId };
      if (bypassTranslation) payload.bypass_translation = true;
      if (sourceQuotes?.length) payload.source_quotes = sourceQuotes;
      const attach = !/^[!/]/.test(body.trimStart()) && (referenced.length || handoff);
      if (handoff) onRelayState('sending');
      if (attach) Object.assign(payload, { referenced_sessions: referenced, handoff });
      const codexNew = agentId === 'codex' && fresh && typed.toLowerCase() === '/new';
      const r = codexNew
        ? await sendCodexNew(api, id, clientId)
        : await (local ? localApi : api).post(`/instances/${id}/chat/input`, payload);
      if (codexNew && r?.cwd) toast(t('chat.wt_created', { path: r.cwd }), 'ok');
      if (r?.translation?.translated) tr?.registerSentInput(r.translation);
      if (handoff) onRelayState(r?.delivered === false ? 'failed' : null);
      if (attach && r?.delivered !== false) markSent(referenced);
      if (r?.delivered === false) {
        inflight.current = '';
        if (echo) window.dispatchEvent(new CustomEvent(`ll-chat-sent:${id}`, { detail: null }));
        if (fresh) startFresh(id, null, true);
        if (!latest.current) setSelected(selected);
        setText((cur) => cur || typed);
        setQuotes((q) => (q.length ? q : sentQuotes));
        toast(t('chat.not_delivered'), 'error');
        return;
      }
      if (/^\/(model|effort)\s+\S/i.test(body.trim())) refreshDraftChoice(id, agentId);
      inflight.current = '';
      // 旧请求迟到时，不能用旧输入框的内容覆盖后来写下的草稿。
      if (mounted.current) setDraftNotice(draftEditor.save(latest.current, latestSkills.current));
      else if ((typed || selected.length) && !latest.current && !latestSkills.current.length) draftEditor.save('');
      setFiles([]);
      uploads.clearFinished();
      pendingClientId.current = null;
      pendingSig.current = '';
      setUnconfirmed((prev) => prev?.sig === sig ? null : prev);
      if (fresh && r?.fresh) markFreshReady(id);
      if (now && r?.send_now === 'unconfirmed') toast(t('chat.now_unconfirmed'));
      if (now && r?.send_now === 'nothing_waiting') toast(t('chat.now_nothing'));
      // Codex 的 /fast：对话里没有回复，说一声开了没有
      else if (typeof r?.fast === 'boolean') toast(t(r.fast ? 'chat.fast_now_on' : 'chat.fast_now_off'));
    } catch (e) {
      if (handoff) onRelayState('failed');
      inflight.current = '';
      if (echo) window.dispatchEvent(new CustomEvent(`ll-chat-sent:${id}`, { detail: null }));
      if (fresh) startFresh(id, null, true);
      if (!latest.current) setSelected(selected);
      setText((cur) => cur || typed);
      setQuotes((q) => (q.length ? q : sentQuotes));
      if (e?.code === 'CHAT_RECEIPT_UNKNOWN') {
        setUnconfirmed({ id, sig, typed: typed || message });
      } else if (e?.code === 'TRANSLATOR_FAILED') {
        setTrFail({ error: e?.params?.detail || e?.message || 'failed', typed, now, later });
      } else {
        toast(errorText(t, e), 'error');
      }
    } finally {
      sendLock.current = false;
      sendingSkills.current = [];
      setTranslatingInput(null);
      setSending(false);
      // 点了发送按钮时焦点在按钮上：发完放回输入框，接着打下一句
      if (!touch) requestAnimationFrame(() => claimFocus(area.current));
    }
  };
  const sendNow = async () => {
    if (nowLock.current || sending) return;
    nowLock.current = true;
    setNowBusy(true);
    const started = Date.now();
    try {
      await send(true);
    } finally {
      // 转圈至少留一会儿，让人看得出点到了
      setTimeout(() => {
        nowLock.current = false;
        setNowBusy(false);
      }, Math.max(0, 600 - (Date.now() - started)));
    }
  };
  // 界面自己做的命令：/model 开模型菜单，/resume 开以前的对话（不离开这一页）
  const menuFor = (action, command = '') => {
    if (action === 'model') setMenu('model');
    else if (action === 'history') setMenu('resume');
    else if (action === 'swarm_board') setDialog({ board: true, channel: command.trim().split(/\s+/)[3] ?? '' });
    else if (action === 'worktree') setMenu('worktree');
    else if (action === 'mode') setMenu('mode');
    // /status：stream-json 的 Claude、Codex 和 Antigravity 有自己的会话信息；老的终端模式看用量栏
    else if (action === 'status') {
      if (agentId === 'codex' || agentId === 'agy' || (agentId === 'claude' && caps?.sdk)) setDialog('status');
      else onAction('usage');
    } else if (action === 'feedback') setDialog('feedback');
    else if (action === 'login') setDialog('accounts');
    else if (action === 'skills' && agentId !== 'codex') setDialog('skills');
    // 只打 /rename：弹出改名框（带名字的照常送，电脑端替 Claude Code 记下、Codex 用 thread/name/set）
    else if (action === 'rename') {
      renameSession({ id, current: status?.title || sessionTitle(sessionsCtx?.known(id)), client: api, confirm, t, toast })
        .then((n) => n && sessionsCtx?.reload?.())
        .catch((e) => toast(errorText(t, e), 'error'));
    }
    else if (LINKS[action]) window.open(LINKS[action], '_blank', 'noopener');
    else onAction(action);
  };
  // 以前说过的话：Claude Code 用它自己的 history.jsonl（和终端里按上键翻的同一份），发出一句后重新取；
  // 取不到（别的工具、旧版客户端）用本机存着的
  const said = useMemo(() => (items ?? []).filter((x) => x.k === 'user').length, [items]);
  const [prompts, setPrompts] = useState(null);
  const hasStatus = status != null;
  useEffect(() => {
    if (!hasStatus) return undefined;
    let alive = true;
    api.get(`/instances/${id}/chat/prompts`).then(
      (r) => alive && Array.isArray(r?.items) && setPrompts(r.items),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [id, agentId, hasStatus, said, status?.session_id]);
  // 这段对话里说过的在前，然后是这个项目里以前说过的（客户端记的 + Claude Code 终端里打的），再后面是这个浏览器里存的
  const inputList = useMemo(() => inputHistory(items, [...(prompts ?? []), ...readInputs()], status?.session_id), [prompts, items, status?.session_id]);
  // 上下键翻以前说过的话：光标在第一行时往上、最后一行时往下；翻到头再往下回到原来打的字
  const hist = useRef(-1);
  const histDraft = useRef('');
  const recall = (dir, el) => {
    const before = el.value.slice(0, el.selectionStart);
    const after = el.value.slice(el.selectionEnd);
    if (el.selectionStart !== el.selectionEnd || (dir > 0 ? before.includes('\n') : after.includes('\n'))) return false;
    if (dir < 0 && hist.current < 0) return false;
    const list = inputList;
    const next = hist.current + dir;
    if (next >= list.length) return false;
    if (hist.current < 0) histDraft.current = text;
    hist.current = next;
    const value = next < 0 ? histDraft.current : list[next].text;
    setText(value);
    requestAnimationFrame(() => area.current?.setSelectionRange(value.length, value.length));
    return true;
  };
  // 历史里点的一句：接在输入框已有的字后面
  const appendInput = (s) => {
    setMenu(null);
    hist.current = -1;
    setText((cur) => (cur.trim() ? `${cur.replace(/\s+$/, '')}\n${s}` : s));
    requestAnimationFrame(() => {
      const el = area.current;
      if (!el) return;
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    });
  };
  const stopScope = JSON.stringify([dev, id, agentId, status?.session_id]);
  const connected = active && online && !offline && !waiting;
  const lastUser = items?.findLast((x) => x?.k === 'user')?.key;
  const lastInterrupt = items?.findLast((x) => x?.k === 'interrupt')?.key;
  // Attachments enter the list before upload or preview finishes. They count
  // even while path is null, after an upload failure, or while composing IME.
  const draft = !!(selected.length || text.length || attachments.length || quotes.length || composing || dropping);
  const state = continueState(manualStop, { scope: stopScope, status, connected, lastUser, lastInterrupt, draft });
  const stopping = useStopping(id);
  const stopBusy = (running && stopping) || (state === 'stopping' && !manualStop?.ack);
  useEffect(() => {
    if (manualStop && state === 'clear') setManualStop((s) => s === manualStop ? null : s);
  }, [manualStop, state]);
  const stop = async () => {
    if (!running || stopBusy || interruptLock.current || disabled || waiting) return;
    const turn = connected && status?.session_id && status?.stop_turn;
    const request = { scope: stopScope, turn, user: lastUser, interrupt: lastInterrupt, ack: false };
    interruptLock.current = request;
    setManualStop(turn ? request : null);
    markStop(id, true);
    try {
      const target = turn ? `?turn=${encodeURIComponent(turn)}` : '';
      await api.post(`/instances/${id}/chat/interrupt${target}`);
      setManualStop((s) => s === request ? { ...s, ack: true } : s);
    } catch (e) {
      setManualStop((s) => s === request ? null : s);
      markStop(id, false);
      toast(errorText(t, e), 'error');
    } finally {
      interruptLock.current = null;
    }
  };
  const resumeStopped = async (event) => {
    // A fast second click on Stop must never become a click on Continue.
    if (event.detail > 1 || state !== 'ready' || sendLock.current || sending || disabled ||
        area.current?.value || picker.current?.files?.length) return;
    sendLock.current = true;
    setSending(true);
    const body = 'continue';
    // Codex 可能还在准备第一条消息。由服务端核对后决定实际发送内容，先保留原话。
    const echo = (detail) => {
      if (status.unconfirmed_input && !detail) return;
      window.dispatchEvent(new CustomEvent(`ll-chat-sent:${id}`, { detail: status.unconfirmed_input ? { resume: true } : detail }));
    };
    echo({ text: body, images: [] });
    try {
      const r = await api.post(`/instances/${id}/chat/input`, {
        text: body, images: [], client_id: `continue:${manualStop.turn}`, continue_turn: manualStop.turn,
      });
      if (r?.delivered === false) {
        echo(null);
        toast(t('chat.not_delivered'), 'error');
        return;
      }
      setManualStop((s) => s === manualStop ? null : s);
    } catch (e) {
      echo(null);
      toast(errorText(t, e), 'error');
    } finally {
      // Keep any draft or attachments added while this request was in flight.
      sendLock.current = false;
      setSending(false);
    }
  };
  const onKey = (e) => {
    // 弹层打开时焦点可以留在输入框，Esc 只关菜单，不能顺带停止任务；
    // Tab/回车同样不能穿透菜单触发排队或发送。
    if (menu) {
      if (e.key === 'Enter' && !imeComposing(e)) e.preventDefault();
      return;
    }
    if (imeComposing(e)) return;
    if ((pickList.length || slash.length || showCommandStatus || pendingPath) && (e.key === 'Enter' || e.key === 'Tab') && (e.ctrlKey || e.metaKey || e.altKey)) {
      e.preventDefault();
      return;
    }
    if (pendingPath && holdPathKey(e, () => setMentOff(mention.start))) return;
    if (showCommandStatus) {
      if (e.key === 'Escape') {
        e.preventDefault();
        if (skillQ) setMentOff(skillQ.start);
        else setSlashOff(true);
        return;
      }
      if ((e.key === 'Tab' || e.key === 'Enter') && !e.shiftKey) {
        e.preventDefault();
        return;
      }
    }
    if (pickList.length && !e.altKey && !e.ctrlKey && !e.metaKey) {
      // @ 文件、$ 技能的提示开着：上下键选、回车或 Tab 用上、Esc 关掉
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        setMentPick((p) => (p + (e.key === 'ArrowDown' ? 1 : -1) + pickList.length) % pickList.length);
        return;
      }
      if ((e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey) {
        e.preventDefault();
        pickMention(pickList[mentPick] ?? pickList[0]);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setMentOff((skillQ ?? mention).start);
        return;
      }
    }
    if (e.key === 'r' && e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey) {
      // 像命令行：Ctrl+R 搜以前说过的话
      e.preventDefault();
      setMenu('inputs');
    } else if ((e.key === 'ArrowUp' || e.key === 'ArrowDown') && !slash.length && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && !imeComposing(e) && recall(e.key === 'ArrowUp' ? 1 : -1, e.currentTarget)) {
      e.preventDefault();
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !e.repeat && !imeComposing(e) && canLater && canSend && !slash.length) {
      // 和 Codex 一样：⌘/Ctrl+回车 走另一种（默认插话时排到之后，默认排队时插话）
      e.preventDefault();
      send(false, !queueFirst);
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !e.repeat && !imeComposing(e) && canNow) {
      // 和 Claude Code 一样：Ctrl+Enter 立即发送
      e.preventDefault();
      sendNow();
    } else if (e.key === 'Enter' && !e.shiftKey && !e.repeat && !imeComposing(e) && !touch) {
      e.preventDefault();
      if (slash.length) {
        pickSlash(slash[slashPick] ?? slash[0]);
        return;
      }
      send(false, canLater && queueFirst);
    } else if (e.key === 'Escape' && slash.length) {
      e.preventDefault();
      setSlashOff(true);
    } else if (e.key === 'Escape' && !sideOpen && showStop && !e.repeat && !messageReply && !imeComposing(e)) {
      e.preventDefault();
      stop();
    } else if (slash.length && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      setSlashPick((p) => (p + (e.key === 'ArrowDown' ? 1 : -1) + slash.length) % slash.length);
    } else if (e.key === 'Tab' && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && slash.length && !imeComposing(e)) {
      e.preventDefault();
      pickSlash(slash[slashPick] ?? slash[0]);
    } else if (e.key === 'Tab' && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && !e.repeat && canLater && canSend && !slash.length && !imeComposing(e)) {
      // 和 Codex 一样：运行中 Tab 不插话，排到这一轮之后再发
      e.preventDefault();
      send(false, true);
    } else if ((e.key === 'Tab' || (touch && e.key === ' ')) && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey && !e.repeat && !imeComposing(e) && suggestion) {
      // 和 Claude Code 一样：Tab 用上推荐回复（填进输入框，可以改了再发）
      e.preventDefault();
      applySuggestion();
    } else if (e.key === 'Tab' && e.shiftKey && !text && caps.mode !== false) {
      // 和 Claude Code 一样：Shift+Tab 轮换权限模式（Claude 只在前三个里转，Codex 三档都转）
      e.preventDefault();
      const i = modeChoices.indexOf(status?.mode);
      const nextMode = modeChoices[(i + 1) % 3];
      api.post(`/instances/${id}/chat/setting`, { kind: 'mode', value: nextMode }).then(() => onModeChanged?.(nextMode)).catch((err) => toast(errorText(t, err), 'error'));
    }
  };
  // 输入 / 时：内置的常用命令 + 这个项目和用户自己的命令、技能（第一次用到时取）
  const [slashPick, setSlashPick] = useState(0);
  const [slashOff, setSlashOff] = useState(false);
  const slashListRef = useRef(null);
  // 输入 @ 时：这段对话的工作目录里的文件、目录（和 TUI 一样，选中后写成 @路径）
  const [caret, setCaret] = useState(0);
  // 开头的 /命令：光标在第一个词里就提示（后面已经有字也行）
  const slashWord = slashAt(text, caret <= text.length ? caret : text.length);
  const wantSlash = !disabled && slashWord != null && !slashOff;
  // 所有工具都能在正文中用 $ 搜索，选中后独立保存。
  const skillQ = !slashWord && !disabled && caret <= text.length ? skillAt(text, caret, agentId) : null;
  const wantList = wantSlash || skillQ != null;
  useEffect(() => {
    setSlashOff(false);
  }, [text]);
  const { setCatalog } = useContext(AgentCtx);
  const { stopFollow } = useContext(SideCtx);
  const hasRefs = useMemo(() => {
    const pattern = agentId === 'codex' ? /(^|\s)\$[\p{L}_]/u : /^\/[\w-]+/;
    return items.some(x => x.k === 'user' && pattern.test(x.text));
  }, [items, agentId]);
  const commandPath = `/instances/${id}/chat/commands`;
  const directoryPath = `/skills?instance=${encodeURIComponent(id)}`;
  const loadSkills = active && !offline && (wantList || selected.length > 0);
  const commands = useCommands(api, commandPath, [dev, agentId], loadSkills);
  // Reading history only loads the directory, never starts a tool process.
  const saved = useCommands(deviceApi(dev), directoryPath, [dev, agentId],
    loadSkills || (active && !offline && (agentId === 'agy' || !commands.items) && (hasRefs || /(^|\s)\$\S|^\/\S/.test(text))), agentId);
  const skillPicker = useSkillPicker({ agent: agentId, commands, directory: saved, selected, setSelected, area, text,
    disabled: sending, client: deviceApi(dev), commandPath, directoryPath });
  const refConflict = selected.length > 0 && agentId !== 'codex' && (refsList.length > 0 || relay.pending);
  const pickerIssue = skillPicker.issue || refConflict;
  const catalog = useMemo(() => new Map([...saved.catalog, ...commands.catalog]), [saved.catalog, commands.catalog]);
  useEffect(() => { setCatalog(catalog); }, [catalog, setCatalog]);
  const custom = commands.items;
  useEffect(() => {
    setSlashPick(0);
  }, [wantList, slashWord]);
  const slash = useMemo(() => {
    if (!wantSlash) return [];
    const q = slashWord.toLowerCase();
    const builtin = COMMANDS.filter(([name]) =>
      agentId === 'codex'
        ? CODEX_COMMANDS.includes(name)
        : agentId === 'agy'
          ? AGY_COMMANDS.includes(name)
          : !CODEX_ONLY.includes(name) && !AGY_ONLY.includes(name) && !(caps?.sdk && SDK_UNAVAILABLE.includes(name)),
    ).map(([name, action]) => {
      const override = agentId === 'codex' ? CODEX_ACTIONS[name] : agentId === 'agy' ? AGY_ACTIONS[name] : null;
      // Codex / agy 里意思不一样的有自己的说明（codex_ / agy_ 开头），没有的用通用的
      const plain = t(`chat.cmd.${name.slice(1)}`);
      const description =
        agentId === 'codex'
          ? t(`chat.cmd.codex_${name.slice(1)}`, { defaultValue: plain })
          : agentId === 'agy'
            ? t(`chat.cmd.agy_${name.slice(1)}`, { defaultValue: plain })
            : plain;
      return { name, action: override ?? action, description };
    });
    if (agentId === 'agy') builtin.push({ name: '/swarm board', action: 'swarm_board', description: t('chat.swarm_board') });
    const seen = new Set([...builtin.map((c) => c.name.toLowerCase()), ...TERMINAL_ONLY]);
    const mine = [];
    for (const c of custom ?? []) {
      if (isSkill(c) || skillPicker.choices.some(x => x.name === c.name)) continue;
      const key = String(c?.name ?? '').toLowerCase();
      if (!key.startsWith('/') || seen.has(key)) continue;
      seen.add(key);
      mine.push(c);
    }
    return commandMatches([...builtin, ...mine, ...(q.length > 1 ? skillPicker.choices : [])], q);
  }, [wantSlash, slashWord, custom, caps?.sdk, agentId, t, skillPicker.choices]);
  useEffect(() => {
    if (!slash.length) return;
    if (slashPick >= slash.length) setSlashPick(0);
    const el = slashListRef.current?.querySelector('button[aria-selected="true"]');
    el?.scrollIntoView({ block: 'nearest' });
  }, [slashPick, slash.length]);
  // 把光标放到 at，并记下来（程序改了输入框的字以后）：在这次渲染完、下一个按键之前放好，
  // 不用 requestAnimationFrame——选完马上接着打字时，晚到的光标会把刚打的字挤到后面去
  const pendingCaret = useRef(null);
  const caretTo = (at) => {
    pendingCaret.current = at;
    setCaret(at);
  };
  useLayoutEffect(() => {
    const at = pendingCaret.current;
    const el = area.current;
    if (at == null || !el) return;
    pendingCaret.current = null;
    el.focus();
    el.setSelectionRange(at, at);
  });
  const pickSlash = (c) => {
    if (c.identity) {
      skillPicker.choose(c);
      setText(consumeSkillQuery(text, 0, slashWord.length).text);
      caretTo(0);
      return;
    }
    const rest = text.slice(slashWord?.length ?? 0).replace(/^\s+/, '');
    if (c.action) {
      setText(rest);
      caretTo(0);
      menuFor(c.action);
      return;
    }
    const head = `${c.name} `;
    setText(head + rest);
    caretTo(head.length);
  };
  const [mentOff, setMentOff] = useState(null);
  const [mentPick, setMentPick] = useState(0);
  const mention = !wantSlash && !skillQ && !disabled && caret <= text.length ? mentionAt(text, caret) : null;
  const mentQ = mention && mention.start !== mentOff ? mention.q : null;
  useEffect(() => setMentPick(0), [mentQ]);
  const { matches: ment, pendingPath } = useMentions(deviceApi(dev), mentQ, `/instances/${id}/chat/mentions?sessions=true`);
  // $ 技能的提示：名字里有打的字就算（开头相同的排前面）
  const skills = useMemo(() => {
    if (!skillQ || skillQ.start === mentOff) return [];
    return matchSkills(skillPicker.choices, agentId, skillQ.q);
  }, [skillQ?.start, skillQ?.q, mentOff, skillPicker.choices, agentId]);
  const showCommandStatus = skillQ && skillQ.start !== mentOff && !skills.length;
  const pickRef = useRef(null);
  useEffect(() => {
    pickRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [mentPick, skills.length, ment.length]);
  const pickList = skills.length ? skills : ment;
  useEffect(() => setMentPick(0), [skillQ?.q]);
  const pickMention = (m) => {
    if (m.logical_id) {
      if (refsList.length >= 8) return toast('最多引用 8 段会话', 'error');
      setRefsList(prev => [...prev.filter(x => x.logical_id !== m.logical_id), m]);
      setText(text.slice(0, mention.start) + text.slice(caret));
      caretTo(mention.start);
      return;
    }
    if (m.identity) {
      skillPicker.choose(m);
      setText(consumeSkillQuery(text, skillQ.start, caret).text);
      caretTo(skillQ.start);
      return;
    }
    const r = insertMention(text, mention.start, caret, m.path);
    setText(r.text);
    caretTo(r.caret);
  };
  // 引用和命令按钮与键盘使用同一套提示。
  const insertTrigger = (ch) => {
    const el = area.current;
    const at = el ? el.selectionStart ?? text.length : text.length;
    const next = assistTrigger(text, at, ch);
    setSlashOff(false);
    setMentOff(null);
    if (ch !== '@') commands.reload();
    setText(next.text);
    caretTo(next.caret);
    el?.focus();
  };
  // 推荐回复只填入空白草稿。附件、引用、输入法编辑和发送中的内容都保留。
  const suggestion = phase === 'idle' && !offline && !waiting && !sending && !messageReply && !draft && !files.length && !refsList.length ? suggestedReply || null : null;
  const applySuggestion = () => {
    setText(suggestion);
    requestAnimationFrame(() => {
      const el = area.current;
      if (!el) return;
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    });
  };
  const modeChoices = agentId === 'codex' ? CODEX_MODE_CHOICES : MODE_CHOICES;
  // Codex 的 askCommands / fullGuarded：助理派活用的两档（菜单里在后面，Shift+Tab 不轮换到）
  const modeKnown = modeChoices.includes(status?.mode) || (agentId !== 'codex' && status?.mode === 'dontAsk') || (agentId === 'codex' && CODEX_DISPATCH_MODES.includes(status?.mode));
  const modeText = status?.mode ? t(`chat.mode_${modeKnown ? status.mode : 'other'}`, { mode: status.mode }) : t('chat.mode');
  const ready = phase === 'idle' || phase === 'running';
  const modeReady = ready || (agentId === 'codex' && phase === 'approval');
  const showStop = (running || stopBusy) && !draft;
  const canSend = !pickerIssue && (!!text.trim() || selected.length > 0 || files.some((f) => f.path) || quotes.length > 0);
  // Codex 这段对话在另一个 Git 工作树里跑（/worktree、/new）：输入框上标出来，点开换
  const workdir = useSessions()?.known(id)?.workdir;
  const trim = (p) => String(p ?? '').replace(/[\\/]+$/, '');
  const elsewhere = agentId === 'codex' && status?.cwd && workdir && !trim(status.cwd).startsWith(trim(workdir)) ? status.cwd : null;
  // 运行中能不能“立即发送”：TUI 里 Claude Code 2.1.275 起才有；对话模式（stream-json）是 background_tasks + priority now，都有
  const canNow = running && agentId === 'claude' && (caps?.sdk || versionAtLeast(status?.version, [2, 1, 275]));
  // Codex 运行中：回车插话（这一轮里下一步就读到），Tab 排到这一轮之后
  const canLater = running && agentId === 'codex';
  // 和 Codex 桌面端一样可以选“默认排队”：回车排到之后、⌘/Ctrl+回车插话（反过来）。每台设备自己记
  const [queueFirst, setQueueFirst] = useState(() => {
    try { return localStorage.getItem(QUEUE_FIRST_KEY) === '1'; } catch { return false; }
  });
  const toggleQueueFirst = () => {
    const v = !queueFirst;
    setQueueFirst(v);
    try { if (v) localStorage.setItem(QUEUE_FIRST_KEY, '1'); else localStorage.removeItem(QUEUE_FIRST_KEY); } catch { /* 存不了就只这次 */ }
  };
  const later = Array.isArray(status?.later) ? status.later : [];
  const takeLater = async (n) => {
    try {
      const r = await api.post(`/instances/${id}/chat/later/take`, { n });
      if (Array.isArray(r?.images) && r.images.length) {
        const restored = r.images.map((path) => ({ key: ++attachSeq, path, native: true, name: path.split(/[\\/]/).pop() }));
        setFiles((cur) => [...cur, ...restored]);
      }
      if (r?.text) setText((cur) => (cur.trim() ? `${cur}\n${r.text}` : r.text));
      requestAnimationFrame(() => claimFocus(area.current));
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };
  // 运行中打了字：讲清楚“排队”和“立即发送”
  const twoWays = running && canSend && !disabled;
  const sendLabel = t(sendActionKey({ running, canLater, queueFirst, waiting }));
  const [waysExpanded, setWaysExpanded] = useState(false);
  const nowButton = twoWays && canNow && (
    <button type="button" className={`btn btn-plain chat-chip chat-now-btn${nowBusy ? ' is-busy' : ''}`} onPointerDown={(e) => e.preventDefault()} onMouseDown={(e) => e.preventDefault()} onClick={sendNow} disabled={sending || uploading || nowBusy} aria-busy={nowBusy} title={t('chat.way_now_title')}>
      {nowBusy ? <LoaderCircle size={14} className="spin" aria-hidden="true" /> : <Zap size={14} aria-hidden="true" />}
      {t('chat.way_now')}
    </button>
  );
  const addButton = useRef(null);
  const openAdd = (e) => {
    setMenu(menu === 'add' ? null : 'add');
    if (e.detail === 0 && menu !== 'add') {
      // 用实体键盘触发时进入菜单；触摸时不抢输入焦点。
      requestAnimationFrame(() => addButton.current?.closest('.chat-composer')?.querySelector('.chat-add-menu button:enabled')?.focus());
    }
  };
  return (
    <div
      ref={drop.ref}
      className="chat-composer"
      data-running={running ? '' : undefined}
      data-ways={twoWays && canNow ? '' : undefined}
      data-dropping={dropping ? '' : undefined}
      onDragOver={(e) => {
        if (disabled || !Array.from(e.dataTransfer?.types ?? []).includes('Files')) return;
        e.preventDefault();
        setDropping(true);
      }}
      onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget) && setDropping(false)}
      onDrop={(e) => {
        if (disabled || !e.dataTransfer?.files?.length) return;
        e.preventDefault();
        setDropping(false);
        const { files, skippedFolders } = pickDroppedFiles(e.dataTransfer);
        if (skippedFolders) toast(t('files.folder_not_allowed'), 'error');
        if (files.length) addFiles(files);
      }}
    >
      {unconfirmed?.id === id && (
        <div role="alert" className="chat-bang-hint">
          <span>{t('error:CHAT_RECEIPT_UNKNOWN')}</span>
          <button type="button" className="btn btn-plain btn-icon btn-sm" aria-label={t('action.close')} onClick={() => setUnconfirmed(null)}><X size={14} /></button>
          {unconfirmed.typed && unconfirmed.typed !== text.trim() && (
            <details><summary>{unconfirmed.typed.slice(0, 48)}…</summary><pre className="chat-pre">{unconfirmed.typed}</pre></details>
          )}
        </div>
      )}
      {drop.checking && <p role="status">{t('chat.local_checking')}</p>}
      {translatingInput !== null && (
        <div className="tr-outgoing" role="status">
          <TranslationProgress />
          {translatingInput && <span className="ellipsis">{translatingInput}</span>}
        </div>
      )}
      {trFail && (
        <TranslatorFailBar
          error={trFail.error}
          onRetry={() => send(trFail.now, trFail.later, trFail.typed, false)}
          onSendOriginal={() => send(trFail.now, trFail.later, trFail.typed, true)}
          onDismiss={() => setTrFail(null)}
        />
      )}
      {tr?.enabled && imageFiles.length > 0 && (
        <p className="tr-img-hint">{t('translator.image_not_translated')}</p>
      )}
      {agentId === 'codex' && status?.goal && <GoalBar id={id} goal={status.goal} />}
      {/^![^!]/.test(text) && agentId !== 'agy' && <p className="chat-bang-hint">{t('chat.bang_hint')}</p>}
      {showCommandStatus && <CommandStatus commands={skillPicker.status} />}
      {slash.length > 0 && (
        <ul className="chat-slash" role="listbox" ref={slashListRef}>
          {slash.map((c, n) => (
            <li key={c.name}>
              <button
                type="button"
                title={c.description}
                role="option"
                aria-selected={slashPick === n}
                onMouseDown={(e) => e.preventDefault()}
                onMouseEnter={() => setSlashPick(n)}
                onClick={() => pickSlash(c)}
              >
                <b>{c.identity ? c.name.slice(1) : c.name}</b>
                <span className="chat-note ellipsis">{c.description}</span>
                {c.action && <span className="badge">{t(`chat.cmd_action_${c.action}`)}</span>}
                {c.source && <span className="badge">{t(`chat.cmd_source_${c.source}`, { defaultValue: '' })}</span>}
              </button>
            </li>
          ))}
        </ul>
      )}
      {skills.length > 0 && (
        <ul ref={pickRef} className="chat-slash" role="listbox" aria-label={t('chat.skill_pick')}>
          {skills.map((c, n) => (
            <li key={c.name}>
              <button type="button" aria-selected={mentPick === n} title={c.description} onMouseDown={(e) => e.preventDefault()} onClick={() => pickMention(c)}>
                <b>{c.identity ? c.name.slice(1) : c.name}</b>
                <span className="chat-note ellipsis">{c.description}</span>
                {c.source && <span className="badge">{t(`chat.cmd_source_${c.source}`, { defaultValue: '' })}</span>}
              </button>
            </li>
          ))}
        </ul>
      )}
      {!skills.length && ment.length > 0 && (
        <ul ref={pickRef} className="chat-slash chat-mention" role="listbox" aria-label={t('chat.mention')}>
          {ment.map((m, n) => (
            <li key={m.logical_id || m.path}>
              <button
                type="button"
                aria-selected={mentPick === n}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => pickMention(m)}
                title={m.label || m.path}
              >
                {m.dir ? <Folder size={15} aria-hidden="true" /> : <FileText size={15} aria-hidden="true" />}
                <span className="ellipsis">{m.label ? "会话 · " + m.label : m.path}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {menu === 'add' && (
        <Popover className="chat-pop-left chat-add-menu" label={t('draft.plus')} onClose={() => setMenu(null)}>
          {[
            [Paperclip, t('chat.attach'), () => picker.current?.click(), disabled],
            [AtSign, t('chat.mention'), () => insertTrigger('@'), disabled],
            [Sparkles, t('chat.skill_pick'), () => skillPicker.open(), disabled],
            [SquareTerminal, t('chat.command_pick'), () => insertTrigger('/'), disabled || !!selected.length || !!text.trim()],
            [History, t('chat.inputs'), () => setMenu('inputs'), disabled],
            agentId === 'codex' && !messageReply && [Wrench, t('ct.title'), () => onAction('all')],
            handoff && [ArrowRightLeft, '换人接下一棒', () => setMenu('handoff'), handoff.disabled],
            !messageReply && agentId !== 'codex' && [PanelRight, t('chat.side_toggle'), () => onSide(reactorOn ? 'reactor' : 'changes')],
            elsewhere && [GitBranch, t('chat.wt_chip'), () => setMenu('worktree'), !ready],
            bg.subagent > 0 && [Bot, t('chat.bg_agents', { count: bg.subagent }), () => onSide('tasks')],
            bg.shell > 0 && [Activity, t('chat.bg_shells', { count: bg.shell }), () => onSide('tasks')],
          ].filter(Boolean).map(([Icon, name, act, off]) => (
            <button type="button" key={name} role="menuitem" className="chat-mi" disabled={off}
              onClick={() => { setMenu(null); act(); }}
              onKeyDown={(e) => {
                if (e.key === 'Escape') addButton.current?.focus();
                if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
                e.preventDefault();
                const choices = [...e.currentTarget.parentElement.querySelectorAll('button:enabled')];
                choices[(choices.indexOf(e.currentTarget) + (e.key === 'ArrowDown' ? 1 : -1) + choices.length) % choices.length]?.focus();
              }}>
              <Icon size={17} aria-hidden="true" />{name}
            </button>
          ))}
        </Popover>
      )}
      {menu === 'model' && <ModelMenu id={id} status={status} models={models} view={view} onClose={() => setMenu(null)} />}
      {menu === 'mode' && <ModeMenu id={id} status={status} onClose={() => setMenu(null)} onModeChanged={onModeChanged} />}
      {handoffLaunch && handoff && (
        <HandoffDialog key={handoffLaunch} launch={handoffLaunch} device={dev} handoff={handoff} onClose={() => setHandoffLaunch(null)} />
      )}
      {menu === 'handoff' && handoff && (
        <Popover className="chat-pop-left" label="换人接下一棒" onClose={() => setMenu(null)}>
          <div className="chat-pop-h">
            <span>换人接下一棒</span>
            <span>同目录 · 衔接前情</span>
          </div>
          {['claude', 'codex', 'agy'].filter((a) => a !== agentId).map((a) => (
            <button
              key={a}
              type="button"
              className="chat-mi"
              role="menuitem"
              disabled={handoff.disabled}
              onClick={() => {
                setMenu(null);
                setHandoffLaunch(a);
              }}
            >
              <LaunchIcon launch={a} size={16} />
              <span className="chat-mi-text">
                <span>{AGENT_NAMES[a]}</span>
                <small>选择账号、模型和思考等级</small>
              </span>
              {handoff.busy && <LoaderCircle size={14} className="spin" aria-hidden="true" />}
            </button>
          ))}
        </Popover>
      )}
      {menu === 'inputs' && (
        <InputsMenu
          all={inputList}
          onPick={appendInput}
          onClose={() => {
            setMenu(null);
            area.current?.focus();
          }}
        />
      )}
      {menu === 'resume' && <ResumeMenu id={id} status={status} onClose={() => setMenu(null)} />}
      {menu === 'review' && <ReviewMenu id={id} onClose={() => setMenu(null)} />}
      {dialog?.board && <SwarmBoard channel={dialog.channel} key={status?.session_id} id={id} onClose={() => setDialog(null)} />}
      {dialog === 'status' && <StatusDialog id={id} onClose={() => setDialog(null)} />}
      {dialog === 'skills' && <SkillsDialog id={id} agent={agentId} onClose={() => setDialog(null)} />}
      {dialog === 'accounts' && <AccountsDialog id={id} agent={agentId === 'codex' ? 'codex' : agentId === 'agy' ? 'agy' : 'claude'} onClose={() => setDialog(null)} />}
      {dialog === 'feedback' && <FeedbackDialog id={id} agent={agentId === 'codex' ? 'Codex' : 'Claude Code'} onClose={() => setDialog(null)} />}
      {menu === 'worktree' && <WorktreeMenu id={id} status={status} onClose={() => setMenu(null)} />}
      <div className="chat-input-context">
      {draftNotice.kind === 'memory' && <p className="chat-note" role="status">{t('chat.branch_memory_draft')}</p>}
      {draftNotice.kind === 'conflict' && <div className="chat-queued" role="status">
        <span>{t('chat.draft_conflict')}</span>
        <details>
          <summary>{t('chat.draft_other')}</summary>
          <p style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{withSkills(draftNotice.saved.text, draftNotice.saved.skills, agentId) || t('chat.draft_empty')}</p>
          <div className="chat-acts">
            <Button variant="secondary" disabled={sending} onClick={()=>resolveDraft(true)}>{t('chat.draft_use_saved')}</Button>
            <Button variant="secondary" disabled={sending} onClick={()=>resolveDraft(false)}>{t('chat.draft_use_here')}</Button>
          </div>
        </details>
      </div>}
      {/* 运行中发的、还在队列里的消息：这一步做完会并进对话；agy 支持撤回放回输入框 */}
      {status?.queued?.length > 0 && (
        <div className="chat-queued" role="status">
          <span className="chat-queued-head">
            <i aria-hidden="true" />
            <b>{t('chat.queued_title')}</b>
            <span className="chat-note">{t('chat.queued_hint')}</span>
            {canNow && !canSend && (
              <button type="button" className={`btn btn-plain btn-sm chat-now-btn${nowBusy ? ' is-busy' : ''}`} onClick={sendNow} disabled={sending || nowBusy} aria-busy={nowBusy} title={t('chat.way_now_hint')}>
                {nowBusy ? <LoaderCircle size={13} className="spin" aria-hidden="true" /> : <Zap size={13} aria-hidden="true" />}
                {t('chat.way_now')}
              </button>
            )}
          </span>
          {status.queued.map((q, n) =>
            isAssistantEvent(q) ? (
              // 看看送进助理的通知（会话做完了、在问……）：和对话里一样画成卡片，排队时只要一行
              <div key={n} className="chat-queued-text chat-queued-evt">
                <AssistantEvent text={q} compact />
              </div>
            ) : agentId === 'agy' ? (
              <p key={n} className="chat-queued-text chat-later-row">
                <span className="grow">{q || <ImageIcon size={14} aria-label={t('chat.images', { n: 1 })} />}</span>
                <button type="button" className="btn btn-plain btn-icon btn-sm" onClick={() => takeLater(n)} aria-label={t('chat.later_take')} title={t('chat.later_take')}>
                  <Undo2 size={14} />
                </button>
              </p>
            ) : (
              <p key={n} className="chat-queued-text">
                {q || <ImageIcon size={14} aria-label={t('chat.images', { n: 1 })} />}
              </p>
            ),
          )}
        </div>
      )}
      {later.length > 0 && (
        <div className="chat-queued chat-later" role="status">
          <span className="chat-queued-head">
            <ListEnd size={13} aria-hidden="true" />
            <b>{t('chat.later_title')}</b>
            {later.some((q) => !q.failed) && <span className="chat-note">{t('chat.later_hint')}</span>}
          </span>
          {later.map((q, n) => (
            <p key={n} className="chat-queued-text chat-later-row">
              {q.failed && <strong role="alert">{t('chat.not_delivered')}</strong>}
              <span className="grow">{isAssistantEvent(q.text) ? <AssistantEvent text={q.text} compact /> : q.text || <ImageIcon size={14} aria-label={t('chat.images', { n: q.images || 1 })} />}</span>
              <button type="button" className="btn btn-plain btn-icon btn-sm" onClick={() => takeLater(n)} aria-label={t('chat.later_take')} title={t('chat.later_take')}>
                <Undo2 size={14} />
              </button>
            </p>
          ))}
        </div>
      )}
      {twoWays && (
        <div className="chat-ways" data-expanded={waysExpanded ? '' : undefined} role="note">
          {!canLater && (
            <span>
              {touch ? <ArrowUp size={13} aria-hidden="true" /> : <kbd>Enter</kbd>}
              <b>{t('chat.way_queue')}</b>
              <span className="chat-way-hint">{t('chat.way_queue_hint')}</span>
            </span>
          )}
          {canLater && (() => {
            // Codex：回车是默认的那种，⌘/Ctrl+回车是另一种（Tab 照旧排到之后）。手机、平板没有这些键：另一种给按钮，
            // 两种发送都提供按钮；按下时不让输入框失焦，避免软键盘收起后点空
            const ways = [
              { key: 'steer', label: t('chat.way_steer'), hint: t('chat.way_steer_hint'), later: false },
              { key: 'later', label: t('chat.way_later'), hint: t('chat.way_later_hint'), later: true },
            ];
            const [first, second] = queueFirst ? [ways[1], ways[0]] : ways;
            const mod = /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘↵' : 'Ctrl+Enter';
            return (
              <>
                <span>
                  {touch ? <ArrowUp size={13} aria-hidden="true" /> : <kbd>Enter</kbd>}
                  <b>{first.label}</b>
                  <span className="chat-way-hint">{first.hint}</span>
                </span>
                <span>
                  <button type="button" className="btn btn-plain btn-sm chat-later-btn" onPointerDown={(e) => e.preventDefault()} onMouseDown={(e) => e.preventDefault()} onClick={() => send(false, second.later)} disabled={sending || uploading} title={touch ? second.hint : `${mod} · ${second.hint}`}>
                    <ListEnd size={13} aria-hidden="true" />
                    {second.label}
                    {!touch && <kbd>{mod}</kbd>}
                  </button>
                  <span className="chat-way-hint">{second.hint}</span>
                </span>
                <label className="chat-ways-pref">
                  <input type="checkbox" checked={queueFirst} onChange={toggleQueueFirst} />
                  {t('chat.way_queue_first')}
                </label>
              </>
            );
          })()}
          {canNow && (
            <span className="chat-way-now">
              {touch ? <Zap size={13} aria-hidden="true" /> : <kbd>Ctrl+Enter</kbd>}
              <b>{t('chat.way_now')}</b>
              <span className="chat-way-hint">{t('chat.way_now_hint')}</span>
            </span>
          )}
          {nowButton}
          <button type="button" className="btn btn-plain btn-icon chat-ways-info" aria-label={t('chat.details')} aria-expanded={waysExpanded}
            onMouseDown={(e) => e.preventDefault()} onClick={() => setWaysExpanded(!waysExpanded)}>
            <Info size={16} aria-hidden="true" />
          </button>
        </div>
      )}
      {!!refsList.length && (
        <div className="chat-refs" aria-label="已引用前情">
          {refsList.map((m) => (
            <button type="button" key={m.logical_id} className="chat-ref-chip" title={m.label} onClick={() => setRefsList((prev) => prev.filter((x) => x.logical_id !== m.logical_id))}>
              <CornerDownRight size={12} aria-hidden="true" />
              <span className="ellipsis">{m.title || '前情'}</span>
              <X size={12} aria-hidden="true" />
            </button>
          ))}
        </div>
      )}
      {quotes.length > 0 && (
        // 按钮按下不抢焦点：不然正在写的那条先收回去，输入框贴底、上面整块往下挪，这一下就点空了
        <div className="chat-quotes" data-fold={quotesFold ? '' : undefined} onMouseDown={(e) => e.target.closest('button') && e.preventDefault()}>
          {quotes.length > 1 && (
            <div className="chat-quotes-head">
              <button type="button" className="chat-quotes-toggle" onClick={() => setQuotesFold((v) => !v)} aria-expanded={!quotesFold} title={t(quotesFold ? 'chat.quotes_unfold' : 'chat.quotes_fold')}>
                <ChevronDown size={14} aria-hidden="true" />
                <b>{t('chat.quotes_n', { count: quotes.length })}</b>
                {quotesFold && (
                  <span className="chat-quotes-nums" aria-hidden="true">
                    {quotes.map((q, i) => (
                      <i key={q.key} data-noted={q.note.trim() ? '' : undefined}>
                        {i + 1}
                      </i>
                    ))}
                  </span>
                )}
              </button>
              <button type="button" className="btn btn-plain btn-sm chat-quotes-clear" onClick={() => {
                  // 写了半天的评论一下全没了太亏：给个撤销
                  const was = quotes;
                  setQuotes([]);
                  toast(t('chat.quotes_cleared', { count: was.length }), 'ok', { label: t('chat.quotes_undo'), onClick: () => setQuotes((now) => (now.length ? now : was)) });
                }}>
                {t('chat.quotes_clear')}
              </button>
            </div>
          )}
          {!quotesFold && (
            <div className="chat-quotes-list">
              {quotes.map((q, i) => {
                const n = i + 1;
                const live = liveRange(q.range);
                const open = quotes.length === 1 || quoteOpen === q.key;
                const remove = (
                  <button type="button" className="btn btn-plain btn-icon btn-sm" onClick={() => setQuotes((all) => all.filter((x) => x.key !== q.key))} aria-label={t('chat.quote_remove')} title={t('chat.quote_remove')}>
                    <X size={14} />
                  </button>
                );
                if (!open) {
                  return (
                    <div key={q.key} className="chat-quote-chip chat-quote-row">
                      <button type="button" className="chat-quote-num" disabled={!live} onClick={() => revealRange(q.range, stopFollow)} aria-label={t('chat.quote_jump')} title={live ? t('chat.quote_jump') : undefined}>
                        {n}
                      </button>
                      <button
                        type="button"
                        className="chat-quote-line grow"
                        onClick={() => {
                          setQuoteOpen(q.key);
                          requestAnimationFrame(() => claimFocus(document.querySelector(`[data-quote-note="${id}:${q.key}"]`)));
                        }}
                        title={t('chat.quote_edit')}
                      >
                        <span className="chat-quote-lq">{q.quote.replace(/\s+/g, ' ')}</span>
                        <span className="chat-quote-ln" data-empty={q.note.trim() ? undefined : ''}>
                          {q.note.trim() ? q.note.replace(/\s+/g, ' ') : t('chat.quote_no_note')}
                        </span>
                      </button>
                      {remove}
                    </div>
                  );
                }
                return (
                  <div key={q.key} className="chat-quote-chip">
                    <span className="chat-quote-num" aria-hidden="true">
                      {n}
                    </span>
                    <div className="grow">
                      <p
                        className="chat-quote-q"
                        data-jump={live ? '' : undefined}
                        title={live ? t('chat.quote_jump') : undefined}
                        onMouseDown={(e) => e.preventDefault()}
                        onClick={() => revealRange(q.range, stopFollow)}
                      >
                        {tr?.enabled && q.alignment && <span className="quote-scope" title={q.alignment.source}>{t(`chat.scope_${q.alignment.kind}`)}</span>}
                        {q.quote}
                      </p>
                      <textarea
                        className="chat-quote-n"
                        data-quote-note={`${id}:${q.key}`}
                        rows={1}
                        value={q.note}
                        placeholder={t('chat.sel_comment_ph')}
                        aria-label={t('chat.quote_note', { n })}
                        ref={(el) => {
                          if (el && !el.dataset.sized) {
                            el.dataset.sized = '1';
                            el.style.height = 'auto';
                            el.style.height = `${el.scrollHeight}px`;
                          }
                        }}
                        onChange={(e) => {
                          const v = e.target.value;
                          setQuotes((all) => all.map((x) => (x.key === q.key ? { ...x, note: v } : x)));
                        }}
                        onInput={(e) => {
                          e.currentTarget.style.height = 'auto';
                          e.currentTarget.style.height = `${e.currentTarget.scrollHeight}px`;
                        }}
                        onKeyDown={(e) => {
                          // 写完评论按 Enter：回到输入框接着写（不在这里发出去）；Esc 也是
                          if (imeComposing(e)) {
                            e.stopPropagation();
                            return;
                          }
                          if ((e.key === 'Enter' && !e.shiftKey) || e.key === 'Escape') {
                            e.preventDefault();
                            claimFocus(area.current);
                          }
                        }}
                      />
                    </div>
                    {remove}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
      {files.length > 0 && (
        <AttachmentList
          items={files}
          onView={(f) => setViewImg(f.key)}
          onRemove={(f) => removeFiles([f])}
          onCancelAll={() => removeFiles(uploading ? files.filter((f) => !f.path) : files)}
          onRetry={(f) => uploads.retry(f.key)}
          onRetryAll={() => files.filter((f) => f.state === 'error').forEach((f) => uploads.retry(f.key))}
        />
      )}
      </div>
      {viewIdx >= 0 && (
        <ImageViewer
          images={imageFiles.map((f) => ({ url: f.url, name: f.name }))}
          index={viewIdx}
          onClose={() => setViewImg(null)}
        />
      )}
      {suggestion && touch && (
        <div className="chat-next-row">
          <button type="button" className="chat-next" onClick={applySuggestion} title={t('chat.suggest_hint')}>
            <Sparkle size={14} aria-hidden="true" />
            <span className="chat-next-label">{t('chat.next_step')}</span>
            <span className="ellipsis">{suggestion}</span>
            <ArrowRight size={14} aria-hidden="true" />
          </button>
        </div>
      )}
      <div className={`chat-input-box${topBanner ? ' has-limit-dock' : ''}`}>
        {topBanner}
        {active && !offline && !caps?.assistant && (caps?.route_selection || models?.provider?.name || status?.next_profile) && (
          <SwitchProfile id={id} agent={agentId} status={status} current compact manage canSwitch={phase === 'idle'} />
        )}
        <input
          ref={picker}
          type="file"
          multiple
          hidden
          onChange={(e) => {
            addFiles([...e.target.files]);
            e.target.value = '';
          }}
        />
        {skillPicker.content}
        {refConflict && <div className="skill-warning" role="status">{t('chat.skill_context')}</div>}
        <SkillChips text={text} catalog={catalog} area={area} setText={setText} caretTo={caretTo} disabled={disabled} />
        <SwarmEasterEgg enabled={Boolean(AGENT_NAMES[agentId])} textareaRef={area} text={text} />
        <textarea
          ref={area}
          aria-label={t('chat.workspace.message')}
          rows={1}
          // 不自动把第一个字母变大写（手机、Mac 都会）：常打命令、文件名、代码
          autoCapitalize="none"
          value={text}
          disabled={disabled && !draftOnly}
          placeholder={suggestion ?? t(draftOnly ? 'chat.placeholder_draft' : offline ? 'chat.placeholder_offline' : disabled ? `chat.placeholder_${phase}` : running ? 'chat.placeholder_running' : touch ? 'chat.placeholder_touch' : 'chat.placeholder')}
          onChange={(e) => {
            // 软键盘可能只触发 input，没有空格 keydown。粘贴、联想和组字不接受预测。
            if (touch && suggestion && e.target.value === ' ' && e.nativeEvent.inputType === 'insertText' && !e.nativeEvent.isComposing) {
              applySuggestion();
              return;
            }
            hist.current = -1;
            setMentOff(null);
            setText(e.target.value);
            setCaret(e.target.selectionStart ?? e.target.value.length);
          }}
          onSelect={(e) => setCaret(e.currentTarget.selectionStart ?? 0)}
          onKeyDown={draftOnly ? undefined : onKey}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
          onPaste={(e) => {
            if (draftOnly) return;
            // 截图、从文件管理器复制的文件都收成附件
            const list = [...(e.clipboardData?.files ?? [])];
            if (list.length) {
              e.preventDefault();
              addFiles(list);
            }
          }}
        />
        {suggestion && !touch && (
          <button type="button" className="chat-suggest-key" onClick={applySuggestion} title={t('chat.suggest_hint')}>
            <kbd>Tab</kbd>
          </button>
        )}
        <div className="chat-input-tools">
          <button type="button" ref={addButton} className="btn btn-plain btn-icon chat-add-btn" aria-label={t('draft.plus')} aria-haspopup="menu"
            data-pop-anchor="" aria-expanded={menu === 'add'} onMouseDown={(e) => e.preventDefault()} onClick={openAdd}>
            <Plus size={21} aria-hidden="true" />
          </button>
          {agentId === 'codex' && !messageReply && (
            <button type="button" className="btn btn-plain chat-chip ct-open" aria-haspopup="dialog" onClick={() => onAction('all')}>
              <Plus size={16} aria-hidden="true" />{t('ct.title')}
            </button>
          )}
          <button type="button" className="btn btn-plain btn-icon chat-attach-btn" onClick={() => picker.current?.click()} disabled={disabled} aria-label={t('chat.attach')} title={t('chat.attach_hint')}>
            <Paperclip size={17} />
          </button>
          {/* 引用文件与选择技能 */}
          <button type="button" className="btn btn-plain btn-icon chat-trigger-btn" onMouseDown={(e) => e.preventDefault()} onClick={() => insertTrigger('@')} disabled={disabled} aria-label={t('chat.mention')} title={t('chat.mention_hint')}>
            <AtSign size={17} />
          </button>
          <button type="button" className="btn btn-plain chat-chip chat-trigger-btn skill-trigger" onMouseDown={(e) => e.preventDefault()} onClick={() => skillPicker.open()} disabled={disabled || sending} aria-label={t('chat.skill_pick')} title={t('chat.skill_pick_hint')}>
            <Sparkles size={17} />{t('chat.skill_pick')}
          </button>
          {caps.mode !== false && (
            <button type="button" className="btn btn-plain chat-chip chat-chip-mode" data-mode={status?.mode ?? ''} aria-label={`${t('chat.mode_pick')} · ${modeText}`} data-pop-anchor="" aria-expanded={menu === 'mode'} disabled={!modeReady} onClick={() => setMenu(menu === 'mode' ? null : 'mode')} title={t('chat.mode_pick')}>
              <ShieldCheck size={14} aria-hidden="true" />
              <span className="ellipsis">{modeText}</span>
              <ChevronDown size={13} aria-hidden="true" />
            </button>
          )}
          {/* 以前说过的话：点开搜（电脑上 Ctrl+R），选一句接到输入框里 */}
          <button type="button" className="btn btn-plain btn-icon chat-inputs-btn" data-pop-anchor="" aria-expanded={menu === 'inputs'} disabled={disabled} onClick={() => setMenu(menu === 'inputs' ? null : 'inputs')} aria-label={t('chat.inputs')} title={touch ? t('chat.inputs') : t('chat.inputs_hint')}>
            <History size={17} />
          </button>
          {handoff && (
            <button
              type="button"
              className="btn btn-plain chat-chip chat-handoff-btn"
              data-pop-anchor=""
              aria-expanded={menu === 'handoff'}
              aria-haspopup="menu"
              disabled={handoff.disabled}
              onClick={() => setMenu(menu === 'handoff' ? null : 'handoff')}
              title="换人接下一棒：带当前前情切换到其他 Agent"
            >
              {handoff.busy ? <LoaderCircle size={14} className="spin" aria-hidden="true" /> : <ArrowRightLeft size={14} aria-hidden="true" />}
              <span className="ellipsis">换人</span>
              <ChevronDown size={13} aria-hidden="true" />
            </button>
          )}
          {elsewhere && (
            <button type="button" className="btn btn-plain chat-chip chat-worktree-btn" data-pop-anchor="" aria-expanded={menu === 'worktree'} disabled={!ready} onClick={() => setMenu(menu === 'worktree' ? null : 'worktree')} title={elsewhere}>
              <GitBranch size={14} aria-hidden="true" />
              <span className="ellipsis">{t('chat.wt_chip')}</span>
            </button>
          )}
          {/* 中间的空白里一行很淡的快捷键小提示（只在电脑上），按场景挑：运行中提停止、立即发送，打着字提换行 */}
          <span className="grow chat-keyhint-slot">
            <KeyHint ids={running ? ['stop', canNow && 'now'].filter(Boolean) : text ? ['newline', 'history_search'] : ['quick', 'find', 'history', 'history_search', 'jump', 'help', 'side_tab', 'new', caps.mode !== false && 'mode'].filter(Boolean)} />
          </span>
          {/* 还在跑的后台子代理、命令：点了打开右侧的“任务” */}
          {bg.subagent > 0 && (
            <button type="button" className="btn btn-plain chat-chip chat-bg-on" onClick={() => onSide('tasks')} title={t('chat.bg_agents', { count: bg.subagent })}>
              <Bot size={14} aria-hidden="true" />
              {bg.subagent}
            </button>
          )}
          {bg.shell > 0 && (
            <button type="button" className="btn btn-plain chat-chip chat-bg-on" onClick={() => onSide('tasks')} title={t('chat.bg_shells', { count: bg.shell })}>
              <Activity size={14} aria-hidden="true" />
              {bg.shell}
            </button>
          )}
          {caps.models !== false && (
          <button
            type="button"
            className="btn btn-plain chat-chip chat-model-btn"
            data-pop-anchor=""
            aria-expanded={menu === 'model'}
            disabled={phase === 'detached'}
            onClick={() => setMenu(menu === 'model' ? null : 'model')}
            title={view.mismatch ? t('chat.model_mismatch', { model: view.mismatch }) : view.pending ? t('chat.model_pending') : status?.actual_model ? t('chat.model_actual', { model: status.actual_model }) : t('chat.model_pick')}
          >
            {view.mismatch && <TriangleAlert size={13} className="chat-warn" aria-label={t('chat.model_mismatch', { model: view.mismatch })} />}
            <span className="chat-model-label">
              <span className="ellipsis">{view.mismatch || view.label || t('chat.model')}</span>
              {chipEffort.value && effortsFor(agentId, chipOpt).includes(chipEffort.value) && <span className="chat-chip-sub" data-default={chipEffort.isDefault ? '' : undefined}>{t(`chat.effort_${chipEffort.value}`, { defaultValue: chipEffort.value })}</span>}
            </span>
            {agentId === 'codex' && status?.fast && <Rabbit size={12} className="chat-chip-fast-on" aria-label={t('chat.fast')} />}
            <ChevronDown size={13} aria-hidden="true" />
          </button>
          )}
          {caps.usage !== false && <ContextRing used={status?.context} window={usage?.window} compact={usage?.compact} onClick={() => onAction('ctx_pop')} />}
          {(running || (stopBusy && !draft)) && (
            <button
              type="button"
              className={`btn btn-icon chat-send chat-stop${!showStop && agentId !== 'codex' ? ' chat-stop-extra' : ''}${stopBusy ? ' is-busy' : ''}`}
              onMouseDown={(e) => e.preventDefault()}
              onClick={stop}
              disabled={stopBusy || disabled || waiting}
              aria-busy={stopBusy}
              aria-label={stopBusy ? t('chat.stopping') : t('chat.stop')}
              title={stopBusy ? t('chat.stopping') : t('chat.stop_hint')}
            >
              {stopBusy ? <LoaderCircle size={15} className="spin" /> : <Square size={14} fill="currentColor" />}
            </button>
          )}
          {state === 'ready' ? (
            <button
              type="button"
              className="btn btn-primary btn-icon chat-send chat-continue"
              onMouseDown={(e) => e.preventDefault()}
              onClick={resumeStopped}
              disabled={sending || disabled || waiting}
              aria-busy={sending}
              aria-label={t('chat.continue_turn')}
              title={t('chat.continue_hint')}
            >
              {sending ? <LoaderCircle size={16} className="spin" aria-hidden="true" /> : <Play size={16} fill="currentColor" aria-hidden="true" />}
            </button>
          ) : !showStop && (
            <>
              {nowButton}
              {waiting && canSend && <span className="chat-wait muted small">{t('rlink.send_wait')}</span>}
              <button type="button" className="btn btn-primary btn-icon chat-send" onMouseDown={(e) => e.preventDefault()} onClick={() => send(false, canLater && queueFirst)} disabled={disabled || sending || uploading || !canSend || waiting} aria-label={sendLabel} title={sendLabel}>
                {sending ? <LoaderCircle size={18} className="spin" /> : <ArrowUp size={18} />}
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
}

// ---------------- 状态 ----------------

function CodexCommandNotice({ id, notice, canSend }) {
  const { t } = useT();
  const toast = useToast();
  const [clientId] = useState(() => newSubmitId());
  const [sent, setSent] = useState(false);
  const check = async () => {
    if (!canSend || sent) return;
    setSent(true);
    try {
      const r = await api.post(`/instances/${id}/chat/input`, {
        text: t('chat.verify_commands_prompt'), images: [], client_id: clientId,
      });
      if (r?.delivered === false) {
        setSent(false);
        toast(t('chat.not_delivered'), 'error');
      }
    } catch (e) {
      setSent(false);
      toast(errorText(t, e), 'error');
    }
  };
  return (
    <div className="chat-status" role="status">
      <span className={notice.failed ? 'chat-status-err' : undefined}>
        {notice.failed && t('chat.late_command_failed')}
        {notice.pending > 0 && t('chat.pending_commands', { n: notice.pending })}
      </span>
      {notice.failed && canSend && (
        <button type="button" className="chat-more" disabled={sent} onClick={check}>
          {t('chat.verify_commands')}
        </button>
      )}
    </div>
  );
}

/**
 * 输入框上面的状态提示：空闲、运行中不显示（运行中对话流的最后有“正在…”），
 * 只有要注意的状态（等你确认、在等选择、重连中、出错）才出现。
 * 电脑离线也在这里说（对话标签不叠浮层，免得挡住消息）。
 */
function StatusNotice({ status, online, offline }) {
  const { t } = useT();
  if (!status) return null;
  const { phase, tool, error, reason } = status;
  if (!online) {
    return (
      <div className="chat-status chat-status-off" role="status">
        {offline ? <WifiOff size={14} aria-hidden="true" /> : <span className="chat-status-dot" aria-hidden="true" />}
        <span className="ellipsis">{t(offline ? 'chat.offline_status' : 'chat.reconnecting')}</span>
        <span className="chat-status-dots" aria-hidden="true">
          <i />
          <i />
          <i />
        </span>
      </div>
    );
  }
  if (phase === 'idle' && status.codex_quota) return null;
  if (!error && (phase === 'idle' || phase === 'running' || phase === 'detached')) return null;
  // 会话接不上：原因已经写在上面的说明里
  if (phase === 'detached' && ['resume_failed', 'profile_unavailable', 'workspace_unavailable'].includes(reason)) return null;
  const label = phase === 'detached' && reason === 'not_attached' ? 'chat.phase_not_attached' : `chat.phase_${phase}`;
  return (
    <div className="chat-status" data-phase={phase}>
      <span className="chat-status-dot" aria-hidden="true" />
      <span className="grow ellipsis">
        {phase === 'running' && tool ? t('chat.running_tool', { tool }) : t(label)}
        {error && <span className="chat-status-err"> · {error}</span>}
      </span>
    </div>
  );
}

/** 对话区右上角：右侧面板的开关（浮在对话上面，不占一行） */
function SideToggle({ side, onSide }) {
  const { t } = useT();
  // Codex 的侧栏有“资源”（生成的图片、产出的文件），按钮的说明里写上
  const label = useContext(AgentCtx).id === 'codex' ? t('chat.side_toggle_codex') : t('chat.side_toggle');
  const [reactor] = useReactor();
  return (
    <button type="button" className="btn btn-plain btn-icon chat-side-toggle" onClick={() => onSide(side ? null : reactor ? 'reactor' : 'changes')} aria-pressed={Boolean(side)} aria-label={label} title={label}>
      <PanelRight size={17} />
    </button>
  );
}

/** 先显示出来的那句最多留多久（一直没进记录：多半是没发成，错误另有提示） */
const ECHO_MAX_MS = 120000;

/**
 * 刚发出去、记录里还没有的那句话。Codex 要等它把这一轮准备好（连 MCP 服务等）才把这句写进记录，
 * 常常要十来秒，这段时间对话里什么都没有，像是没发出去。所以先显示出来，记录里有了新的一句就换成真的那条；
 * Codex 未确认收到原话就被停时，保留到继续发送；其他结束或超时清除。输入框发送时发 `ll-chat-sent:{id}`（detail 为空是撤回）。
 */
function useSentEcho(id, items, phase, unconfirmed) {
  const [echo, setEcho] = useState(null);
  const lastUser = useMemo(() => {
    for (let i = items.length - 1; i >= 0; i -= 1) if (items[i].k === 'user') return items[i].key;
    return null;
  }, [items]);
  const lastRef = useRef(lastUser);
  lastRef.current = lastUser;
  useEffect(() => {
    const on = (e) => {
      if (e.detail?.resume) setEcho((prev) => prev && { ...prev, ran: false });
      else setEcho(e.detail ? { ...e.detail, after: lastRef.current, ran: false } : null);
    };
    window.addEventListener(`ll-chat-sent:${id}`, on);
    return () => window.removeEventListener(`ll-chat-sent:${id}`, on);
  }, [id]);
  useEffect(() => {
    if (!echo) return;
    if (lastUser !== echo.after) setEcho(null);
    else if (phase === 'running' && !echo.ran) setEcho({ ...echo, ran: true });
    else if (echo.ran && !unconfirmed && phase !== 'running' && phase !== 'approval') setEcho(null);
  }, [echo, lastUser, phase, unconfirmed]);
  useEffect(() => {
    if (!echo) return undefined;
    const timer = setTimeout(() => setEcho(null), ECHO_MAX_MS);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [echo?.after, echo?.text]);
  return echo;
}

function SentEchoThumb({ url, label, onOpen }) {
  const isApi = typeof url === 'string' && url.startsWith('/') && !url.startsWith('/api/');
  const genSrc = useGenSrc(isApi ? url : null);
  const src = isApi ? genSrc : url;
  const [broken, setBroken] = useState(false);
  return (
    <button type="button" className="chat-user-img" onClick={onOpen} aria-label={label} title={label} disabled={broken}>
      {broken ? <ImageIcon size={18} aria-hidden="true" /> : src ? <img src={src} alt="" onError={() => setBroken(true)} /> : <LoaderCircle size={16} className="spin" aria-hidden="true" />}
    </button>
  );
}

function SentEcho({ echo }) {
  const { t } = useT();
  const [viewImg, setViewImg] = useState(null);
  const images = usePreviewUrls(echo.images);
  return (
    <div className="chat-user chat-user-echo">
      {images.length > 0 && (
        <div className="chat-user-imgs">
          {images.map((u, i) => (
            <SentEchoThumb key={`${u}#${i}`} url={u} label={t('chat.image_n', { n: i + 1, total: images.length })} onOpen={() => setViewImg(i)} />
          ))}
          {viewImg != null && images[viewImg] && (
            <ImageViewer images={images.map((url) => ({ url }))} index={viewImg} onClose={() => setViewImg(null)} />
          )}
        </div>
      )}
      {echo.text && (
        <div className="chat-bubble">
          <UserText text={echo.text} />
        </div>
      )}
    </div>
  );
}

/** Claude Code 没在运行或没接上对话界面时的说明 */
/**
 * 草稿页发出的第一句（shared/firstSend.js）：会话还没起来时先显示出来，下面一行“正在启动…”；
 * 起来了自动发出去。没起来时字不丢：重试，或者带着字回到草稿换个类型、项目。
 */
function FirstSend({ id, first, onBack }) {
  const { t } = useT();
  const [busy, setBusy] = useState(false);
  const [viewImg, setViewImg] = useState(null);
  const tasks = useSyncExternalStore(first.uploads.subscribe, first.uploads.getSnapshot);
  const firstImages = first.files.filter((f) => f.image && f.url);
  const pending = first.state !== 'sent' && first.files.length > 0;
  const hasDocs = !pending && first.files.some((f) => !f.image);
  const failed = first.state === 'failed';
  const why = (f) => {
    if (f.localError) return t(f.localError);
    if (f.kind === 'instance') return t(`instance.error.${f.code}`, { defaultValue: t('instance.error.other') });
    if (f.kind === 'detached') return t(`chat.detached_${f.reason}_title`, { defaultValue: t('chat.first_timeout') });
    if (f.kind === 'timeout') return t('chat.first_timeout');
    return f.error?.message === 'not_delivered' ? t('chat.not_delivered') : errorText(t, f.error);
  };
  const retry = async () => {
    setBusy(true);
    try {
      await retryFirst(id);
    } finally {
      setBusy(false);
    }
  };
  // 放回输入框：会话起来了（只是发送出错）时在这里接着发
  const toInput = () => {
    const restoredFiles = first.files.map(f => {
      const ready = attachmentState(f, tasks);
      return ready.path ? { ...ready, restored: true } : f;
    });
    const x = dropFirst(id);
    if (x) window.dispatchEvent(new CustomEvent(`ll-chat-fill:${id}`, { detail: { text: x.original, skills: x.skills, restoredFiles } }));
  };
  return (
    <>
      <div className="chat-user">
        {pending && (
          <AttachmentList
            items={first.files.map((f) => attachmentState(f, tasks))}
            lockedDone
            onView={(f) => setViewImg(firstImages.findIndex((image) => image.index === f.index))}
            onRemove={(f) => cancelFirstFile(id, f.index)}
            onCancelAll={() => {
              // 不要在取消整批附件后自动发出缺少附件的第一句。
              const x = dropFirst(id);
              if (x?.skills?.length) window.dispatchEvent(new CustomEvent(`ll-chat-fill:${id}`, { detail: { text: x.original, skills: x.skills, restoredFiles: [] } }));
              else if (x?.text) window.dispatchEvent(new CustomEvent(`ll-chat-insert:${id}`, { detail: x.text }));
            }}
            onRetryAll={failed ? retry : () => tasks.filter((f) => f.state === 'error').forEach((f) => first.uploads.retry(f.key))}
          />
        )}
        {firstImages.length > 0 && (!pending || viewImg != null) && (
          <div className="chat-user-imgs">
            {!pending && firstImages.map((f, i) => {
              const label = t('chat.image_n', { n: i + 1, total: firstImages.length });
              return (
                <button key={f.url} type="button" className="chat-user-img" onClick={() => setViewImg(i)} aria-label={label} title={label}>
                  <img src={f.url} alt="" />
                </button>
              );
            })}
            {viewImg != null && firstImages[viewImg] && (
              <ImageViewer
                images={firstImages.map((f) => ({ url: f.url, name: f.file?.name }))}
                index={viewImg}
                onClose={() => setViewImg(null)}
              />
            )}
          </div>
        )}
        {(first.text || hasDocs) && (
          <div className="chat-bubble">
            {first.text}
            {hasDocs && (
              <span className="chat-bubble-files">
                {first.files.filter((f) => !f.image).map((f, n) => (
                  // eslint-disable-next-line react/no-array-index-key -- 同名文件也要分开
                  <span key={n} className="chat-bubble-file">
                    <FileText size={14} aria-hidden="true" />
                    <span className="ellipsis">{f.file.name}</span>
                  </span>
                ))}
              </span>
            )}
          </div>
        )}
      </div>
      {failed ? (
        <div className="chat-first-fail" role="alert">
          {canRecoverFirst(first) && <b>{t(first.fail.kind === 'send' ? 'chat.first_send_failed' : 'chat.first_start_failed')}</b>}
          <span>
            {why(first.fail)} {t('chat.first_kept')}
          </span>
          <span className="chat-acts">
            {canRecoverFirst(first) && <Button variant="secondary" busy={busy} onClick={retry}>
              {t('chat.first_retry')}
            </Button>}
            {first.fail.kind === 'send' ? (
              <Button variant="secondary" onClick={toInput}>
                {t('chat.first_to_input')}
              </Button>
            ) : (
              onBack && (
                <Button variant="secondary" onClick={onBack}>
                  {t('chat.first_back')}
                </Button>
              )
            )}
          </span>
        </div>
      ) : first.state !== 'sent' && (
        <p className="chat-first-wait">
          <LoaderCircle size={14} className="spin" aria-hidden="true" />
          {first.state === 'sending' ? t('chat.first_sending') : t('chat.first_waiting')}
          {first.state === 'waiting' && <span className="muted">{t('chat.first_waiting_note')}</span>}
        </p>
      )}
    </>
  );
}

function Detached({ id, status }) {
  const { t, i18n } = useT();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const reason = status?.reason ?? 'starting';
  const run = async (path, body) => {
    setBusy(true);
    try {
      await api.post(path, body);
      setConfirming(false);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(false);
    }
  };
  const relaunch = () => run(`/instances/${id}/chat/relaunch`);
  // 以前的会话（升级前开的、在终端里自己开的 Claude Code / Codex）：后台等它这一轮做完自动转到对话模式、
  // 接着同一段对话，也可以现在就转
  const adoptable = reason === 'not_attached';
  const key = adoptable ? 'adopt_wait' : reason;
  const adoptNow = () => run(`/instances/${id}/chat/adopt`);
  // 有的状态没有说明：不能用 defaultValue: ''，空的兜底值会让 i18next 显示键名（配置了 returnEmptyString: false）
  const bodyKey = `chat.detached_${key}_body`;
  const body = reason === 'profile_unavailable' ? errorText(t, { code: status.error }) : i18n.exists(bodyKey) ? t(bodyKey) : '';
  const retry = ['profile_unavailable', 'workspace_unavailable', 'app_server', 'claude_sdk'].includes(reason) || reason?.startsWith?.('agy_');
  return (
    <div className="chat-detached">
      {(reason === 'starting' || reason === 'adopting' || reason === 'switching' || adoptable) && <LoaderCircle size={18} className="spin" aria-hidden="true" />}
      <b>{t(`chat.detached_${key}_title`, { defaultValue: t('chat.detached_starting_title') })}</b>
      {reason === 'workspace_unavailable' && status.error && <p dir="auto" style={{ overflowWrap: 'anywhere' }}>{status.error}</p>}
      {body && <p className="muted">{body}</p>}
      {reason === 'resume_failed' && (
        <>
          {status?.error && <p className="chat-note">{t('chat.detached_resume_failed_detail', { detail: status.error })}</p>}
          <div className="chat-acts">
            <Button busy={busy} onClick={() => run(`/instances/${id}/chat/input`, { text: '/new', images: [] })}>
              {t('chat.resume_failed_new')}
            </Button>
            <Button variant="ghost" onClick={() => window.dispatchEvent(new Event(`ll-chat-resume:${id}`))}>
              {t('chat.resume_failed_pick')}
            </Button>
            <Button variant="ghost" busy={busy} onClick={relaunch}>
              {t('chat.relaunch_app_server')}
            </Button>
          </div>
        </>
      )}
      {adoptable && (
        <div className="chat-acts">
          {confirming ? (
            <>
              <p className="chat-note" style={{ flexBasis: '100%', margin: 0 }}>
                {t('chat.adopt_now_confirm')}
              </p>
              <Button busy={busy} onClick={adoptNow}>
                {t('chat.adopt_now')}
              </Button>
              <Button variant="ghost" onClick={() => setConfirming(false)}>
                {t('action.cancel')}
              </Button>
            </>
          ) : (
            <Button variant="ghost" onClick={() => setConfirming(true)}>
              {t('chat.adopt_now')}
            </Button>
          )}
        </div>
      )}
      {(reason === 'claude_sdk' || reason?.startsWith?.('agy_')) && status?.error && <p className="chat-note chat-sdk-error">{status.error}</p>}
      {(reason === 'not_running' || reason === 'ended' || retry) && (
        <div className="chat-acts">
          <Button busy={busy} onClick={relaunch}>
            {t(retry ? 'chat.relaunch_app_server' : status?.session_id ? 'chat.relaunch_resume' : 'chat.relaunch')}
          </Button>
        </div>
      )}
    </div>
  );
}

const STATE_ICONS = { running: LoaderCircle, done: Check, completed: Check, failed: X, killed: CircleStop, stopped: CircleStop, ended: CircleDashed };

function TaskState({ state }) {
  const { t } = useT();
  const Icon = STATE_ICONS[state] ?? CircleDashed;
  return (
    <span className="chat-task-state" data-state={state} title={t(`chat.state_${state}`, { defaultValue: state })}>
      <Icon size={14} className={state === 'running' ? 'spin' : ''} aria-hidden="true" />
    </span>
  );
}

/** 后台命令：命令、状态、输出（展开后运行中每 2 秒刷新）、停止 */
function ShellTask({ id, shell }) {
  const { t } = useT();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [out, setOut] = useState(null);
  const confirm = useConfirm();
  const [stopping, setStopping] = useState(false);
  const running = shell.state === 'running';
  // 对话记录里没有的（/clear、/new 之前启动的）：没有输出文件，按命令停
  const unlisted = !shell.tool_use_id;
  useEffect(() => {
    if (!open || unlisted) return undefined;
    let alive = true;
    let timer = null;
    const load = async () => {
      try {
        const d = await api.get(`/instances/${id}/chat/task/output?tool=${encodeURIComponent(shell.tool_use_id)}`);
        if (alive) setOut(d);
      } catch {
        if (alive) setOut({ text: '', missing: true });
      }
      if (alive && running) timer = setTimeout(load, 2000);
    };
    load();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [open, running]);
  // 停止会结束这条命令（构建、服务、测试……），先确认
  const stop = async () => {
    const ok = await confirm({ title: t('chat.task_stop_title'), body: shell.command, confirm: t('chat.task_stop_confirm'), danger: true });
    if (!ok) return;
    setStopping(true);
    try {
      await api.post(`/instances/${id}/chat/task/stop`, unlisted ? { command: shell.command } : { tool: shell.tool_use_id });
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setStopping(false);
    }
  };
  const started = shell.started ? Date.parse(shell.started) : shell.age != null ? shell.seen - shell.age * 1000 : null;
  const parsed = useMemo(() => parseCommandSummary(shell.command), [shell.command]);
  return (
    <li className="chat-task" data-state={shell.state}>
      <div className="chat-task-head">
        <TaskState state={shell.state} />
        <button type="button" className="chat-task-main" onClick={() => setOpen(!open)} aria-expanded={open}>
          <span className="chat-task-cmd-row">
            <code className="ellipsis">{parsed.summary || shell.command}</code>
            {parsed.isMultiLine && <span className="chat-cmd-badge">{t('chat.cmd_lines', { count: parsed.lineCount })}</span>}
          </span>
          <span className="chat-note ellipsis">
            {[shell.description, t(`chat.state_${shell.state}`, { defaultValue: shell.state }), started && running ? duration(Date.now() - started) : null].filter(Boolean).join(' · ')}
          </span>
        </button>
        <CmdCopyBtn text={parsed.raw} />
        {running && (
          <Button variant="danger" className="chat-task-stop" busy={stopping} onClick={stop}>
            {t('chat.task_stop')}
          </Button>
        )}
      </div>
      {open && (
        <div className="chat-task-body">
          {/* 上面一行放不下完整的命令：展开后完整显示，可以复制 */}
          <CommandCodeBlock parsed={parsed} />
          {unlisted ? null : out == null ? <LoaderCircle size={14} className="spin" /> : out.missing ? <p className="chat-note">{t('chat.task_no_output')}</p> : <Pre text={out.text || t('chat.task_empty_output')} />}
          {out?.truncated && <p className="chat-note">{t('chat.task_output_tail')}</p>}
          {shell.summary && <p className="chat-note">{shell.summary}</p>}
        </div>
      )}
    </li>
  );
}

/** 一个子代理的步骤（“任务”面板里点开） */
function AgentDetail({ id, agent, onBack, parentLive }) {
  const { t } = useT();
  const { agentFlow, active = true } = useContext(SideCtx);
  const { id: provider } = useContext(AgentCtx);
  const agy = provider === 'agy';
  const { data, items, error, done, retry, checked, timedOut } = useAgentSteps(id, { agent: agent.id, tool: agent.tool_use_id, enabled: true, live: parentLive ?? agent.state === 'running' });
  const receipt = data?.receipt || agent.receipt;
  const childStatus = agy && data && (data.detail === 'recorded' || data.detail === 'empty' || data.items?.length);
  const live = childStatus ? !done : (agent.state ?? 'running') === 'running' && !done;
  const state = data?.failed || agent.state === 'failed' ? 'failed'
    : childStatus ? (done ? 'ended' : 'running')
    : agy || (agentFlow && ['stopped', 'killed'].includes(agent.state)) ? agent.state ?? 'ended'
    : live ? 'running' : done ? 'done' : agent.state ?? 'ended';
  const body = useRef(null);
  const steps = useRef(null);
  // 跟着最新的步骤走（停在底部时）；.chat-side-detail > .chat-side-body 是 overflow:visible，实际滚动容器是外层 .chat-side > .chat-side-body
  const { setScrollRef: setBodyScrollRef, setContentRef: setStepsRef } = useFollow(body, steps, [items], active);
  const setBodyRef = useCallback((node) => {
    setBodyScrollRef(node?.closest('.chat-side > .chat-side-body') || node);
  }, [setBodyScrollRef]);
  return (
    <div className="chat-side-detail" data-flow={agentFlow || undefined}>
      <header className="chat-side-head">
        <button type="button" className="btn btn-plain btn-icon" autoFocus={agentFlow} onClick={onBack} aria-label={t('chat.back')} title={t('chat.back')}>
          <ArrowLeft size={18} />
        </button>
        <TaskState state={state} />
        <b className="grow ellipsis" title={agent.description || agent.type || ''}>
          {agent.description || agent.type || t('chat.agents_title')}
        </b>
        {/* OrbitDock 顶栏已提供全局放大/还原按钮，避免在 AgentDetail 内重复出现第二个 ⤢ */}
      </header>
      <div className="chat-side-body" ref={setBodyRef}>
        <p className="side-card side-agent-meta">
          {agentFlow && <AgentConnection agent={agent} state={state} provider={provider} />}
          {[!childStatus && (agent.state === 'launched' || data?.launched) && t('chat.launch_note'), agent.type, agent.model && modelLabel(agent.model), (data?.effort ?? agent.effort) ? t(`chat.effort_${data?.effort ?? agent.effort}`, { defaultValue: data?.effort ?? agent.effort }) : null, agent.background ? t('chat.agent_background') : null, agent.worktree ? t('chat.agent_worktree') : null, agent.started && new Date(agent.started).toLocaleString(), !agy && t('chat.agent_steps', { count: stepCount(items) })].filter(Boolean).join(' · ')}
        </p>
        {/* 派给它的任务说明（Codex 的是加密的，没有） */}
        {agent.prompt && (
          <details className="chat-thinking chat-agent-prompt" open={agy}>
            <summary>{t('chat.agent_prompt')}</summary>
            <Pre text={agent.prompt} />
          </details>
        )}
        {receipt && (agy || !items.length) && <Pre text={receipt} />}
        <AgentReadStatus data={data} error={error} retry={retry} checked={checked} timedOut={timedOut} />
        <div className="chat-items" ref={setStepsRef}>
          <BranchContext.Provider value={null}>
            <Rows id={id} scope={agent.id ?? agent.tool_use_id ?? 'agent'} items={items} live={live} />
          </BranchContext.Provider>
        </div>
      </div>
    </div>
  );
}

/**
 * 输入框上面一条：正在跑的子代理（每个一枚，显示名字和正在做的那一步），点了在右侧面板里看它的步骤。
 * Claude 按服务端的任务列表（后台运行的子代理只有它知道还在不在跑），Codex 按对话条目。
 */
function AgentStrip({ id, items, live, bg, onOpen }) {
  const { t } = useT();
  const { agentFlow } = useContext(SideCtx);
  const { id: agent } = useContext(AgentCtx);
  const all = useMemo(() => conversationAgents(items, live, agent), [items, live, agent]);
  const fromItems = all.filter((a) => a.state === 'running');
  const codex = agent === 'codex';
  const claude = agent === 'claude';
  const polling = claude && (bg.subagent > 0 || fromItems.length > 0);
  const { data } = usePoll(`/instances/${id}/chat/tasks`, { enabled: polling, every: 3000 });
  // 不轮询了（状态栏没有子代理、条目里也没有在跑的）就别再用最后一次的快照，否则做完了还显示“运行中”
  const running = claude ? (polling ? data?.agents ?? [] : []).filter((a) => a.state === 'running') : fromItems;
  // 服务端还没列出来（刚派出去）时先按对话条目
  const list = running.length || !claude ? running : fromItems;
  if (!list.length) return null;
  const chips = list.slice(0, 3).map((a) => {
    const step = a.last_tool ? `${a.last_tool.name} ${toolSummary(a.last_tool.name, a.last_tool.input)}` : null;
    return (
      <button key={a.id ?? a.tool_use_id} type="button" className="chat-agent-chip" data-accent={agentFlow ? agentAccent(a) : undefined} onClick={() => onOpen(a)} title={[a.description, step].filter(Boolean).join('\n')}>
        {agentFlow ? <span className="agent-signal" aria-hidden="true" /> : <LoaderCircle size={12} className="spin" aria-hidden="true" />}
        <b className="ellipsis">{a.description || a.type || t('chat.agents_title')}</b>
        {step && <span className="ellipsis mono">{step}</span>}
      </button>
    );
  });
  const allButton = (
    <button type="button" className="chat-agent-chip chat-agent-more" onClick={() => onOpen(null)}>
      {agentFlow ? <AgentHub running /> : <Bot size={14} aria-hidden="true" />}
      {t(codex ? 'chat.codex_agent_show_all' : 'chat.agent_show_all', { n: codex ? all.length : list.length })}
    </button>
  );
  return (
    <div className="chat-agent-strip" data-flow={agentFlow || undefined} data-codex={codex || undefined} role="group" aria-label={t('chat.agents_running', { count: list.length })}>
      {allButton}
      {agentFlow || codex ? (
        <div className="agent-chip-scroll" onFocus={({ target }) => {
          if (target.matches(':focus-visible')) target.scrollIntoView({ block: 'nearest', inline: 'nearest' });
        }}>
          {chips}
        </div>
      ) : chips}
    </div>
  );
}

// ---------------- 右侧面板：改动、任务、用量、设置 ----------------

/** 打开着、需要时每隔一会儿重新取一次 */
function usePoll(url, { enabled = true, every = 0, deps = [] } = {}) {
  const [data, setData] = useState(null);
  const [error, setError] = useState(null);
  useEffect(() => {
    if (!enabled) return undefined;
    let alive = true;
    let timer = null;
    let misses = 0;
    const load = async () => {
      try {
        const d = await api.get(url);
        if (!alive) return;
        setData(d);
        setError(null);
        misses = 0;
      } catch (e) {
        if (!alive) return;
        setError(e);
        // 连不上（客户端在重启、更新、网络断了）：过一会儿自己再取，不用等用户重新打开
        if (e.code === 'CLIENT_UNREACHABLE' || e.code === 'NETWORK') {
          misses += 1;
          timer = setTimeout(load, Math.min(2000 * misses, 15000));
          return;
        }
      }
      if (alive && every) timer = setTimeout(load, document.hidden ? every * 3 : every);
    };
    load();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [url, enabled, ...deps]);
  return { data, error };
}

/** 会话用量：先读共享缓存立即展示，再按需请求服务端并回写缓存；任意来源更新缓存时同步刷新。 */
function useCachedUsage(id, { enabled = true, deps = [] } = {}) {
  const device = usageDeviceKey(terminalDevice(id) ?? selectedDevice());
  const [data, setData] = useState(() => readInstanceUsage(device, id));
  const [error, setError] = useState(null);
  useEffect(() => {
    setData(readInstanceUsage(device, id));
    setError(null);
  }, [device, id]);
  useEffect(() => subscribeUsage((detail) => {
    if (detail.device !== device) return;
    setData((prev) => {
      if (detail.kind === 'profile' || detail.id !== id) {
        const pid = prev?.profile_id || prev?.account?.id;
        if (prev?.agent !== detail.agent || pid !== detail.profileId) return prev;
      }
      return readInstanceUsage(device, id);
    });
  }), [device, id]);
  useEffect(() => {
    if (!enabled) return undefined;
    let alive = true;
    let timer = null;
    let misses = 0;
    const load = async () => {
      try {
        const d = await api.get(`/instances/${id}/chat/usage`);
        if (!alive) return;
        const stored = writeInstanceUsage(device, id, d);
        setData(stored);
        setError(null);
        misses = 0;
      } catch (e) {
        if (!alive) return;
        setError(e);
        if (e.code === 'CLIENT_UNREACHABLE' || e.code === 'NETWORK') {
          misses += 1;
          timer = setTimeout(load, Math.min(2000 * misses, 15000));
        }
      }
    };
    load();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [device, id, enabled, ...deps]);
  return { data, error };
}

function SideEmpty({ icon: Icon, text, sub = null }) {
  return (
    <div className="chat-side-empty">
      {Icon && <Icon size={20} aria-hidden="true" />}
      <p>{text}</p>
      {sub && <small>{sub}</small>}
    </div>
  );
}

function ChangesTab({ id, items, onTab }) {
  const { t } = useT();
  const { open: openFile, cwd } = useContext(PreviewCtx);
  // 对话有新内容时重新取（改动只会在工具调用之后出现）
  const n = items.length;
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const timer = setTimeout(() => setTick((x) => x + 1), 800);
    return () => clearTimeout(timer);
  }, [n]);
  const { data, error } = usePoll(`/instances/${id}/chat/changes`, { deps: [tick] });
  const files = data?.files ?? [];
  const sum = files.reduce((a, f) => ({ add: a.add + f.add, del: a.del + f.del }), { add: 0, del: 0 });
  return (
    <>
      {!data && !error && <div className="side-loading"><LoaderCircle size={16} className="spin" /></div>}
      {error && !data && <p className="chat-note">{errorText(t, error)}</p>}
      {data && files.length === 0 && <SideEmpty icon={FileDiff} text={t('chat.changes_empty')} />}
      {files.length > 0 && (
        <>
          <div className="side-card side-change-head">
            <div className="chat-side-sum">
              <span>{t('chat.changes_sum', { count: files.length })}</span>
              <DiffStat stat={sum} />
            </div>
            <div className="side-change-bar" aria-hidden="true">
              <span style={{ flexGrow: sum.add }} /><span style={{ flexGrow: sum.del }} />
            </div>
          </div>
          <ul className="chat-files-list side-change-list">
            {files.map((f) => {
              const abs = absPath(f.path, cwd);
              const open = () => openFile?.({ ep: fileEndpoints(id), path: abs, list: files.map((x) => absPath(x.path, cwd)), diff: true });
              return (
                <li key={f.path} title={f.path}>
                  <button type="button" className="chat-file-row" onClick={open} disabled={!openFile} aria-label={`${t('chat.file_open')} ${f.path}`}>
                    <span className="side-row-ico is-brand" aria-hidden="true">
                      <FileDiff size={15} />
                    </span>
                    <span className="ellipsis">
                      {/* 文件名突出，目录淡一点 */}
                      <b>{fileName(f.path)}</b>
                      <span className="chat-file-dir">{relDir(abs, cwd)}</span>
                    </span>
                    <DiffStat stat={f} />
                    <ChevronRight size={14} className="side-row-chev" aria-hidden="true" />
                  </button>
                </li>
              );
            })}
          </ul>
          <Button variant="secondary" className="side-full-btn" icon={GitBranch} onClick={() => onTab('git')}>
            {t('chat.changes_git')}
          </Button>
        </>
      )}
    </>
  );
}

/** 文件所在的目录，相对对话所在的目录写（在里面时） */
function relDir(abs, cwd) {
  const dir = abs.slice(0, Math.max(0, abs.search(/[\\/][^\\/]*$/)));
  const base = cwd?.replace(/[\\/]+$/, '');
  if (base && dir === base) return '';
  if (base && dir.startsWith(base) && /[\\/]/.test(dir[base.length])) return dir.slice(base.length + 1);
  return dir.replace(/^\/(home|Users)\/[^/]+/, '~');
}

/** 子代理的步骤数（工具调用次数） */
const stepCount = (items) => items.reduce((n, it) => n + (it.k === 'assistant' ? (it.blocks ?? []).filter((b) => b.t === 'tool_use').length : 0), 0);

/** 选中的子代理：按 id 找，没有 id（还没交回结果）时按启动它的工具调用 */
const sameAgent = (a, sel) => Boolean(sel && ((sel.id && a.id === sel.id) || (sel.tool_use_id && a.tool_use_id === sel.tool_use_id)));

/** 子代理列表里的一行：状态、名字、类型 · 模型 · 步数 · 用时，运行中的显示正在做的那一步 */
function AgentRow({ a, onOpen, thread, selected }) {
  const { t } = useT();
  const last = a.last_tool ? `${a.last_tool.name} ${toolSummary(a.last_tool.name, a.last_tool.input)}` : a.last_text;
  const name = a.description || a.type || t('chat.agents_title');
  const started = a.started ? Date.parse(a.started) : null;
  const end = a.state === 'running' ? Date.now() : a.updated;
  const time = started && end ? duration(end - started) : null;
  const meta = [
    !thread && a.state === 'launched' && t('chat.state_launched'), a.type, a.model && modelLabel(a.model),
    a.effort ? t(`chat.effort_${a.effort}`, { defaultValue: a.effort }) : null,
    a.steps != null ? t('chat.agent_steps', { count: a.steps }) : null, a.runs > 1 ? t('chat.agent_runs', { count: a.runs }) : null,
    !thread && time, a.background && t('chat.agent_background'),
  ].filter(Boolean).join(' · ');
  return (
    <li className="chat-task" data-state={a.state} data-accent={thread ? agentAccent(a) : undefined} data-selected={selected ? 'true' : undefined}>
      {thread}
      <button type="button" className="chat-task-head chat-task-main" aria-current={selected ? 'true' : undefined} onClick={() => onOpen(a)}>
        <TaskState state={a.state} />
        <span className="chat-task-text">
          <b className="ellipsis" title={name}>{name}</b>
          {thread && <span className="agent-state-label">{t(`chat.state_${a.state}`, { defaultValue: a.state })}{time && <span>{time}</span>}</span>}
          {meta && <span className="chat-note ellipsis" title={meta}>{meta}</span>}
          {last && (
            <span className="chat-note ellipsis mono" title={last}>
              {a.state === 'running' ? '▸ ' : ''}
              {last}
            </span>
          )}
        </span>
        <ChevronRight size={15} aria-hidden="true" />
      </button>
    </li>
  );
}

function AgentRoster({ id, agents, sel, onSel, live, children, empty }) {
  const { t } = useT();
  const { id: provider } = useContext(AgentCtx);
  const { agentFlow } = useContext(SideCtx);
  const [compact, setCompact] = useState(false);
  const list = useRef(null);
  const previous = useRef(null);
  // 详情替换了列表。返回时按子代理标识找回焦点，期间可能又派了新任务。
  useLayoutEffect(() => {
    if (agentFlow && !sel && previous.current) {
      const index = agents.findIndex(a => sameAgent(a, previous.current));
      list.current?.querySelectorAll('.chat-task-main')[index]?.focus();
    }
    previous.current = sel;
  }, [agentFlow, agents, sel]);
  const running = agents.filter(a => a.state === 'running').length;
  const row = (a, thread) => <AgentRow key={a.id ?? a.tool_use_id} a={a} onOpen={onSel} thread={thread} selected={sameAgent(a, sel)} />;
  const rosterBody = (
    <section className="side-section" ref={list}>
      <h4 className="chat-side-title">
        <Bot size={14} aria-hidden="true" /> {t('chat.agents_title')}
        <span className="chat-note">{running ? t('chat.n_running', { count: running }) : agents.length || ''}</span>
        {agentFlow && agents.length > 0 && <AgentViewSwitch compact={compact} onChange={setCompact} />}
      </h4>
      {children}
      {!agents.length ? empty : agentFlow && !compact ? (
        <AgentMap agents={agents} provider={provider} renderRow={row} />
      ) : (
        <ul className="chat-tasks">{agents.map(a => row(a))}</ul>
      )}
    </section>
  );
  // 选中子代理时：宽屏左保留拓扑、右展示详情；窄屏由 CSS 隐藏左栏，详情占满全宽并保留返回按钮
  if (sel) {
    const active = agents.find(a => sameAgent(a, sel)) ?? sel;
    return (
      <div className="chat-orbit-split">
        <div className="chat-orbit-split-left">{rosterBody}</div>
        <div className="chat-orbit-split-right">
          <AgentDetail parentLive={live} id={id} agent={active} onBack={() => onSel(null)} />
        </div>
      </div>
    );
  }
  return rosterBody;
}

/** 用一秒一跳的时钟刷新用时 */
function useTick(on = true) {
  const [, tick] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    if (!on) return undefined;
    const iv = setInterval(tick, 1000);
    return () => clearInterval(iv);
  }, [on]);
}

function CodexAgentConfig({ id, version, live, latestRejection }) {
  const { t } = useT();
  const { data, error } = usePoll(`/instances/${id}/chat/agent?diagnostics=true`, { deps: [version, live], every: 6000 });
  const limit = error ? t('chat.codex_count_unknown')
    : !data ? t('chat.agent_read_loading')
    : data.enabled === false ? t('chat.agent_disabled')
    : Number.isInteger(data.limit) ? t('chat.agent_limit', { n: data.limit }) : t('chat.agent_managed');
  const threads = error ? null : data?.threads;
  const dispatch = error ? null : data?.dispatch;
  const waits = [
    threads?.approval > 0 && t('chat.codex_wait_approval', { n: threads.approval }),
    threads?.input > 0 && t('chat.codex_wait_input', { n: threads.input }),
    dispatch?.paused && t('chat.codex_wait_paused'),
    dispatch?.queued > 0 && t('chat.codex_wait_local', { n: dispatch.queued }),
  ].filter(Boolean);
  return (
    <div className="side-card">
      <dl className="chat-agent-metrics">
        <dt>{t('chat.codex_dispatch_slots')}</dt><dd>{dispatch ? dispatch.limit : data && !error ? t('chat.codex_dispatch_inactive') : t('chat.codex_count_unknown')}</dd>
        <dt>{t('chat.codex_open_threads')}</dt><dd>{threads?.open ?? t('chat.codex_count_unknown')}</dd>
        <dt>{t('chat.codex_running_threads')}</dt><dd>{threads?.running ?? t('chat.codex_count_unknown')}</dd>
        <dt>{t('chat.codex_wait_reason')}</dt><dd>{waits.join(' · ') || t(threads ? 'chat.codex_wait_none' : 'chat.codex_count_unknown')}</dd>
      </dl>
      <p className="chat-note">{[version && `Codex ${version}`, limit, data?.key && !error && `agents.${data.key}`].filter(Boolean).join(' · ')}</p>
      {latestRejection && <p className="chat-note">{t('chat.codex_dispatch_error', { reason: t(`chat.codex_wait_${latestRejection}`) })}</p>}
    </div>
  );
}

/**
 * Codex 的子代理（从对话条目里找，没有服务端的任务列表）：点开看它的每一步。
 * sel / onSel：选中的子代理（ChatView 管，对话里的卡片也能直接打开到这里）。
 */
function AgentsTab({ id, items, live, sel, onSel, version }) {
  const { t } = useT();
  const { id: agentId } = useContext(AgentCtx);
  const agents = useMemo(() => conversationAgents(items, live, agentId).reverse(), [items, live, agentId]);
  useTick(agents.some((a) => a.state === 'running'));
  return (
    <AgentRoster id={id} agents={agents} sel={sel} onSel={onSel} live={live}
      empty={<SideEmpty icon={Bot} text={t('chat.agents_empty')} />}>
      {agentId === 'codex' && <CodexAgentConfig key={id} id={id} version={version} live={live}
        latestRejection={items.findLast((item) => item.k === 'agent_dispatch_error')?.reason} />}
    </AgentRoster>
  );
}

/** 子代理和后台命令。打开时每 2 秒刷新；点子代理看它的每一步，后台命令可以看输出、停止。sel / onSel 同 AgentsTab */
function TasksTab({ id, sel, onSel }) {
  const { t } = useT();
  const { data, error } = usePoll(`/instances/${id}/chat/tasks`, { every: 2000 });
  useTick();
  const agents = data?.agents ?? [];
  const shells = [...(data?.shells ?? [])].reverse();
  // 记录里没有、从进程里找到的：跑了多久按这次取到的时刻算
  const seen = useMemo(() => Date.now(), [data]);
  const unlisted = (data?.unlisted ?? []).map((u) => ({ ...u, state: 'running', seen }));
  const runningShells = shells.filter((s) => s.state === 'running').length + (data?.unlisted_shells ?? 0);
  const allEmpty = data && agents.length === 0 && shells.length === 0 && !data?.unlisted_shells;
  if (!sel && !data) {
    return error ? <p className="chat-note">{errorText(t, error)}</p> : <div className="side-loading"><LoaderCircle size={16} className="spin" /></div>;
  }
  if (!sel && allEmpty) return <SideEmpty icon={ListTodo} text={t('chat.agents_empty')} sub={t('chat.shells_empty')} />;
  return (
    <>
      <AgentRoster id={id} agents={agents} sel={sel} onSel={onSel}
        empty={<p className="chat-note">{t('chat.agents_empty')}</p>} />
      {!sel && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <Activity size={14} aria-hidden="true" /> {t('chat.shells_title')}
            <span className="chat-note">{runningShells ? t('chat.n_running', { count: runningShells }) : shells.length || ''}</span>
          </h4>
          {/* 状态栏上说在跑、对话记录里找不到的（子代理启动的、/clear 之前启动的） */}
          {data?.unlisted_shells > 0 && (
            <p className="chat-note chat-unlisted">{t(unlisted.length ? 'chat.shells_unlisted_found' : 'chat.shells_unlisted', { count: data.unlisted_shells })}</p>
          )}
          {unlisted.length > 0 && (
            <ul className="chat-tasks">
              {unlisted.map((s) => (
                <ShellTask key={`u:${s.command}`} id={id} shell={s} />
              ))}
            </ul>
          )}
          {shells.length === 0 ? (
            !data?.unlisted_shells && <p className="chat-note">{t('chat.shells_empty')}</p>
          ) : (
            <ul className="chat-tasks">
              {shells.map((s) => (
                <ShellTask key={s.tool_use_id} id={id} shell={s} />
              ))}
            </ul>
          )}
        </section>
      )}
    </>
  );
}

function Meter({ label, value, sub }) {
  const p = Math.max(0, Math.min(100, value));
  return (
    <div className="chat-meter" data-level={p > 85 ? 'high' : p > 60 ? 'mid' : 'low'}>
      <div className="chat-meter-head">
        <span>{label}</span>
        <b>{Math.round(p)}%</b>
      </div>
      <div className="chat-meter-bar">
        <i style={{ width: `${p}%` }} />
      </div>
      {sub && <span className="chat-note">{sub}</span>}
    </div>
  );
}

/** 重置时间：具体时间（浏览器时区，带偏移）和还剩多久，每半分钟更新 */
function ResetAt({ at }) {
  const { t } = useT();
  const [, tick] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    const iv = setInterval(tick, 30_000);
    return () => clearInterval(iv);
  }, []);
  // 给的是 17:59:59.94 这种，按整分钟显示（18:00）
  const when = Math.round(parseInstant(at) / 60_000) * 60_000;
  const ms = when - Date.now();
  if (!Number.isFinite(ms) || ms <= 0) return null;
  return (
    <span className="chat-reset" title={new Date(when).toString()}>
      <span>{t('chat.usage_reset_at', { at: formatTime(when) })}</span>
      <b>{t('chat.usage_left', { in: spanText(t, ms) })}</b>
    </span>
  );
}
const resetText = (_t, iso) => (iso ? <ResetAt at={iso} /> : '');

/** 账号邮箱：默认打码，点眼睛显示完整的（截屏、共享屏幕时不露出来）；show 由外面管，组织名跟着一起切 */
function MaskedEmail({ email, show, setShow }) {
  const { t } = useT();
  const label = t(show ? 'chat.email_hide' : 'chat.email_show');
  return (
    <>
      <span className="ellipsis mono" title={show ? email : undefined}>
        {show ? email : maskEmail(email)}
      </span>
      <button type="button" className="btn btn-plain btn-icon" onClick={() => setShow(!show)} aria-pressed={show} aria-label={label} title={label}>
        {show ? <EyeOff size={15} /> : <Eye size={15} />}
      </button>
    </>
  );
}

/** 金额：按币种显示（$12.34）；币种认不出来时退回“12.34 XXX” */
function money(n, currency) {
  try {
    return new Intl.NumberFormat(undefined, { style: 'currency', currency: currency || 'USD' }).format(n);
  } catch {
    return `${n.toFixed(2)} ${currency}`;
  }
}

/** 额度用完后接着用的“加油包”：Claude 的额外用量（Extra usage / usage credits，按量付费、按月封顶），
 *  Codex 的 credits 余额和重置机会。账号没有这些（API、第三方接口）时什么都不显示 */
function ExtraUsage({ lim }) {
  const { t } = useT();
  const ex = lim?.extra;
  const cr = lim?.credits;
  if (ex?.enabled && ex.limit > 0) {
    const pct = typeof ex.percent === 'number' ? ex.percent : ((ex.used ?? 0) / ex.limit) * 100;
    return <Meter label={t('chat.usage_extra')} value={pct} sub={t('chat.usage_extra_sub', { used: money(ex.used ?? 0, ex.currency), limit: money(ex.limit, ex.currency) })} />;
  }
  if (!ex && !cr) return null;
  return (
    <dl className="chat-kv">
      {ex && (
        <>
          <dt>{t('chat.usage_extra')}</dt>
          <dd>{ex.enabled ? t('chat.usage_extra_nolimit', { used: money(ex.used ?? 0, ex.currency) }) : t('chat.usage_extra_off')}</dd>
        </>
      )}
      {cr && (
        <>
          <dt>{t('chat.usage_credits')}</dt>
          <dd>{cr.unlimited ? t('chat.usage_credits_unlimited') : cr.has || cr.balance > 0 ? (cr.balance ?? 0).toLocaleString(undefined, { maximumFractionDigits: 2 }) : t('chat.usage_credits_none')}</dd>
        </>
      )}
    </dl>
  );
}

/** 重置卡（把限额立刻清零的机会）。Codex：用量里带着（app-server 给的每张卡，没给明细时只有张数）；
 *  Claude Code：客户端在后台终端里替你敲 /limit-reset 查（按种类：Fable、全部、5 小时、每周），用也是它去用。
 *  用之前都要确认；用完写出 CLI 的原话，再刷新用量 */
function ResetCards({ id, agentId, lim, isOfficial, onUsed }) {
  const { t } = useT();
  const confirm = useConfirm();
  const toast = useToast();
  const [rev, setRev] = useState(0);
  const [busy, setBusy] = useState(null);
  const [said, setSaid] = useState(null);
  const claude = agentId === 'claude' && isOfficial;
  const [force, setForce] = useState(false);
  const { data, error } = usePoll(`/instances/${id}/chat/resets${force ? '?force=1' : ''}`, { enabled: claude && rev > 0, deps: [rev] });
  const use = async (card, label, lines) => {
    const ok = await confirm({ title: t('chat.reset_use_title', { name: label }), body: (
        <span className="chat-reset-confirm">
          {[...(lines ?? []), t('chat.reset_use_body')].map((l, i) => (
            <span key={i}>{l}</span>
          ))}
        </span>
      ), confirm: t('chat.reset_use') });
    if (!ok) return;
    setBusy(card || 'any');
    setSaid(null);
    try {
      const r = await api.post(`/instances/${id}/chat/resets`, { card });
      const res = r?.result;
      const text = r?.message || t(`chat.reset_result_${res}`, { defaultValue: t('chat.reset_result_unknown') });
      setSaid({ ok: res === 'reset', text });
      toast(res === 'reset' ? t('chat.reset_done') : text);
      onUsed?.();
      if (claude) {
        setForce(true);
        setRev((x) => x + 1);
      }
    } catch (e) {
      setSaid({ ok: false, text: errorText(t, e) });
    } finally {
      setBusy(null);
    }
  };
  let rows = [];
  let note = null;
  if (agentId === 'codex') {
    const n = lim?.reset_credits ?? 0;
    if (Array.isArray(lim?.reset_cards) && lim.reset_cards.length > 0) {
      rows = lim.reset_cards.map((c) => ({
        key: c.id,
        card: c.id,
        name: c.title || t('chat.reset_codex'),
        sub: [c.description, c.expires_at ? t('chat.reset_use_by', { date: formatTime(c.expires_at) }) : null].filter(Boolean),
        disabled: c.status === 'redeeming',
      }));
    } else if (n > 0) {
      rows = [{ key: 'any', card: '', name: t('chat.reset_codex'), sub: [t('chat.usage_reset_credits_n', { n })] }];
    }
  } else if (claude) {
    if (!rev) return <button type="button" className="btn btn-ghost btn-sm side-reset-btn" onClick={() => setRev(1)}>{t('chat.limit.check_cards')}</button>;
    if (!data) {
      if (error) return null;
      return (
        <p className="chat-note">
          <LoaderCircle size={12} className="spin" /> {t('chat.reset_checking')}
        </p>
      );
    }
    const st = data.state;
    if (st === 'unsupported' || st === 'not_installed') return null;
    if (st === 'legacy') rows = [{ key: 'legacy', card: 'legacy', name: t('chat.reset_legacy'), sub: [t('chat.reset_legacy_sub')] }];
    else
      rows = (data.cards ?? []).map((c) => ({
        key: c.kind,
        card: c.kind,
        name: t(`chat.reset_kind_${c.kind.replace('-', '')}`, { defaultValue: c.kind }),
        sub: c.lines ?? [],
      }));
    if (st === 'logged_out') note = t('chat.reset_logged_out');
    else if (st === 'failed') note = t('chat.reset_failed');
    else if (rows.length === 0) note = data.message || t('chat.reset_none');
  }
  if (rows.length === 0 && !note && !said) return null;
  return (
    <div className="chat-resets">
      <h4 className="chat-side-title">
        {t('chat.usage_reset_credits')}
        {claude && (
          <button
            type="button"
            className="chat-more"
            disabled={busy != null}
            onClick={() => {
              setForce(true);
              setRev((x) => x + 1);
            }}
          >
            {t('chat.mcp_refresh')}
          </button>
        )}
      </h4>
      {rows.length > 0 && (
        <ul className="chat-reset-list">
          {rows.map((r) => (
            <li key={r.key}>
              <div className="chat-reset-txt">
                <b>{r.name}</b>
                {r.sub.map((l, i) => (
                  <small key={i}>{l}</small>
                ))}
              </div>
              <Button variant="secondary" disabled={busy != null || r.disabled} onClick={() => use(r.card, r.name, r.sub)}>
                {busy === (r.card || 'any') ? <LoaderCircle size={14} className="spin" /> : t('chat.reset_use')}
              </Button>
            </li>
          ))}
        </ul>
      )}
      {note && <p className="chat-note">{note}</p>}
      {said && <p className={`chat-note${said.ok ? '' : ' chat-warn'}`}>{said.text}</p>}
      {claude && data?.unusable?.length > 0 && (
        <details className="chat-reset-more">
          <summary>{t('chat.reset_unusable', { n: data.unusable.length })}</summary>
          {data.unusable.map((u) => (
            <p key={u.kind} className="chat-note">
              {u.text}
            </p>
          ))}
        </details>
      )}
      {claude && <p className="chat-note">{t('chat.reset_claude_note')}</p>}
    </div>
  );
}

function UsageTab({ id, status, data, error, refreshUsage, accountData, onCompact, onTab }) {
  const { t } = useT();
  const [reactor, setReactor] = useReactor();
  const { id: agentId, name: agentName, caps } = useContext(AgentCtx);
  const [refreshing, setRefreshing] = useState(false);
  const toast = useToast();
  const refresh = async () => {
    if (refreshing) return;
    setRefreshing(true);
    try {
      const r = await api.post(`/instances/${id}/chat/usage`, {});
      refreshUsage();
      if (r.stale || r.state !== 'ok') toast(t('cprof.usage_failed'), 'error');
      else toast(t('cprof.usage_auto_at', { at: new Date(r.at).toLocaleTimeString() }));
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setRefreshing(false);
    }
  };
  const [showAcct, setShowAcct] = useState(false);
  const info = resolveAccountInfo(t, agentId, accountData, data);
  const isContainer = Boolean(accountData?.data?.inst?.container);
  const planLabel = info.kind === 'api' ? null : formatPlanLabel(info.plan);
  const accountBlock = !isContainer && info.hasAccount && (
    <section className="side-card">
      <dl className="chat-kv">
        <dt>{t('chat.usage_account')}</dt>
        <dd className="chat-account">
          {info.rawEmail && !info.showSeparateEmail ? (
            <MaskedEmail email={info.rawEmail} show={showAcct} setShow={setShowAcct} />
          ) : info.kind === 'api' ? (
            <>
              <span className="ellipsis">{info.label}</span>
              <span className="muted"> · {t('usage.kind_api')}</span>
            </>
          ) : (
            <span className="ellipsis" title={showAcct ? info.fullLabel : undefined}>
              {info.label}
            </span>
          )}
        </dd>
        {info.showSeparateEmail && (
          <>
            <dt>{t('login.email')}</dt>
            <dd className="chat-account">
              <MaskedEmail email={info.rawEmail} show={showAcct} setShow={setShowAcct} />
            </dd>
          </>
        )}
        {info.org && (
          <>
            <dt>{t('chat.usage_org')}</dt>
            <dd className="ellipsis" title={showAcct ? info.org : undefined}>
              {showAcct ? info.org : maskEmails(info.org)}
            </dd>
          </>
        )}
        {planLabel && (
          <>
            <dt>{t('chat.usage_plan')}</dt>
            <dd>{planLabel}</dd>
          </>
        )}
      </dl>
    </section>
  );
  if (!data) {
    return (
      <>
        <h4 className="chat-side-title">
          <ChartPie size={14} aria-hidden="true" /> {t('chat.side_usage')}
        </h4>
        {accountBlock}
        {error ? <p className="chat-note">{errorText(t, error)}</p> : <div className="side-loading"><LoaderCircle size={16} className="spin" /></div>}
      </>
    );
  }
  // 和对话框的小圆环同一个算法（contextGauge）：设了自动压缩点就按压缩点算，另外写出最大上下文
  const g = contextGauge(data.context ?? 0, data.window, data.compact);
  const win = g.window;
  // 不是 Claude Code / Codex 自己报的窗口：标出是估的、按什么估的（第一轮回复后就是它报的）
  const est = win && data.window_source && data.window_source !== 'reported' ? t(`chat.usage_window_${data.window_source}`) : '';
  const cp = agentId === 'claude' ? data.compact : null;
  // Codex：设了 model_auto_compact_token_limit（看看的模型设置或 config.toml）时写出来；agy：模型设置里设了压缩点时
  const cxp = (agentId === 'codex' || agentId === 'agy') && data.compact?.at ? data.compact : null;
  const lim = data.limits;
  const stale = !!(data.version && data.installed && data.installed !== data.version && !versionAtLeast(data.version, String(data.installed).split('.').map((x) => parseInt(x, 10))));
  const swaps = agentId === 'codex' || agentId === 'agy' || !!caps?.sdk;
  const hasLimits = Boolean(lim && (lim.five_hour || lim.seven_day || lim.groups?.length > 0));
  const hasQuotaExtras = Boolean(
    lim?.extra ||
    lim?.credits ||
    lim?.reached ||
    (!lim?.live && lim?.fetched_at > 0) ||
    (agentId === 'codex' && ((Array.isArray(lim?.reset_cards) && lim.reset_cards.length > 0) || (lim?.reset_credits ?? 0) > 0)) ||
    (agentId === 'claude' && !lim?.provider),
  );
  const showQuotaCard = hasLimits || hasQuotaExtras;
  return (
    <>
      <h4 className="chat-side-title">
        <ChartPie size={14} aria-hidden="true" /> {t('chat.side_usage')}
        <button type="button" className="chat-more side-action-pill" disabled={refreshing} onClick={refresh}>
          <RefreshCw size={12} className={refreshing ? 'spin' : ''} aria-hidden="true" />
          {t('cprof.usage')}
        </button>
      </h4>
      {accountBlock}
      {showQuotaCard && (
        <section className="side-card">
          {lim?.five_hour && <Meter label={t('chat.usage_5h')} value={lim.five_hour.used} sub={resetText(t, lim.five_hour.resets_at)} />}
          {lim?.seven_day && <Meter label={t('chat.usage_7d')} value={lim.seven_day.used} sub={resetText(t, lim.seven_day.resets_at)} />}
          {Array.isArray(lim?.groups) &&
            lim.groups.map((grp) => (
              <Meter
                key={grp.id ?? grp.name}
                label={grp.window ? `${grp.group} · ${t(`chat.usage_win_${grp.window}`, { defaultValue: grp.window })}` : grp.name}
                value={grp.used}
                sub={resetText(t, grp.resets_at)}
              />
            ))}
          <ExtraUsage lim={lim} />
          <ResetCards key={id} id={id} agentId={agentId} lim={lim} isOfficial={!lim?.provider} onUsed={refreshUsage} />
          {lim?.reached && <p className="chat-note chat-warn">{t('chat.usage_reached')}</p>}
          {hasLimits && (
            <p className="chat-note">
              {lim.provider
                ? t('chat.usage_limits_note_provider', { provider: lim.provider })
                : t(agentId === 'agy' ? 'chat.usage_limits_note_agy' : lim.account ? 'chat.usage_limits_note_codex' : lim.live ? 'chat.usage_limits_note_live' : 'chat.usage_limits_note')}
            </p>
          )}
          {!lim?.live && lim?.fetched_at > 0 && <p className="chat-note">{t(hasLimits ? 'chat.usage_fetched' : 'chat.usage_stale', { ago: spanText(t, Date.now() - lim.fetched_at) })}</p>}
        </section>
      )}
      <section className="side-card">
        {g.total ? (
          <Meter
            label={t(g.at ? 'chat.usage_context_compact' : 'chat.usage_context')}
            value={g.p * 100}
            sub={
              g.at
                ? `${t('chat.usage_context_sub_compact', { used: tokens(g.used), at: tokens(g.at) })} · ${t(win ? 'chat.usage_context_max' : 'chat.usage_context_max_unknown', { n: tokens(win) })}${est ? ` · ${est}` : ''}`
                : `${t('chat.usage_context_sub', { used: tokens(g.used), total: tokens(win) })}${est ? ` · ${est}` : ''}`
            }
          />
        ) : (
          <p className="chat-note">{t('chat.usage_context_unknown', { used: tokens(g.used) })}</p>
        )}
        <div className="side-stats">
          <div>
            <span>{t('chat.usage_in')}</span>
            <b>{tokens(data.totals?.input)}</b>
          </div>
          <div>
            <span>{t('chat.usage_cache')}</span>
            <b>{tokens(data.totals?.cache_read)}</b>
          </div>
          <div>
            <span>{t('chat.usage_out')}</span>
            <b>{tokens(data.totals?.output)}</b>
          </div>
        </div>
        <dl className="chat-kv">
          <dt>{t('chat.usage_model')}</dt>
          <dd className="mono">{data.model ?? '—'}</dd>
          {cxp && (
            <>
              <dt>{t('chat.usage_autocompact')}</dt>
              <dd title={cxp.source && cxp.source !== 'agy' ? t('chat.usage_compact_from', { file: cxp.source }) : undefined}>
                {t(cxp.source === 'agy' ? 'chat.usage_compact_at_agy' : cxp.source === 'tuning' ? 'chat.usage_compact_at_env' : 'chat.usage_compact_at_file', { n: tokens(cxp.at), file: String(cxp.source ?? '').split(/[\\/]/).pop() })}
              </dd>
            </>
          )}
          {cp && (
            <>
              <dt>{t('chat.usage_autocompact')}</dt>
              <dd title={cp.source ? t('chat.usage_compact_from', { file: cp.source }) : undefined}>
                {!cp.enabled
                  ? t('chat.usage_compact_off')
                  : cp.at
                    ? t(cp.source === 'env' ? 'chat.usage_compact_at_env' : cp.per_model ? 'chat.usage_compact_at_model' : 'chat.usage_compact_at_file', { n: tokens(cp.at), file: String(cp.source ?? '').split(/[\\/]/).pop() })
                    : t('chat.usage_compact_auto')}
              </dd>
              <dt>{t('chat.usage_idle_compact')}</dt>
              <dd>{cp.idle ? t('chat.usage_idle_on', { n: tokens(cp.idle_min) }) : t('chat.usage_idle_off')}</dd>
            </>
          )}
          {(data.version || data.installed) && (
            <>
              <dt>{agentName}</dt>
              <dd>
                {data.version ?? data.installed}
                {/* 装了更新、这个对话还在用旧的：对话模式空闲时自己换上；终端里的要重开 */}
                {stale && <small className="chat-ver-note">{t(swaps ? 'chat.usage_ver_swap' : 'chat.usage_ver_reopen', { v: data.installed })}</small>}
              </dd>
            </>
          )}
        </dl>
        <Button variant="secondary" className="side-full-btn" onClick={onCompact} disabled={status?.phase !== 'idle' || !g.used}>
          {t('chat.usage_compact')}
        </Button>
      </section>
      {/* 上下文视图（默认关，每台设备自己记）：开了侧栏最前面多一个“上下文”圆环 */}
      <label className="side-card chat-rx-toggle">
        <span className="side-rx-text">
          <b>{t('chat.reactor_toggle')}</b>
          <small className="chat-note">{t('chat.reactor_toggle_desc')}</small>
        </span>
        <input
          className="side-switch"
          type="checkbox"
          role="switch"
          checked={reactor}
          onChange={(e) => {
            setReactor(e.target.checked);
            if (e.target.checked) onTab?.('reactor');
          }}
        />
      </label>
    </>
  );
}

// list_permission_rules 的来源 → 文件（能改的那三个）
const RULE_SRC = { userSettings: 'user', projectSettings: 'project', localSettings: 'local' };

/**
 * 权限规则、额外目录、MCP、hook、记忆文件（终端里 /permissions、/add-dir、/mcp、/hooks、/memory 能看能改的）。
 * 规则和目录写 settings 文件（Claude Code 盯着文件，马上生效）；MCP 开关、重连要进程在跑（没在跑时点了会先起）。
 * 进程在跑时用它自己报的（live）：规则带说明、MCP 带连接状态
 */
function ConfigTab({ id }) {
  const { t } = useT();
  const toast = useToast();
  const { open: openFile } = useContext(PreviewCtx);
  const [rev, setRev] = useState(0);
  const { data, error } = usePoll(`/instances/${id}/chat/config`, { deps: [rev] });
  const [busy, setBusy] = useState(null);
  const [rule, setRule] = useState({ list: 'allow', value: '', source: 'local' });
  const [dir, setDir] = useState('');
  const [login, setLogin] = useState(null);
  const [hookAdd, setHookAdd] = useState(false);
  if (!data) return error ? <p className="chat-note">{errorText(t, error)}</p> : <div className="side-loading"><LoaderCircle size={16} className="spin" /></div>;
  // /memory 里还没有的 CLAUDE.md：新建一个空的，马上在文件查看器里打开（查看器能编辑），跟 TUI 一样
  const newMemory = async (source) => {
    if (busy) return;
    setBusy(`mem:${source}`);
    try {
      const r = await api.post(`/instances/${id}/chat/config/memory`, { source });
      setRev((x) => x + 1);
      if (r?.path && openFile) openFile({ ep: fileEndpoints(id), path: r.path, edit: true });
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  const run = async (key, url, body) => {
    setBusy(key);
    try {
      await api.post(url, body);
      setRev((r) => r + 1);
      return true;
    } catch (e) {
      toast(errorText(t, e), 'error');
      return false;
    } finally {
      setBusy(null);
    }
  };
  const editRule = (body) => run(`${body.list}:${body.value}:${body.source}`, `/instances/${id}/chat/config/rule`, body);
  const mcpPost = (body) => api.post(`/instances/${id}/chat/config/mcp`, body);
  const live = data.live ?? null;
  const rules = live?.rules?.rules
    ? live.rules.rules.map((r) => ({ kind: r.behavior, rule: r.rule, source: RULE_SRC[r.source] ?? r.source, file: RULE_SRC[r.source], desc: r.description, off: r.notInEffect }))
    : data.rules.map((r) => ({ ...r, file: r.source }));
  const dirs = live?.rules?.workspaceDirectories
    ? live.rules.workspaceDirectories.map((d) => ({ path: d.path, source: RULE_SRC[d.source] ?? d.source, file: RULE_SRC[d.source] }))
    : (data.dirs ?? []).map((d) => ({ ...d, file: d.source }));
  const mcp = live?.mcp ?? null;
  const hooks = live?.hooks ?? null;
  const srcLabel = (s) => t(`chat.src_${s}`, { defaultValue: s });
  return (
    <>
      <section className="side-section">
        <h4 className="chat-side-title">
          <ShieldCheck size={14} aria-hidden="true" /> {t('chat.config_rules')}
          {rules.length > 0 && <span className="chat-note">{rules.length}</span>}
        </h4>
        {rules.length === 0 ? (
          <p className="chat-note">{t('chat.config_rules_empty')}</p>
        ) : (
          <ul className="chat-rules">
            {rules.map((r, n) => (
              // eslint-disable-next-line react/no-array-index-key -- 规则可能重复
              <li key={n} data-kind={r.kind} data-off={r.off ? '' : undefined}>
                <span className="badge">{t(`chat.rule_${r.kind}`)}</span>
                <code className="ellipsis" title={r.desc ? `${r.desc.prefix ?? ''}${r.desc.emphasis ?? ''}${r.desc.suffix ?? ''}` : r.rule}>
                  {r.rule}
                </code>
                <span className="chat-note">{srcLabel(r.source)}</span>
                {r.file && (
                  <button type="button" className="chat-more side-row-del" disabled={busy != null} aria-label={t('chat.config_remove')} title={t('chat.config_remove')} onClick={() => editRule({ list: r.kind, value: r.rule, source: r.file, add: false })}>
                    <X size={13} aria-hidden="true" />
                  </button>
                )}
              </li>
            ))}
          </ul>
        )}
        <form
          className="side-card side-micro-form"
          onSubmit={async (e) => {
            e.preventDefault();
            if (rule.value.trim() && (await editRule({ ...rule, value: rule.value.trim(), add: true }))) setRule((r) => ({ ...r, value: '' }));
          }}
        >
          <input className="chat-field" placeholder={t('chat.config_rule_ph')} value={rule.value} onChange={(e) => setRule((r) => ({ ...r, value: e.target.value }))} />
          <div className="side-micro-row">
            <Select className="chat-field" value={rule.list} onChange={(e) => setRule((r) => ({ ...r, list: e.target.value }))} aria-label={t('chat.config_rule_kind')}>
              {['allow', 'ask', 'deny'].map((k) => (
                <option key={k} value={k}>
                  {t(`chat.rule_${k}`)}
                </option>
              ))}
            </Select>
            <Select className="chat-field" value={rule.source} onChange={(e) => setRule((r) => ({ ...r, source: e.target.value }))} aria-label={t('chat.config_rule_where')}>
              {['local', 'project', 'user'].map((k) => (
                <option key={k} value={k}>
                  {srcLabel(k)}
                </option>
              ))}
            </Select>
            <Button type="submit" variant="secondary" disabled={busy != null || !rule.value.trim()}>
              {t('chat.config_add')}
            </Button>
          </div>
        </form>
      </section>

      <section className="side-section">
        <h4 className="chat-side-title">
          <FolderOpen size={14} aria-hidden="true" /> {t('chat.config_dirs')}
          {dirs.length > 0 && <span className="chat-note">{dirs.length}</span>}
        </h4>
        {dirs.length === 0 ? (
          <p className="chat-note">{t('chat.config_dirs_empty')}</p>
        ) : (
          <ul className="chat-rules">
            {dirs.map((d) => (
              <li key={`${d.source}:${d.path}`}>
                <code className="ellipsis" title={d.path}>
                  {d.path}
                </code>
                <span className="chat-note">{srcLabel(d.source)}</span>
                {d.file && (
                  <button type="button" className="chat-more side-row-del" disabled={busy != null} aria-label={t('chat.config_remove')} title={t('chat.config_remove')} onClick={() => editRule({ list: 'additionalDirectories', value: d.path, source: d.file, add: false })}>
                    <X size={13} aria-hidden="true" />
                  </button>
                )}
              </li>
            ))}
          </ul>
        )}
        <form
          className="side-card side-micro-form"
          onSubmit={async (e) => {
            e.preventDefault();
            if (dir.trim() && (await editRule({ list: 'additionalDirectories', value: dir.trim(), source: 'local', add: true }))) setDir('');
          }}
        >
          <div className="side-micro-inline">
            <input className="chat-field grow" placeholder={t('chat.config_dir_ph')} value={dir} onChange={(e) => setDir(e.target.value)} />
            <Button type="submit" variant="secondary" disabled={busy != null || !dir.trim()}>
              {t('chat.config_add')}
            </Button>
          </div>
        </form>
      </section>

      <section className="side-section">
        <h4 className="chat-side-title">
          <Plug size={14} aria-hidden="true" /> {t('chat.config_mcp')}
          {(mcp ? mcp.length : data.mcp.length) > 0 && <span className="chat-note">{mcp ? mcp.length : data.mcp.length}</span>}
        </h4>
        {mcp ? (
          mcp.length === 0 ? (
            <p className="chat-note">{t('chat.config_mcp_empty')}</p>
          ) : (
            <ul className="chat-rules">
              {mcp.map((m) => (
                <li key={m.name} className="chat-rule-stack" data-mcp={m.status}>
                  <div className="chat-rule-top">
                    <b className="ellipsis" title={m.error || m.serverInfo?.name || m.name}>
                      {m.name}
                    </b>
                    <span className="badge">{t(`chat.mcp_${m.status}`, { defaultValue: m.status })}</span>
                    {m.status === 'connected' && m.tools?.length > 0 && <span className="chat-note">{t('chat.mcp_tools', { count: m.tools.length })}</span>}
                  </div>
                  {m.source !== 'sdk' && (
                    <div className="chat-rule-acts">
                      {(m.status === 'failed' || m.status === 'needs-auth' || m.status === 'connected') && (
                        <button type="button" className="chat-more side-action-pill" disabled={busy != null} onClick={() => run(`r:${m.name}`, `/instances/${id}/chat/config/mcp`, { name: m.name, op: 'reconnect' })}>
                          {busy === `r:${m.name}` ? <LoaderCircle size={12} className="spin" /> : t('chat.mcp_reconnect')}
                        </button>
                      )}
                      {m.status === 'needs-auth' && (
                        <button type="button" className="chat-more side-action-pill" disabled={busy != null || login === m.name} onClick={() => setLogin(m.name)}>
                          {t('chat.mcp_login')}
                        </button>
                      )}
                      {m.status === 'connected' && ['http', 'sse'].includes(m.config?.type) && (
                        <button type="button" className="chat-more side-action-pill" disabled={busy != null} onClick={() => run(`o:${m.name}`, `/instances/${id}/chat/config/mcp`, { name: m.name, op: 'clear_auth' })}>
                          {busy === `o:${m.name}` ? <LoaderCircle size={12} className="spin" /> : t('chat.mcp_logout')}
                        </button>
                      )}
                      <button type="button" className="chat-more side-action-pill" disabled={busy != null} onClick={() => run(`t:${m.name}`, `/instances/${id}/chat/config/mcp`, { name: m.name, op: 'toggle', enabled: m.status === 'disabled' })}>
                        {busy === `t:${m.name}` ? <LoaderCircle size={12} className="spin" /> : t(m.status === 'disabled' ? 'chat.mcp_enable' : 'chat.mcp_disable')}
                      </button>
                    </div>
                  )}
                  {login === m.name && (
                    <McpLogin
                      name={m.name}
                      start={() => mcpPost({ name: m.name, op: 'auth' })}
                      submit={(url) => mcpPost({ name: m.name, op: 'callback', url })}
                      onCancel={() => setLogin(null)}
                      onDone={() => {
                        setLogin(null);
                        setRev((r) => r + 1);
                      }}
                    />
                  )}
                </li>
              ))}
            </ul>
          )
        ) : data.mcp.length === 0 ? (
          <p className="chat-note">{t('chat.config_mcp_empty')}</p>
        ) : (
          <ul className="chat-rules">
            {data.mcp.map((m) => (
              <li key={`${m.source}:${m.name}`}>
                <b className="ellipsis">{m.name}</b>
                <span className="chat-note">
                  {m.type} · {srcLabel(m.source)}
                </span>
              </li>
            ))}
          </ul>
        )}
      </section>

      {hooks && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <Wrench size={14} aria-hidden="true" /> {t('chat.config_hooks')}
            <button type="button" className="chat-more side-action-pill" onClick={() => setHookAdd(!hookAdd)}>
              <Plus size={12} aria-hidden="true" /> {t('chat.hook_add')}
            </button>
          </h4>
          {hookAdd && (
            <HookAdd
              id={id}
              events={live?.hook_events}
              onDone={() => {
                setHookAdd(false);
                setRev((r) => r + 1);
              }}
            />
          )}
          {hooks.length === 0 ? (
            <p className="chat-note">{t('chat.config_hooks_empty')}</p>
          ) : (
            <ul className="chat-rules">
              {hooks.map((h, n) => (
                // eslint-disable-next-line react/no-array-index-key -- 可能一样
                <li key={n} data-off={h.disabled ? '' : undefined}>
                  <span className="badge">{h.event}</span>
                  <code className="ellipsis" title={h.commandText}>
                    {h.matcher ? `[${h.matcher}] ` : ''}
                    {h.displayText}
                  </code>
                  <span className="chat-note">{h.sourceLabel}</span>
                  {/* settings 文件里的命令 hook 能删（插件带的、会话里注册的不能） */}
                  {RULE_SRC[h.source] && h.editable?.config?.type === 'command' && (
                    <button
                      type="button"
                      className="chat-more side-row-del"
                      disabled={busy != null}
                      aria-label={t('chat.config_remove')}
                      title={t('chat.config_remove')}
                      onClick={() => run(`h:${n}`, `/instances/${id}/chat/config/hook`, { source: RULE_SRC[h.source], event: h.event, matcher: h.editable.matcher ?? '', command: h.editable.config.command, add: false })}
                    >
                      <X size={13} aria-hidden="true" />
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      {data.memory?.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <FileText size={14} aria-hidden="true" /> {t('chat.config_memory')}
          </h4>
          <ul className="chat-rules">
            {data.memory.map((m) => (
              <li key={m.path} className={m.exists === false ? 'chat-mem-missing' : undefined}>
                <code className="ellipsis" title={m.path}>
                  {m.path}
                </code>
                <span className="chat-note">{m.exists === false ? t('chat.memory_missing', { src: srcLabel(m.source) }) : srcLabel(m.source)}</span>
                {m.exists === false ? (
                  <button type="button" className="chat-more side-action-pill" disabled={busy === `mem:${m.source}`} onClick={() => newMemory(m.source)}>
                    {busy === `mem:${m.source}` ? <LoaderCircle size={12} className="spin" aria-hidden="true" /> : <Plus size={12} aria-hidden="true" />} {t('chat.memory_create')}
                  </button>
                ) : (
                  openFile && (
                    <button type="button" className="chat-more side-action-pill" onClick={() => openFile({ ep: fileEndpoints(id), path: m.path })}>
                      {t('chat.config_open')}
                    </button>
                  )
                )}
              </li>
            ))}
          </ul>
        </section>
      )}
      {live?.sandbox && <SandboxRow id={id} sandbox={live.sandbox} onDone={() => setRev((r) => r + 1)} />}
      <div id={`subagents-${id}`}>
        <AgentsSection id={id} openFile={openFile} fileEp={fileEndpoints(id)} />
      </div>
      <div id={`plugins-${id}`}>
        <PluginsSection id={id} agent="claude" />
      </div>
      <p className="chat-note side-foot-note">{t(live ? 'chat.config_note_live' : 'chat.config_note')}</p>
    </>
  );
}

/** Antigravity（agy）的“设置”栏：MCP 服务器（支持启用/停用）、插件、代理、设置与权限摘要 */
function AgyConfigTab({ id }) {
  const { t } = useT();
  const toast = useToast();
  const { open: openFile } = useContext(PreviewCtx);
  const [rev, setRev] = useState(0);
  const { data, error } = usePoll(`/instances/${id}/chat/config`, { deps: [rev] });
  const [busy, setBusy] = useState(null);
  if (!data) return error ? <p className="chat-note">{errorText(t, error)}</p> : <div className="side-loading"><LoaderCircle size={16} className="spin" /></div>;
  const mcp = data.mcp ?? [];
  const agents = data.agents ?? [];
  const settings = data.settings ?? {};
  const hooks = Array.isArray(settings.hooks) ? settings.hooks : [];
  const perms = settings.permissions && typeof settings.permissions === 'object' ? settings.permissions : null;
  const sandbox = settings.sandbox;
  const hasSettings = Boolean(perms || sandbox != null || hooks.length > 0);
  const toggleMcp = async (m) => {
    setBusy(`mcp:${m.name}`);
    try {
      await api.post(`/instances/${id}/chat/config/mcp`, { name: m.name, op: 'toggle', enabled: !!m.disabled });
      setRev((r) => r + 1);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  return (
    <>
      <section className="side-section">
        <h4 className="chat-side-title">
          <Plug size={14} aria-hidden="true" /> {t('chat.config_mcp')}
          <button type="button" className="chat-more side-action-pill" onClick={() => setRev((r) => r + 1)}>
            <RefreshCw size={12} aria-hidden="true" /> {t('chat.mcp_refresh')}
          </button>
        </h4>
        {mcp.length === 0 ? (
          <p className="chat-note">{t('chat.config_mcp_empty')}</p>
        ) : (
          <ul className="chat-rules">
            {mcp.map((m) => (
              <li key={m.name} className="chat-rule-stack" data-off={m.disabled ? '' : undefined} data-mcp={m.disabled ? 'disabled' : 'connected'}>
                <div className="chat-rule-top">
                  <b className="ellipsis" title={m.url || m.command || m.name}>
                    {m.name}
                  </b>
                  {m.type && <span className="chat-note">{m.type}</span>}
                  <span className="badge">{t(m.disabled ? 'chat.mcp_disabled' : 'chat.mcp_connected')}</span>
                </div>
                <div className="chat-rule-acts">
                  <button type="button" className="chat-more side-action-pill" disabled={busy != null} onClick={() => toggleMcp(m)}>
                    {busy === `mcp:${m.name}` ? <LoaderCircle size={12} className="spin" /> : t(m.disabled ? 'chat.mcp_enable' : 'chat.mcp_disable')}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>

      <div id={`plugins-${id}`}>
        <PluginsSection id={id} agent="agy" />
      </div>

      <section id={`subagents-${id}`} className="side-section">
        <h4 className="chat-side-title">
          <Bot size={14} aria-hidden="true" /> {t('chat.subagents')}
        </h4>
        {agents.length === 0 ? (
          <p className="chat-note">{t('chat.agy_agents_empty')}</p>
        ) : (
          <ul className="chat-rules">
            {agents.map((a) => (
              <li key={`${a.source ?? ''}:${a.path ?? a.name}`}>
                <b className="ellipsis" title={a.description || a.name}>
                  {a.name}
                </b>
                {a.source && <span className="chat-note">{t(`chat.src_${a.source}`, { defaultValue: a.source })}</span>}
                {a.path && openFile && (
                  <button type="button" className="chat-more side-action-pill" onClick={() => openFile({ ep: fileEndpoints(id), path: a.path })}>
                    {t('chat.config_open')}
                  </button>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="side-section">
        <h4 className="chat-side-title">
          <ShieldCheck size={14} aria-hidden="true" /> {t('chat.agy_settings')}
          {settings.exists && settings.path && openFile && (
            <button type="button" className="chat-more side-action-pill" onClick={() => openFile({ ep: fileEndpoints(id), path: settings.path })}>
              {t('chat.config_open')}
            </button>
          )}
        </h4>
        {!hasSettings ? (
          <p className="chat-note">{t('chat.agy_settings_empty')}</p>
        ) : (
          <>
            {(perms || sandbox != null) && (
              <div className="side-card">
                <dl className="chat-kv">
                  {perms?.defaultMode && (
                    <>
                      <dt>{t('chat.mode_pick')}</dt>
                      <dd className="mono">{perms.defaultMode}</dd>
                    </>
                  )}
                  {sandbox != null && (
                    <>
                      <dt>{t('chat.sandbox')}</dt>
                      <dd className="mono">{typeof sandbox === 'object' ? String(sandbox.enabled ?? sandbox.mode ?? JSON.stringify(sandbox)) : String(sandbox)}</dd>
                    </>
                  )}
                </dl>
              </div>
            )}
            {['allow', 'ask', 'deny'].some((k) => Array.isArray(perms?.[k]) && perms[k].length > 0) && (
              <ul className="chat-rules">
                {['allow', 'ask', 'deny'].flatMap((kind) =>
                  (Array.isArray(perms?.[kind]) ? perms[kind] : []).map((r, n) => (
                    // eslint-disable-next-line react/no-array-index-key -- 规则可能重复
                    <li key={`${kind}:${n}`} data-kind={kind}>
                      <span className="badge">{t(`chat.rule_${kind}`)}</span>
                      <code className="ellipsis" title={String(r)}>
                        {String(r)}
                      </code>
                    </li>
                  )),
                )}
              </ul>
            )}
          </>
        )}
      </section>
      {hooks.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <Wrench size={14} aria-hidden="true" /> {t('chat.config_hooks')}
          </h4>
          <ul className="chat-rules">
            {hooks.map((h, n) => (
              // eslint-disable-next-line react/no-array-index-key -- 可能一样
              <li key={n}>
                <span className="badge">{h.event}</span>
                <code className="ellipsis" title={h.command}>
                  {h.matcher ? `[${h.matcher}] ` : ''}
                  {h.command}
                </code>
              </li>
            ))}
          </ul>
        </section>
      )}
      <p className="chat-note side-foot-note">{t('chat.agy_config_note')}</p>
    </>
  );
}

/**
 * 旁聊（/btw、/side，官方桌面端的 side chat）：在右边栏里，能看到主对话到现在的内容，可以接着追问；
 * 不进对话记录，也不打断正在跑的这一轮。每个会话一份，收起边栏还留着，“新旁聊”或刷新页面才清掉。
 * Claude：side_question 带上前面的问答；Codex：留着的临时分叉；agy：一个只读的旁聊会话（后端，见 Chat::btw）
 */
const sideChats = new Map();
const sideSubs = new Set();
const sideOf = (id) => sideChats.get(id) ?? { turns: [], busy: false, quote: '' };
const putSide = (id, v) => {
  sideChats.set(id, v);
  for (const f of sideSubs) f(id);
};
function useSideChat(id) {
  const [, bump] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    const f = (x) => x === id && bump();
    sideSubs.add(f);
    return () => sideSubs.delete(f);
  }, [id]);
  return sideOf(id);
}
/** 划词“旁聊”挂上来的那段：发出去时拼成引用块放在问题前面 */
const sideAsk = (quote, q) => (quote ? `${quote.split('\n').map((l) => `> ${l}`).join('\n')}\n\n${q}` : q);
/** quote：划词挂上来的原文（没写问题就问“这段是什么意思”） */
async function askSide(id, question, t, toast, quote = '', bypassTranslation = false, replaceKey = null) {
  const cur = sideOf(id);
  if (cur.busy) {
    toast(t('chat.side_busy'));
    return false;
  }
  const history = cur.turns
    .filter((x) => x.a && x.key !== replaceKey)
    .map((x) => ({ question: x.sentQuestion ?? x.full ?? x.q, response: x.a }));
  const q = question || (quote ? t('chat.side_quote_default') : '');
  const full = sideAsk(quote, q);
  const turn = {
    key: replaceKey || `${Date.now()}`,
    q,
    quote,
    full,
    a: null,
    translated: null,
    trFailed: false,
    sentQuestion: null,
  };
  const nextTurns = replaceKey
    ? cur.turns.map((x) => (x.key === replaceKey ? turn : x))
    : [...cur.turns, turn];
  putSide(id, { ...cur, turns: nextTurns, busy: true, quote: quote && !replaceKey ? '' : cur.quote });
  try {
    const body = { question: full, history, fresh: history.length === 0 };
    if (bypassTranslation) body.bypass_translation = true;
    const r = await api.post(`/instances/${id}/chat/btw`, body);
    const now = sideOf(id);
    if (!now.turns.includes(turn)) return;
    putSide(id, {
      ...now,
      turns: now.turns.map((x) =>
        x === turn
          ? {
              ...x,
              a: r?.response || t('chat.side_empty'),
              translated: r?.translated_response || null,
              trFailed: Boolean(r?.translation_failed),
              sentQuestion: r?.sent_question || full,
            }
          : x,
      ),
      busy: false,
    });
  } catch (e) {
    const now = sideOf(id);
    if (!now.turns.includes(turn)) return;
    putSide(id, {
      ...now,
      turns: now.turns.map((x) =>
        x === turn
          ? { ...x, a: '', err: errorText(t, e), isTranslatorErr: e?.code === 'TRANSLATOR_FAILED' }
          : x,
      ),
      busy: false,
    });
  }
  return true;
}
function resetSide(id) {
  if (!sideOf(id).turns.length) return;
  putSide(id, { ...sideOf(id), turns: [], busy: false });
  api.del(`/instances/${id}/chat/btw`).catch(() => {});
}

function SideTurnAnswer({ turn, toMain }) {
  const { t } = useT();
  const tr = useTranslator();
  const [mode, setMode] = useState(tr?.displayMode || 'translated');
  useEffect(() => setMode(tr?.displayMode || 'translated'), [tr?.displayMode]);
  const { a: original, translated } = turn;
  const hasTr = Boolean(translated && translated !== original);
  const shown = hasTr && mode === 'translated' ? translated : original;
  const srcLang = shortLangTag(tr?.state?.pinned_lang || tr?.state?.current_egress_lang, 'EN');
  const dstLang = shortLangTag(tr?.state?.user_lang, 'ZH');
  return (
    <>
      {hasTr ? (
        <div className="tr-block-bar tr-block-bar-compact">
          <span className="tr-chip">{t('translator.badge_pair', { src: srcLang, dst: dstLang })}</span>
          <div className="tr-mode-pills" role="group" aria-label={t('translator.display_mode')}>
            {['translated', 'bilingual'].map((m) => (
              <button
                key={m}
                type="button"
                className={`tr-pill ${mode === m ? 'active' : ''}`}
                aria-pressed={mode === m}
                onClick={() => setMode(m)}
              >
                {t(`translator.mode_${m}`)}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="tr-pill-mobile"
            aria-label={t('translator.display_mode')}
            onClick={() => setMode((m) => (m === 'translated' ? 'bilingual' : 'translated'))}
          >
            {t(`translator.mode_${mode}`)}
          </button>
        </div>
      ) : turn.trFailed ? (
        <div className="tr-block-bar tr-block-bar-compact">
          <span className="tr-chip tr-chip-err">{t('translator.side_tr_failed')}</span>
        </div>
      ) : null}
      {hasTr && mode === 'bilingual' ? (
        <div className="tr-wrap">
          <div className="tr-pair">
            <div className="tr-primary"><AssistantMarkdown text={translated} /></div>
            <div className="tr-original-box">
              <AssistantMarkdown text={original} />
            </div>
          </div>
        </div>
      ) : (
        <AssistantMarkdown text={shown} />
      )}
      <div className="chat-sidechat-acts">
        <SideCopy text={visibleAssistantText(translatedText(original, translated, mode), t)} />
        <button type="button" className="btn btn-plain btn-icon" onClick={() => toMain(visibleAssistantText(shown, t))} aria-label={t('chat.side_to_main')} title={t('chat.side_to_main')}>
          <CornerDownLeft size={14} />
        </button>
      </div>
    </>
  );
}

function SideChatTab({ id }) {
  const { t } = useT();
  const toast = useToast();
  const { turns, busy, quote, draft: text = '' } = useSideChat(id);
  const setText = (draft) => putSide(id, { ...sideOf(id), draft });
  const area = useRef(null);
  const end = useRef(null);
  const touch = touchUiDevice;
  useEffect(() => {
    if (!touch) area.current?.focus();
    const f = () => area.current?.focus();
    window.addEventListener(`ll-side-focus:${id}`, f);
    return () => window.removeEventListener(`ll-side-focus:${id}`, f);
  }, [id, touch]);
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'end' });
  }, [turns.length, busy]);
  const send = () => {
    const q = text.trim();
    if ((!q && !quote) || busy) return;
    setText('');
    askSide(id, q, t, toast, quote);
  };
  const toMain = (a) => window.dispatchEvent(new CustomEvent(`ll-chat-fill:${id}`, { detail: a }));
  return (
    <div className="chat-sidechat">
      {turns.length > 0 && <div className="chat-sidechat-head">
        <p className="chat-note">{t('chat.btw_note')}</p>
        <button type="button" className="btn btn-plain btn-sm" onClick={() => resetSide(id)} title={t('chat.side_new_hint')}>
            <Plus size={14} aria-hidden="true" /> {t('chat.side_new')}
        </button>
      </div>}
      <div className="chat-sidechat-list" aria-live="polite">
        {!turns.length && <div className="chat-sidechat-empty">
          <MessagesSquare size={30} aria-hidden="true" />
          <strong>{t('chat.side_empty_hint')}</strong>
          <p>{t('chat.btw_note')}</p>
          {!quote && !text && ['side_summary', 'side_next'].map((key) => (
            <button type="button" key={key} onClick={() => {
              setText(t(`chat.${key}`));
              area.current?.focus();
            }}>
              {t(`chat.${key}`)} <ArrowUp size={14} aria-hidden="true" />
            </button>
          ))}
        </div>}
        {turns.map((x) => (
          <div key={x.key} className="chat-sidechat-turn">
            {x.quote && <p className="chat-sidechat-quote">{x.quote}</p>}
            <p className="chat-sidechat-q">{x.q}</p>
            {x.a == null ? (
              <Spinner size={14} />
            ) : x.err ? (
              <div className="chat-sidechat-err-wrap">
                <p className="chat-sidechat-err">
                  <TriangleAlert size={13} aria-hidden="true" /> {x.err}
                </p>
                <div className="tr-fail-acts" style={{ marginTop: 4 }}>
                  <button
                    type="button"
                    className="btn btn-plain btn-sm"
                    disabled={busy}
                    onClick={() => askSide(id, x.q, t, toast, x.quote, false, x.key)}
                  >
                    {t('translator.retry_send')}
                  </button>
                  {x.isTranslatorErr && (
                    <button
                      type="button"
                      className="btn btn-plain btn-sm"
                      disabled={busy}
                      onClick={() => askSide(id, x.q, t, toast, x.quote, true, x.key)}
                    >
                      {t('translator.send_original_anyway')}
                    </button>
                  )}
                </div>
              </div>
            ) : (
              <SideTurnAnswer turn={x} toMain={toMain} />
            )}
          </div>
        ))}
        <div ref={end} />
      </div>
      {quote && (
        <div className="chat-sidechat-pin">
          <p>{quote}</p>
          <button type="button" className="btn btn-plain btn-icon" onClick={() => putSide(id, { ...sideOf(id), quote: '' })} aria-label={t('chat.side_quote_drop')} title={t('chat.side_quote_drop')}>
            <X size={14} />
          </button>
        </div>
      )}
      <form
        className="chat-sidechat-input"
        onSubmit={(e) => {
          e.preventDefault();
          send();
        }}
      >
        <textarea
          ref={area}
          rows={2}
          value={text}
          placeholder={t(quote ? 'chat.side_quote_placeholder' : 'chat.side_placeholder')}
          aria-label={t('chat.side_placeholder')}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey && !touch && !imeComposing(e)) {
              e.preventDefault();
              send();
            }
          }}
        />
        <button type="submit" className="btn btn-primary btn-icon" disabled={(!text.trim() && !quote) || busy} aria-label={t('chat.send')} title={t('chat.send')}>
          {busy ? <Spinner size={14} /> : <ArrowUp size={16} />}
        </button>
      </form>
    </div>
  );
}

function SideCopy({ text }) {
  const { t } = useT();
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return undefined;
    const timer = setTimeout(() => setDone(false), 1500);
    return () => clearTimeout(timer);
  }, [done]);
  return (
    <button type="button" className="btn btn-plain btn-icon" onClick={async () => (await copyText(text)) && setDone(true)} aria-label={t('action.copy')} title={t('action.copy')}>
      {done ? <Check size={14} /> : <Copy size={14} />}
    </button>
  );
}

const SIDE_TABS = ['btw', 'changes', 'outline', 'tasks', 'usage', 'config'];
const CODEX_TABS = ['btw', 'changes', 'outline', 'agents', 'resources', 'usage'];
const AGY_TABS = ['btw', 'changes', 'outline', 'agents', 'usage', 'config'];
const ALL_SIDE_TABS = new Set([...SIDE_TABS, ...CODEX_TABS, ...AGY_TABS, 'reactor']);

const RES_ICONS = { link: Globe, search: Search, image: ImageIcon };
const ART_ICONS = { image: ImageIcon, pdf: FileText, video: FileText, audio: FileText, text: FileText, file: FileText };

/** 对话生成的图片的显示地址：本机直接用接口地址，远程（经 WebRTC 转发）先取成 blob */
function useGenSrc(url) {
  const plain = plainLinksWork();
  const [blobSrc, setBlobSrc] = useState(null);
  useEffect(() => {
    if (plain || !url) return undefined;
    const scope = previewUrls();
    setBlobSrc(null);
    fetchRaw(url, { signal: scope.signal })
      .then((r) => r.blob())
      .then((b) => {
        const src = scope.create(b);
        if (src) setBlobSrc({ url, src });
      })
      // 取不到（图片已经没了等）：按坏图显示，不要一直转圈
      .catch(() => !scope.signal.aborted && setBlobSrc({ url, src: 'data:,' }));
    return scope.dispose;
  }, [plain, url]);
  if (!url) return null;
  return plain ? `/api${url}` : blobSrc?.url === url ? blobSrc.src : null;
}

function GenImage({ src, name }) {
  return src ? (
    <img src={src} alt={name} title={name} />
  ) : (
    <span className="chat-gen-wait">
      <LoaderCircle size={16} className="spin" />
    </span>
  );
}

/**
 * Codex 对话的“资源”栏：上面是这段对话生成的图片（每张有自己的地址，可以查看原图、下载），
 * 下面是对话里用到的网页、搜索、看过的图片（从已经载入的对话条目里找，最近的在前）。
 */
function ResourcesTab({ id, items }) {
  const { t } = useT();
  const list = useMemo(() => conversationResources(items), [items]);
  const { data } = usePoll(`/instances/${id}/chat/files`, { deps: [items.length] });
  const files = data?.items ?? [];
  const made = useContext(ArtifactCtx).list;
  if (!list.length && !files.length && !made.length) return <SideEmpty icon={Paperclip} text={t('chat.res_empty')} />;
  return (
    <>
      {files.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <ImageIcon size={14} aria-hidden="true" /> {t('chat.res_generated', { n: files.length })}
          </h4>
          <ul className="chat-gen">
            {files.map((f) => (
              <li key={f.name}>
                <GenFigure id={id} name={f.name} />
              </li>
            ))}
          </ul>
        </section>
      )}
      {made.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <FileText size={14} aria-hidden="true" /> {t('chat.res_made', { n: made.length })}
          </h4>
          <ul className="chat-rules chat-res">
            {made.map((a) => {
              const Icon = ART_ICONS[a.kind] ?? FileText;
              return (
                <li key={a.path}>
                  <Icon size={14} aria-hidden="true" />
                  <a className="ellipsis" href={artifactUrl(id, a.path, !a.viewable)} {...(a.viewable ? { target: '_blank', rel: 'noopener noreferrer' } : { download: a.name })} title={a.path}>
                    {a.name}
                  </a>
                  <a className="chat-more side-action-pill" href={artifactUrl(id, a.path, true)} download={a.name}>
                    {t('chat.res_download')}
                  </a>
                </li>
              );
            })}
          </ul>
        </section>
      )}
      {list.length > 0 && (
        <section className="side-section">
          <h4 className="chat-side-title">
            <Globe size={14} aria-hidden="true" /> {t('chat.res_used')}
          </h4>
          <ul className="chat-rules chat-res">
            {list.map((r) => {
              const Icon = RES_ICONS[r.kind] ?? Globe;
              return (
                <li key={`${r.kind}:${r.value}`}>
                  <Icon size={14} aria-hidden="true" />
                  {r.kind === 'link' ? (
                    <a className="ellipsis" href={r.value} target="_blank" rel="noopener noreferrer" title={r.value}>
                      {r.title || r.value}
                    </a>
                  ) : (
                    <code className="ellipsis" title={r.value}>
                      {r.value}
                    </code>
                  )}
                  <span className="chat-note">{t(r.turn ? 'chat.res_this_turn' : `chat.res_${r.kind}`)}</span>
                </li>
              );
            })}
          </ul>
        </section>
      )}
    </>
  );
}

const SIDE_ICONS = {
  btw: MessageCircle, changes: FileDiff, outline: MessagesSquare, agents: Bot, tasks: ListTodo,
  resources: Paperclip, usage: ChartPie,
};

function SessionProgress({ id, items, live, status, onTab, onOpen }) {
  const { t } = useT();
  const agent = useContext(AgentCtx).id;
  const tasks = agent === 'claude' ? 'tasks' : 'agents';
  const agents = useMemo(() => conversationAgents(items, live, agent), [items, live, agent]);
  const request = items.findLast((item) => item.k === 'user' && item.text?.trim());
  const latest = items.findLast((item) => item.k === 'assistant' && item.blocks?.some(b => b.t === 'text' && b.text?.trim()));
  const excerpt = latest?.blocks.findLast(b => b.t === 'text' && b.text?.trim())?.text;
  const waiting = status?.pending || status?.phase === 'approval';
  return (
    <section className="session-progress" aria-label={t('chat.orbit_progress')}>
      <div>
        <button type="button" className="progress-request" onClick={() => onTab('chat')}>
          <span><Activity size={15} />{t(waiting ? 'chat.orbit_wait' : live ? 'chat.state_running' : 'chat.tab')}<ChevronRight size={16} /></span>
          {request && <strong>{request.text}</strong>}
          {excerpt && items.indexOf(latest) > items.indexOf(request) && <span className="progress-excerpt">{excerpt}</span>}
        </button>
        <div className="progress-columns">
          <section>
            <button className="progress-title" type="button" onClick={() => onOpen(tasks)}>
              {t(`chat.side_${tasks}`)}<ChevronRight size={16} />
            </button>
            {agents.length ? <ul className="chat-tasks">{agents.map(a => <AgentRow key={a.id ?? a.tool_use_id} a={a} onOpen={item => onOpen(tasks, item)} />)}</ul>
              : <p className="chat-note">{t('chat.orbit_no_agents')}</p>}
            <div className="progress-links">
              {['outline', 'btw', ...(agent === 'codex' ? ['resources'] : []), 'usage'].map(key => {
                const Icon = SIDE_ICONS[key];
                return <button key={key} type="button" onClick={() => onOpen(key)}><Icon size={16}/>{t(`chat.side_${key}`)}<ChevronRight size={14}/></button>;
              })}
            </div>
          </section>
          <section>
            <button className="progress-title" type="button" onClick={() => onOpen('changes')}>
              {t('chat.side_changes')}<ChevronRight size={16} />
            </button>
            <ChangesTab id={id} items={items} onTab={onTab} />
          </section>
        </div>
      </div>
    </section>
  );
}

function SideNavigation({ tabs, tab, pick, count, changes }) {
  const { t } = useT();
  const shown = tabs.filter((k) => !['reactor', 'config'].includes(k));
  return (
    <nav className="chat-orbit-tabs" aria-label={t('chat.side_toggle')}>
      {shown.map((k) => {
        const Icon = SIDE_ICONS[k];
        const badge = k === 'tasks' || k === 'agents' ? count : k === 'changes' ? changes : 0;
        return (
          <button key={k} type="button" aria-current={tab === k ? 'true' : undefined} onClick={() => pick(k)}>
            <Icon size={14} aria-hidden="true" />
            <span>{t(`chat.side_${k}`)}</span>
            {badge > 0 && <span className="chat-orbit-badge">{badge}</span>}
          </button>
        );
      })}
    </nav>
  );
}

/** 额度窗口过了 resets_at 后自动丢掉过期数字和上限提示（单次定时器，不轮询） */
function useLiveLimits(limits) {
  const [tick, bump] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    const next = nextLimitExpiry(limits, Date.now());
    if (!next) return undefined;
    const wait = Math.max(0, Math.min(next - Date.now() + 250, 0x7fffffff));
    const timer = setTimeout(bump, wait);
    return () => clearTimeout(timer);
  }, [limits, tick]);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- tick 在窗口到期时推进 Date.now()
  return useMemo(() => pruneExpiredLimits(limits, Date.now()), [limits, tick]);
}

function SideAccountBar({ id, agent, accountData, usage, tab, pick, canSwitch, readOnly, status }) {
  const { t } = useT();
  if (accountData?.data?.inst?.container) return null;
  const info = resolveAccountInfo(t, agent, accountData, usage);
  const planLabel = info.kind === 'api' ? t('usage.kind_api') : formatPlanLabel(info.plan);
  const accountLabel = accountData?.loading && !info.hasAccount ? t('common.loading') : info.label;
  const isUsage = tab === 'usage';
  const tip = [
    `${t('chat.usage_account')}: ${info.label}`,
    info.showSeparateEmail && info.maskedEmail,
    planLabel,
    !isUsage && t('chat.side_usage'),
  ].filter(Boolean).join(' · ');
  return (
    <div className="chat-side-acct">
      <button
        type="button"
        className="chat-side-acct-btn"
        onClick={isUsage ? undefined : () => pick('usage')}
        aria-current={isUsage ? 'true' : undefined}
        title={tip}
      >
        <KindIcon p={info} size={14} />
        <span className="grow ellipsis">{accountLabel}</span>
        {planLabel && <span className="chat-side-acct-meta">{planLabel}</span>}
        {!isUsage && <ChevronRight size={13} className="chat-side-acct-chevron" aria-hidden="true" />}
      </button>
      {!readOnly && (
        <SwitchProfile
          key={`${id}:${agent}`}
          id={id}
          agent={agent}
          accountData={accountData}
          subtle
          manage
          canSwitch={canSwitch}
          status={status}
        />
      )}
    </div>
  );
}

function SideUtilities({ tab, pick, reactor, used, usage, model, onConfig, configActive, configLabel }) {
  const { t } = useT();
  const g = contextGauge(used ?? usage?.context, usage?.window, usage?.compact);
  const target = reactor ? 'reactor' : 'usage';
  const meters = usageQuotaMeters(usage?.limits, {
    short5h: t('chat.short_5h'),
    short7d: t('chat.short_7d'),
    label5h: t('chat.usage_5h'),
    label7d: t('chat.usage_7d'),
    model,
  });
  const hint = t(!g.total ? 'chat.context_ring_unknown' : g.at ? 'chat.context_ring_compact' : 'chat.context_ring',
    { pct: g.pct, used: tokens(g.used), total: tokens(g.total) });
  return (
    <footer className="chat-side-tools">
      <button type="button" onClick={() => pick(target)} title={hint} aria-current={tab === 'reactor' || (!reactor && tab === 'usage') || undefined}>
        <span className="side-gauge" data-level={g.level} style={{ '--fill': g.total ? g.pct + '%' : '0%' }} />
        <span>{t('chat.side_reactor')}</span>
        <strong>{g.total ? `${g.pct}%` : g.used ? tokens(g.used) : '—'}</strong>
      </button>
      {meters.length > 0 && (
        <div className="chat-side-quotas" role="group" aria-label={t('chat.side_usage')}>
          {meters.map((m) => {
            const text = `${m.label} ${m.pct}%`;
            const tip = m.resetsAt ? `${text} · ${t('chat.usage_reset_at', { at: formatTime(m.resetsAt) })}` : text;
            return (
              <span className="side-quota-item" key={m.key} title={tip}>
                <progress
                  className="side-ring"
                  value={m.pct}
                  max={100}
                  aria-label={m.label}
                  aria-valuetext={`${m.pct}%`}
                  data-level={m.level}
                  style={{ '--ring-pct': m.pct }}
                />
                <span className="side-quota-text" aria-hidden="true">
                  {m.shortLabel} <strong>{m.pct}%</strong>
                </span>
              </span>
            );
          })}
        </div>
      )}
      {onConfig && (
        <button type="button" onClick={onConfig} title={configLabel || t('chat.side_config')} aria-current={configActive || undefined}>
          <Settings2 size={15} aria-hidden="true" />
          <span>{t('chat.side_config')}</span>
        </button>
      )}
    </footer>
  );
}

function OrbitContextPop({ id, agentId, open, onClose, usage, status, onCompact, onOpenTab, onConfig, readOnly }) {
  const { t } = useT();
  const ref = useRef(null);
  const accountData = useSessionProfiles(id, agentId, open);
  const [reactor] = useReactor();
  useEffect(() => {
    if (!open) return undefined;
    const onDown = (e) => {
      if (ref.current?.contains(e.target) || e.target?.closest?.('.chat-ring')) return;
      onClose();
    };
    const onKey = (e) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        onClose();
      }
    };
    document.addEventListener('pointerdown', onDown, true);
    window.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('keydown', onKey, true);
    };
  }, [open, onClose]);
  if (!open) return null;
  const g = contextGauge(status?.context ?? usage?.context, usage?.window, usage?.compact);
  const model = status?.actual_model ?? status?.model ?? usage?.model;
  const meters = usageQuotaMeters(usage?.limits, {
    short5h: t('chat.short_5h'),
    short7d: t('chat.short_7d'),
    label5h: t('chat.usage_5h'),
    label7d: t('chat.usage_7d'),
    model,
  });
  return (
    <div ref={ref} className="chat-ctx-pop" role="dialog" aria-label={t('chat.orbit_context_pop')}>
      <SideAccountBar
        id={id}
        agent={agentId}
        accountData={accountData}
        usage={usage}
        tab=""
        pick={(k) => { onClose(); onOpenTab(k); }}
        canSwitch={status?.phase === 'idle'}
        status={status}
        readOnly={readOnly}
      />
      <div>
        <div className="chat-ctx-pop-head">
          <span>{t('chat.side_reactor')}</span>
          <strong>{g.total ? `${tokens(g.used)} / ${tokens(g.total)} (${g.pct}%)` : g.used ? tokens(g.used) : '—'}</strong>
        </div>
        <div className="chat-ctx-pop-bar" data-level={g.level}>
          <span style={{ width: `${g.total ? g.pct : 0}%` }} />
        </div>
      </div>
      {meters.length > 0 && (
        <div className="chat-ctx-pop-quotas">
          {meters.map((m) => (
            <div key={m.key}>
              <div className="chat-ctx-pop-head">
                <span>{m.label}</span>
                <strong>{m.pct}%{m.resetsAt ? ` · ${t('chat.usage_reset_at', { at: formatTime(m.resetsAt) })}` : ''}</strong>
              </div>
              <div className="chat-ctx-pop-bar" data-level={m.level}>
                <span style={{ width: `${m.pct}%` }} />
              </div>
            </div>
          ))}
        </div>
      )}
      <div className="chat-ctx-pop-acts">
        {!readOnly && status?.phase === 'idle' && (
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => { onClose(); onCompact?.(); }}>
            {t('chat.usage_compact')}
          </button>
        )}
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => { onClose(); onOpenTab(reactor ? 'reactor' : 'usage'); }}>
          {t('chat.orbit_detail_usage')}
        </button>
        {onConfig && (
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => { onClose(); onConfig(); }}>
            <Settings2 size={13} aria-hidden="true" /> {t('chat.side_config')}
          </button>
        )}
      </div>
    </div>
  );
}

/**
 * 灵动编排胶囊（Liquid Orbit Dock）：
 * - 折叠态：紧贴输入框上方的轻胶囊条（仅在有运行中子代理或代码改动时出现，零噪音）。
 * - 展开态：原地向上舒展的半屏舞台（保留上方主对话与下方输入框），支持顶部拖拽调节/收起、Esc 收起、再点当前芯片收起。
 */
function OrbitDock({
  id, usage, usageError, refreshUsage, tab, onTab, onClose, status, items, onTermTab, onCompact,
  outline, agentSel, onAgentSel, wide, onWide, readOnly = false, onConfig = null, live, bg, onOpenAgent,
}) {
  const { t } = useT();
  const agentId = useContext(AgentCtx).id;
  const open = Boolean(tab);
  const accountData = useSessionProfiles(id, agentId, open);
  const [reactor] = useReactor();
  const baseTabs = agentId === 'claude' ? SIDE_TABS : agentId === 'agy' ? AGY_TABS : CODEX_TABS;
  const allTabs = useMemo(() => (reactor ? ['reactor', ...baseTabs] : baseTabs), [reactor, baseTabs]);
  const activeTab = open ? (allTabs.includes(tab) ? tab : allTabs[0]) : null;
  const agentTabKey = agentId === 'claude' ? 'tasks' : 'agents';

  // 轻量轮询代码改动统计，用于在折叠胶囊条里直接展示「± N 文件 +add -del」
  const [chgTick, setChgTick] = useState(0);
  useEffect(() => {
    const timer = setTimeout(() => setChgTick((x) => x + 1), 900);
    return () => clearTimeout(timer);
  }, [items.length]);
  const { data: chgData } = usePoll(`/instances/${id}/chat/changes`, { enabled: status != null && status.phase !== 'detached', deps: [chgTick] });
  const chgFiles = chgData?.files ?? [];
  const chgSum = useMemo(() => chgFiles.reduce((a, f) => ({ add: a.add + f.add, del: a.del + f.del }), { add: 0, del: 0 }), [chgFiles]);

  const agents = useMemo(() => conversationAgents(items, live, agentId), [items, live, agentId]);
  const runningAgents = agents.filter((a) => a.state === 'running').length;
  const runningCount = agentId === 'claude' ? Math.max(bg.subagent ?? 0, runningAgents) + (bg.shell ?? 0) : runningAgents;

  const dock = useRef(null);
  const [pinned, setPinned] = useState(false);
  useEffect(() => {
    if (!open) setPinned(false);
  }, [open]);

  // 等 click 再收起，避免按下时布局移动，让原本要点的消息或输入框错过点击。
  useEffect(() => {
    if (!open) return undefined;
    const onClick = (e) => {
      if (pinned || dock.current?.contains(e.target)) return;
      const overlay = e.target.closest?.('.chat-side-toggle, .chat-scrim, [role="dialog"], [role="menu"], [role="listbox"], .menu-pop-backdrop');
      if (overlay && !overlay.contains(dock.current)) return;
      onClose();
    };
    const onKey = (e) => {
      if (e.key !== 'Escape' || e.defaultPrevented || imeComposing(e)) return;
      const overlays = document.querySelectorAll('.chat-scrim, [role="menu"], [role="dialog"], [role="listbox"]');
      if ([...overlays].some((el) => el.getClientRects().length && !el.contains(dock.current))) return;
      e.preventDefault();
      onClose();
    };
    document.addEventListener('click', onClick, true);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('click', onClick, true);
      window.removeEventListener('keydown', onKey);
    };
  }, [open, pinned, onClose]);

  // 顶部手柄上下拖拽：下拖 >= 56px 收起，上拖 >= 56px 放大，轻点切换半屏/放大
  const dragStartY = useRef(null);
  const onGrabDown = (e) => {
    dragStartY.current = e.clientY;
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };
  const onGrabUp = (e) => {
    if (dragStartY.current == null) return;
    const dy = e.clientY - dragStartY.current;
    dragStartY.current = null;
    if (dy >= 56) onClose();
    else if (dy <= -56) onWide?.(true);
    else if (Math.abs(dy) < 8) onWide?.(!wide);
  };

  const pick = (k) => {
    onAgentSel(null);
    onTab(k);
  };

  const hasBar = runningCount > 0 || chgFiles.length > 0 || agents.length > 0;
  if (!open && !hasBar) return null;

  const configAction = agentId === 'codex' ? onConfig : () => pick('config');

  return (
    <div ref={dock} className="chat-orbit-wrap" data-open={open ? '' : undefined}>
      <div className="chat-orbit-shell">
        {open && (
          <aside className="chat-orbit-stage chat-side" data-wide={wide ? '' : undefined} aria-label={t('chat.side_toggle')}>
            <div
              className="chat-orbit-grab"
              role="separator"
              aria-orientation="horizontal"
              title={t('chat.orbit_drag_hint')}
              onPointerDown={onGrabDown}
              onPointerUp={onGrabUp}
            />
            <header className="chat-orbit-head">
              <SideNavigation tabs={allTabs} tab={activeTab} pick={pick} count={runningCount} changes={chgFiles.length} />
              <div className="chat-orbit-acts">
                <button
                  type="button"
                  className="btn btn-plain btn-icon chat-orbit-pin"
                  aria-pressed={pinned}
                  aria-label={t(pinned ? 'chat.orbit_unpin' : 'chat.orbit_pin')}
                  title={t(pinned ? 'chat.orbit_unpin' : 'chat.orbit_pin')}
                  onClick={() => setPinned((v) => !v)}
                >
                  <Pin size={15} fill={pinned ? 'currentColor' : 'none'} />
                </button>
                <button
                  type="button"
                  className="btn btn-plain btn-icon"
                  onClick={() => onWide?.(!wide)}
                  aria-pressed={wide}
                  aria-label={t(wide ? 'chat.orbit_restore' : 'chat.orbit_expand')}
                  title={t(wide ? 'chat.orbit_restore' : 'chat.orbit_expand')}
                >
                  {wide ? <Minimize2 size={15} /> : <Maximize2 size={15} />}
                </button>
                <button
                  type="button"
                  className="btn btn-plain btn-icon chat-side-close"
                  onClick={onClose}
                  aria-label={t('chat.orbit_collapse')}
                  title={t('chat.orbit_collapse')}
                >
                  <ChevronDown size={17} />
                </button>
              </div>
            </header>
            <SideAccountBar
              id={id}
              agent={agentId}
              accountData={accountData}
              usage={usage}
              tab={activeTab}
              pick={pick}
              canSwitch={status?.phase === 'idle'}
              status={status}
              readOnly={readOnly}
            />
            <div className="chat-orbit-body chat-side-body">
              <ErrorBoundary resetKey={activeTab}>
                {activeTab === 'btw' && <SideChatTab id={id} />}
                {activeTab === 'changes' && <ChangesTab id={id} items={items} onTab={onTermTab} />}
                {activeTab === 'tasks' && <TasksTab id={id} sel={agentSel} onSel={onAgentSel} />}
                {activeTab === 'agents' && <AgentsTab version={usage?.version} id={id} items={items} live={live} sel={agentSel} onSel={onAgentSel} />}
                {activeTab === 'reactor' && (
                  <ReactorTab
                    id={id}
                    status={status}
                    items={items}
                    agentId={agentId}
                    onTab={pick}
                    onClose={onClose}
                    onAgent={(a) => {
                      onTab(agentTabKey);
                      onAgentSel(a);
                    }}
                  />
                )}
                {activeTab === 'usage' && (
                  <UsageTab data={usage} error={usageError} refreshUsage={refreshUsage} accountData={accountData} id={id} status={status} onCompact={onCompact} onTab={pick} />
                )}
                {activeTab === 'config' && (agentId === 'agy' ? <AgyConfigTab id={id} /> : <ConfigTab id={id} />)}
                {activeTab === 'resources' && <ResourcesTab id={id} items={items} />}
                {activeTab === 'outline' && <OutlineTab items={items} {...outline} onClose={onClose} />}
              </ErrorBoundary>
            </div>
            <SideUtilities
              tab={activeTab}
              pick={pick}
              reactor={reactor}
              used={status?.context}
              usage={usage}
              model={status?.actual_model ?? status?.model ?? usage?.model}
              onConfig={configAction}
              configActive={agentId !== 'codex' && activeTab === 'config'}
              configLabel={agentId === 'codex' ? t('ct.title') : t('chat.side_config')}
            />
          </aside>
        )}

        {hasBar && (
          <div className="chat-orbit-bar">
            {status?.phase !== 'detached' && (
              <AgentStrip id={id} items={items} live={live} bg={bg} onOpen={onOpenAgent} />
            )}
            {!runningCount && agents.length > 0 && (
              <button className="chat-orbit-chip" type="button" onClick={() => pick(agentTabKey)}>
                <Bot size={15} />{t(`chat.side_${agentTabKey}`)} {agents.length}
              </button>
            )}
            {(runningCount > 0 || agents.length > 0) && chgFiles.length > 0 && <span className="chat-orbit-sep" aria-hidden="true" />}
            {chgFiles.length > 0 && (
              <button
                type="button"
                className="chat-orbit-chip"
                aria-pressed={open && activeTab === 'changes'}
                onClick={() => (open && activeTab === 'changes' ? onClose() : pick('changes'))}
                title={t('chat.changes_sum', { count: chgFiles.length })}
              >
                <FileDiff size={14} aria-hidden="true" />
                <span>{t('chat.orbit_changes_chip', { count: chgFiles.length })}</span>
                <DiffStat stat={chgSum} />
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * 运行中：屏幕上的状态行（例如“Symbioting… (6s · ↓ 274 tokens)”）和正在输出的那段回复（灰色）。
 * transcript 要等整段写完才有，写进来之后这里自动不再显示。
 */
/** 和终端里一样轮换的小星星（· ✢ ✳ ✶ ✻ ✽，再倒回来） */
const GLYPHS = ['·', '✢', '✳', '✶', '✻', '✽', '✻', '✶', '✳', '✢'];
function SpinGlyph() {
  const [n, setN] = useState(0);
  useEffect(() => {
    if (window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) return undefined;
    const iv = setInterval(() => setN((x) => (x + 1) % GLYPHS.length), 120);
    return () => clearInterval(iv);
  }, []);
  return (
    <span className="chat-working-mark" aria-hidden="true">
      {GLYPHS[n]}
    </span>
  );
}

/** Codex 运行中：单色的 Codex 标志轻轻呼吸（docs/UI_REDESIGN_2026-10.md §3） */
function CodexGlyph({ launch = 'codex' }) {
  return (
    <span className="chat-working-mark codex" aria-hidden="true">
      <LaunchIcon launch={launch} size={14} mono />
    </span>
  );
}

/** Antigravity / Gemini 运行中：Gemini 四角星轻轻旋转呼吸 */
function GeminiGlyph() {
  return (
    <span className="chat-working-mark gemini" aria-hidden="true">
      <GeminiSparkle size={16} />
    </span>
  );
}

/** 点了停止、这一轮还没真正停下：Live 改说“正在停止…”，不再挂着上一个工具名 */
const stopAt = new Map();
function markStop(id, on) {
  if (on) stopAt.set(id, Date.now());
  else stopAt.delete(id);
  window.dispatchEvent(new CustomEvent('ll-chat-stop', { detail: id }));
}
const STOP_TTL_MS = 15000;
function useStopping(id) {
  const [, bump] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    const f = (e) => e.detail === id && bump();
    window.addEventListener('ll-chat-stop', f);
    return () => window.removeEventListener('ll-chat-stop', f);
  }, [id]);
  const at = stopAt.get(id);
  const left = at ? STOP_TTL_MS - (Date.now() - at) : 0;
  useEffect(() => {
    if (left <= 0) return undefined;
    const t = setTimeout(() => {
      if (stopAt.get(id) === at) markStop(id, false);
      else bump();
    }, left);
    return () => clearTimeout(t);
  }, [id, at, left]);
  return left > 0;
}

function LiveCmdOutput({ raw, command }) {
  const { t } = useT();
  const [expanded, setExpanded] = useState(false);
  const preRef = useRef(null);
  const stickRef = useRef(true);
  const hasQr = useMemo(() => hasQrOrLogin(raw), [raw]);
  const cleaned = useMemo(() => (hasQr ? '' : cleanTerminalOutput(raw)), [raw, hasQr]);
  const lineCount = useMemo(() => (cleaned ? cleaned.split('\n').length : 0), [cleaned]);
  const cmdSummary = useMemo(() => (command ? parseCommandSummary(command).summary : ''), [command]);

  useEffect(() => {
    const el = preRef.current;
    if (el && stickRef.current) el.scrollTop = el.scrollHeight;
  }, [cleaned, expanded]);

  if (hasQr) {
    return <RichText text={raw} allowQr />;
  }
  if (!cleaned) return null;

  const onScroll = (e) => {
    const el = e.currentTarget;
    stickRef.current = el.scrollHeight - el.scrollTop - el.clientHeight <= 24;
  };

  return (
    <div className="chat-live-cmd">
      <button type="button" className="chat-live-cmd-head" onClick={() => setExpanded((v) => !v)} aria-expanded={expanded}>
        {expanded ? <ChevronDown size={13} aria-hidden="true" /> : <ChevronRight size={13} aria-hidden="true" />}
        <SquareTerminal size={13} className="chat-live-cmd-ico" aria-hidden="true" />
        <b>Bash</b>
        {cmdSummary && <span className="chat-live-cmd-sum ellipsis">{cmdSummary}</span>}
        <span className="chat-tool-lines">{t('chat.output_lines', { count: lineCount })}</span>
      </button>
      <pre ref={preRef} className="chat-pre chat-live-cmd-pre" data-expanded={expanded ? '' : undefined} onScroll={onScroll}>
        {cleaned}
      </pre>
    </div>
  );
}

/** 正在运行命令的交互卡片（方案 C 优化版）：无多余终端按钮、整块顶栏+摘要行全区域可点击展开、三级耗时反馈 */
function LiveRunningCmdCard({ engine, act, secs }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const parsed = useMemo(() => parseCommandSummary(act.detail), [act.detail]);
  const tier = elapsedTier(secs);
  const toggle = () => setOpen((v) => !v);
  const onKey = (e) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      toggle();
    }
  };
  return (
    <div className="chat-cmd-card chat-cmd-live" data-tier={tier} data-open={open ? '' : undefined}>
      <span className="chat-cmd-shimmer" aria-hidden="true" />
      <div
        className="chat-cmd-trigger"
        role="button"
        tabIndex={0}
        aria-expanded={open}
        onClick={toggle}
        onKeyDown={onKey}
      >
        <div className="chat-cmd-head">
          {engine === 'claude' ? <SpinGlyph /> : engine === 'agy' ? <GeminiGlyph /> : <CodexGlyph launch={engine} />}
          <span className="chat-cmd-title ellipsis">{act.text || t('chat.codex_running_cmd')}</span>
          {tier === 'long' && <span className="chat-cmd-long-tag">{t('chat.cmd_running_long')}</span>}
          <span className="chat-cmd-right">
            {secs > 0 && (
              <span className="chat-cmd-elapsed" data-tier={tier}>
                {duration(secs * 1000)}
              </span>
            )}
            <CmdCopyBtn text={parsed.raw} />
            <span className="chat-cmd-chev" aria-hidden="true">
              {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            </span>
          </span>
        </div>
        {!open && parsed.summary && (
          <div className="chat-cmd-preview">
            <span className="chat-cmd-prompt" aria-hidden="true">$</span>
            <code className="ellipsis">{parsed.summary}</code>
            {parsed.isMultiLine && <span className="chat-cmd-badge">{t('chat.cmd_lines', { count: parsed.lineCount })}</span>}
          </div>
        )}
      </div>
      {open && (
        <div className="chat-cmd-body">
          <CommandCodeBlock parsed={parsed} />
        </div>
      )}
    </div>
  );
}

const ReplyPreview = memo(function ReplyPreview({ status, items }) {
  const { t } = useT();
  const { preview } = status;
  const shown = previewVisible(items, status);
  const liveHasQr = useMemo(() => Boolean(shown && hasQrOrLogin(preview)), [shown, preview]);
  const { text: localized, pending } = useTranslatedPreview(shown && !liveHasQr ? preview : '', status.preview_offset);
  if (!shown) return null;
  if (liveHasQr) return <RichText text={visibleAssistantText(preview, t, true)} allowQr />;
  return <>
    {pending && <TranslationProgress />}
    {status.preview_md ? <AssistantMarkdown showSourceWhileLoading streaming text={localized} /> : <div className="chat-preview">{visibleAssistantText(localized, t, true)}</div>}
  </>;
});

function Live({ id, status, since, todos }) {
  const stopping = useStopping(id);
  // Live 只在运行中挂着：卸掉 = 这一轮结束了，通知 Composer 一起清掉停止转圈
  useEffect(() => () => {
    if (stopAt.has(id)) markStop(id, false);
  }, [id]);
  const { t, i18n } = useT();
  const agent = useContext(AgentCtx).id;
  // 已经跑了多久，每秒更新
  const [, tick] = useReducer((n) => n + 1, 0);
  useEffect(() => {
    const iv = setInterval(tick, 1000);
    return () => clearInterval(iv);
  }, []);
  const now = Date.now();
  const start = status?.turn_started_ms || since;
  const secs = start ? Math.max(0, Math.round((now - start) / 1000)) : 0;
  const cmdOutput = status?.cmd_output ?? '';
  const turnVerb = useMemo(() => pickSpinnerVerb(), [id, since]);
  const curTodo = todos?.find((x) => x.status === 'in_progress');
  const activeTodo = curTodo?.activeForm || curTodo?.content || '';
  const engine = status?.agent ?? agent;
  // 三种引擎都可在普通思考时用每轮固定的动词与小星星；实际工具、等待或重连继续显示原状态。
  const thinking = stopping ? null : sharedThinkingSpinnerText(engine, status?.activity, status?.tool, i18n.language, turnVerb);
  const act = stopping
    ? { text: t('chat.stopping'), detail: '', orig: '' }
    : engine === 'claude'
      ? claudeSpinnerText(status?.activity, status?.tool, i18n.language, turnVerb, activeTodo)
      : thinking ?? codexActivity(t, status?.activity, status?.tool, status?.retry);
  const showCmdCard = !stopping && Boolean(act.code && act.detail);
  return (
    <>
      {/* 运行中命令的实时终端输出：扫码/登录链接自动矢量还原，普通日志走紧凑等宽滚动窗 */}
      {cmdOutput && <LiveCmdOutput raw={cmdOutput} command={status?.cmd_name ?? (status?.tool === 'Bash' ? status?.activity : '')} />}
      {showCmdCard ? (
        <>
          <LiveRunningCmdCard engine={engine} act={act} secs={commandSeconds(status, now)} />
          {secs > 0 && <p className="chat-working"><span className="chat-working-time">{t('chat.res_this_turn')} · {duration(secs * 1000)}</span></p>}
        </>
      ) : (
        <p className="chat-working">
          {engine === 'claude' || thinking ? <SpinGlyph /> : engine === 'agy' ? <GeminiGlyph /> : <CodexGlyph launch={engine} />}
          <span className="ellipsis">{act.text || (status?.tool ? t('chat.running_tool', { tool: status.tool }) : t('chat.working'))}</span>
          {act.orig && <span className="chat-working-orig" lang="en">{act.orig}</span>}
          {act.detail && (
            <span className="chat-working-detail" data-code={act.code ? '' : undefined} data-warn={act.warn ? '' : undefined} title={act.title || (act.code ? act.detail : undefined)}>
              {act.detail}
            </span>
          )}
          {secs > 0 && <span className="chat-working-time">{duration(secs * 1000)}</span>}
        </p>
      )}
    </>
  );
}

/**
 * 页面在后台时：需要确认、要到终端里操作、这一轮做完了，发浏览器通知，标题前面加个标记，回到页面时去掉。
 * `prev` 是 ChatView 记的上一个状态（这里只读）。
 */
function useAttention(id, phase, pendingKind, prev, shells, agent) {
  const { t } = useT(agent);
  const mark = useRef(null);
  useEffect(() => {
    const from = prev.current;
    if (from === phase || !document.hidden) return;
    const what = phase === 'approval' ? `notify_${pendingKind ?? 'permission'}` : phase === 'tui' ? 'notify_tui' : phase === 'idle' && from === 'running' ? 'notify_done' : null;
    if (!what) return;
    if (!mark.current) {
      const { base } = splitTitle(document.title);
      mark.current = base;
      if (!document.title.startsWith('● ')) document.title = `● ${document.title}`;
    }
    if (typeof Notification !== 'undefined' && Notification.permission === 'granted') {
      try {
        // 这一轮做完了，但还有后台命令在跑：一起说
        const title = what === 'notify_done' && shells > 0 ? t('chat.notify_done_bg', { count: shells }) : t(`chat.${what}`);
        const n = new Notification(title, { body: mark.current, tag: `ll-chat-${id}` });
        n.onclick = () => {
          window.focus();
          n.close();
        };
      } catch {
        /* 有的浏览器（手机）不能直接 new Notification */
      }
    }
  }, [phase]);
  useEffect(() => {
    const back = () => {
      if (!document.hidden && mark.current) {
        if (document.title.startsWith('● ')) document.title = document.title.slice(2);
        mark.current = null;
      }
    };
    document.addEventListener('visibilitychange', back);
    return () => document.removeEventListener('visibilitychange', back);
  }, []);
}


/**
 * 停在底部时跟着新内容走（基于 use-stick-to-bottom 速度弹簧贴底 + ResizeObserver 监听）。
 * 兼容 Safari / iOS WebView（不依赖 CSS overflow-anchor），内容收起/展开不丢贴底，
 * 用户滚轮、触控、拖滚动条或按上翻键时立即停止跟随，滚回底部再自动恢复。
 * 额外补齐三类边界：
 * 1. `.chat-list` 为 `overflow-x: hidden; overflow-y: auto`，浏览器计算出的 shorthand `overflow` 为 `"hidden auto"`，
 *    use-stick-to-bottom 内置 wheel 检测只认 `"auto"|"scroll"`，因此直接挂被动 wheel 监听确保上滚立刻脱锁；
 * 2. 切走标签页（display:none）时 ResizeObserver 会回报 0 高度并把库内状态重置为 isAtBottom，恢复可见时按隐藏前状态保位；
 * 3. `.chat-list` 在错误恢复后晚挂载，用 scrollEl state 保证 wheel/keydown 监听可靠挂载。
 */
function useFollow(list, inner, deps, active = true, lastUserKey = null) {
  const reducedMotion = typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true;
  const prevUserKey = useRef(lastUserKey);
  const capToUser = useRef(false);
  const [pausedByReply, setPausedByReply] = useState(false);
  const stick = useStickToBottom({
    initial: 'instant',
    resize: reducedMotion ? 'instant' : 'smooth',
    targetScrollTop: (target, { scrollElement }) => {
      if (scrollElement.hasAttribute('data-welcome')) return 0;
      if (capToUser.current && inner.current) {
        const users = inner.current.querySelectorAll('.chat-user');
        const lastUser = users[users.length - 1];
        if (lastUser) {
          const maxTop = lastUser.getBoundingClientRect().top - scrollElement.getBoundingClientRect().top + scrollElement.scrollTop - 16;
          if (target > maxTop + 4) {
            setPausedByReply(true);
            return Math.max(0, maxTop);
          }
        }
      }
      return target;
    },
  });
  const [scrollEl, setScrollEl] = useState(null);
  const setScrollRef = useCallback((node) => {
    list.current = node;
    setScrollEl(node);
    stick.scrollRef(node);
  }, [list, stick.scrollRef]);
  const setContentRef = useCallback((node) => {
    inner.current = node;
    stick.contentRef(node);
  }, [inner, stick.contentRef]);
  const following = stick.isAtBottom;
  const followingRef = useRef(following);
  const wasFollowingBeforeHide = useRef(true);
  const prevActive = useRef(active);
  followingRef.current = following;
  if (active && scrollEl && scrollEl.clientHeight > 0) {
    wasFollowingBeforeHide.current = following;
  }
  useEffect(() => {
    // 用户新发一条消息（非首次加载历史）：允许回复往下长，但超过一屏时把提问锚定在顶部，不再一路拽到底部
    if (prevUserKey.current != null && lastUserKey && lastUserKey !== prevUserKey.current && followingRef.current) {
      capToUser.current = true;
    }
    prevUserKey.current = lastUserKey;
  }, [lastUserKey]);
  const stopFollow = useCallback(() => {
    capToUser.current = false;
    stick.stopScroll();
  }, [stick.stopScroll]);
  useLayoutEffect(() => {
    if (!prevActive.current && active && !wasFollowingBeforeHide.current) {
      stopFollow();
    }
    prevActive.current = active;
  }, [active, stopFollow]);
  useEffect(() => {
    if (!scrollEl) return undefined;
    let touchY = null;
    const canScroll = () => scrollEl.scrollHeight > scrollEl.clientHeight;
    const onWheel = (e) => {
      if (e.deltaY < 0 && canScroll()) stopFollow();
    };
    const onKey = (e) => {
      if (['ArrowUp', 'PageUp', 'Home'].includes(e.key)) stopFollow();
    };
    const onTouchStart = (e) => {
      touchY = e.touches?.[0]?.clientY ?? null;
    };
    const onTouchMove = (e) => {
      const y = e.touches?.[0]?.clientY;
      if (touchY == null || y == null) return;
      if (y - touchY > 4 && canScroll()) {
        stopFollow();
        touchY = y;
      } else if (y < touchY) {
        // 向下滑再反向往上滑时同步刷新最低点，避免反向手势脱锁滞后
        touchY = y;
      }
    };
    const onTouchEnd = () => {
      touchY = null;
    };
    const onPointerDown = (e) => {
      if (e.pointerType !== 'mouse' || !canScroll()) return;
      const rect = scrollEl.getBoundingClientRect();
      // 点击或拖拽原生纵向滚动条槽位时立即脱锁（避免流式 rAF 与拖拽打架）
      const gutter = Math.max(scrollEl.offsetWidth - scrollEl.clientWidth, 14);
      if (e.clientX >= rect.right - gutter) stopFollow();
    };
    scrollEl.addEventListener('wheel', onWheel, { passive: true });
    scrollEl.addEventListener('keydown', onKey);
    scrollEl.addEventListener('touchstart', onTouchStart, { passive: true });
    scrollEl.addEventListener('touchmove', onTouchMove, { passive: true });
    scrollEl.addEventListener('touchend', onTouchEnd, { passive: true });
    scrollEl.addEventListener('touchcancel', onTouchEnd, { passive: true });
    scrollEl.addEventListener('pointerdown', onPointerDown, { passive: true });
    return () => {
      scrollEl.removeEventListener('wheel', onWheel);
      scrollEl.removeEventListener('keydown', onKey);
      scrollEl.removeEventListener('touchstart', onTouchStart);
      scrollEl.removeEventListener('touchmove', onTouchMove);
      scrollEl.removeEventListener('touchend', onTouchEnd);
      scrollEl.removeEventListener('touchcancel', onTouchEnd);
      scrollEl.removeEventListener('pointerdown', onPointerDown);
    };
  }, [scrollEl, stopFollow]);
  const pin = useCallback(() => {
    const el = list.current;
    // 空白助理页从顶部展示操作入口，有消息后恢复跟随最新回复；切回标签页且隐藏前在回看历史时不强行拉底。
    if (!el || !active || !stick.isAtBottom || !wasFollowingBeforeHide.current || el.hasAttribute('data-welcome')) return;
    if (capToUser.current && inner.current) {
      const users = inner.current.querySelectorAll('.chat-user');
      const lastUser = users[users.length - 1];
      if (lastUser) {
        const maxTop = lastUser.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop - 16;
        if (el.scrollHeight - el.clientHeight > maxTop + 4) {
          stopFollow();
          setPausedByReply(true);
          el.scrollTop = Math.max(0, maxTop);
          return;
        }
      }
    }
    stick.scrollToBottom({ animation: reducedMotion ? 'instant' : 'smooth', preserveScrollPosition: true });
  }, [list, inner, active, stick.isAtBottom, stick.scrollToBottom, stopFollow, reducedMotion]);
  useEffect(pin, deps);
  useEffect(() => {
    if (following) setPausedByReply(false);
  }, [following]);
  const toBottom = useCallback(() => {
    capToUser.current = false;
    setPausedByReply(false);
    wasFollowingBeforeHide.current = true;
    stick.scrollToBottom(reducedMotion ? 'instant' : 'smooth');
  }, [stick.scrollToBottom, reducedMotion]);
  return { following, followingRef, pausedByReply, toBottom, stopFollow, pin, setScrollRef, setContentRef };
}

// ---------------- 整体 ----------------

/** 空白对话里的几个常用开头 */
const STARTERS = ['explain', 'review', 'tests'];

const SIDE_KEY = 'll-chat-side';
const readSide = () => {
  try {
    const v = localStorage.getItem(SIDE_KEY);
    return ALL_SIDE_TABS.has(v) ? v : null;
  } catch {
    return null;
  }
};

/**
 * id：终端；active：当前显示的是“对话”标签；touch：手机（回车换行，用按钮发送）；
 * offline：终端所在的电脑连不上（对话照样显示，连不上时不能发送）；onTab(tab)：切到终端的别的标签（例如右侧“改动”里的“在 Git 里查看”）。
 * 对话页里不出现终端：Claude Code 的选择框显示成弹窗，界面做不了的就不做，用户自己切到“终端”标签去。
 */
/**
 * 往上翻着看的时候下面又来了新内容（AI 的回复、工具结果……，包括切到后台期间来的）：
 * 不再弹一条“离开 x 分钟 · 新增 N 条”的胶囊挡内容，只在右下角的“回到最新”按钮上点一个小圆点。
 * 回到底部（自己滚下去或点按钮）就消失。
 */
function useUnseenBelow(last, following) {
  // 比最后一条的 key，不比条数：往上翻时取到的更早记录也会让条数变多
  const seen = useRef(last);
  const [unseen, setUnseen] = useState(false);
  useEffect(() => {
    if (following) {
      seen.current = last;
      setUnseen(false);
    } else if (last !== seen.current) setUnseen(true);
  }, [last, following]);
  return unseen;
}

/** 开新对话的命令：发出去马上清屏 */
const FRESH_CMDS = /^\/(new|clear|reset)$/i;
/** 等新对话起来最多这么久（换账号重起进程也够了），过了就照常显示 */
const FRESH_MAX_MS = 45000;

/**
 * /new、/clear、/resume 发出去了：通知对话页先清屏等着。`from`：发的时候的会话号（变了就是新对话起来了）；
 * `cancel`：没发出去，恢复原样。`to`、`title`：/resume 到哪一段。
 */
function startFresh(id, from, cancel = false, extra = {}) {
  window.dispatchEvent(new CustomEvent(`ll-chat-fresh:${id}`, { detail: cancel ? null : { from: from ?? null, ...extra } }));
}

/** 后端已同步切到空的新对话（如 agy /new 延迟建会话，session_id 保持为 null）：直接标成已就绪 */
function markFreshReady(id) {
  window.dispatchEvent(new CustomEvent(`ll-chat-fresh:${id}`, { detail: { markReady: true } }));
}

/**
 * 清屏等新对话：旧对话的条目马上藏起来，会话号变了（/resume 时变成要去的那段；延迟建会话的 agy 解绑成 null 也算）就算起来了；
 * 之后旧条目还在（新记录还没取到）也接着藏，直到列表里一条旧的都没有了。返回 { waiting, hide(items), kind, title }。
 */
function useFresh(id, sid, allItems) {
  const [fresh, setFresh] = useState(null);
  const itemsRef = useRef(allItems);
  itemsRef.current = allItems;
  useEffect(() => {
    const on = (e) => {
      const d = e.detail;
      if (d?.markReady) {
        setFresh((f) => (f ? { ...f, ready: true } : null));
        return;
      }
      setFresh(d ? { ...d, keys: new Set(itemsRef.current.map((x) => x.key)), ready: false, at: Date.now() } : null);
    };
    window.addEventListener(`ll-chat-fresh:${id}`, on);
    return () => window.removeEventListener(`ll-chat-fresh:${id}`, on);
  }, [id]);
  // 起来了：会话号变了（/resume 时要等于要去的那段；agy /new 解绑后 sid 变为 null 也算已就绪）
  useEffect(() => {
    if (!fresh || fresh.ready) return;
    if (fresh.to) {
      if (sid && sid === fresh.to) setFresh((f) => f && { ...f, ready: true });
    } else if (fresh.from !== null ? sid !== fresh.from : Boolean(sid)) {
      setFresh((f) => f && { ...f, ready: true });
    }
  }, [sid, fresh]);
  // 起来以后：列表里没有旧条目了就不用再管；/resume 回去的那段本来就有内容，起来就收
  useEffect(() => {
    if (fresh?.ready && (fresh.to || !allItems.some((x) => fresh.keys.has(x.key)))) setFresh(null);
  }, [fresh, allItems]);
  useEffect(() => {
    if (!fresh) return undefined;
    const timer = setTimeout(() => setFresh(null), Math.max(0, FRESH_MAX_MS - (Date.now() - fresh.at)));
    return () => clearTimeout(timer);
  }, [fresh]);
  const hide = useCallback((items) => (fresh && !fresh.to ? items.filter((x) => !fresh.keys.has(x.key)) : fresh?.to && !fresh.ready ? [] : items), [fresh]);
  return { waiting: !!fresh && !fresh.ready, hide, kind: fresh?.to ? 'resume' : 'new', title: fresh?.title ?? '' };
}

/** 清屏后等新对话起来：中间一个慢慢呼吸的圈，不抢眼 */
function ChatFresh({ kind, title, agent, onRetry }) {
  const { t } = useT();
  return (
    <div className="chat-fresh" role="status" aria-live="polite">
      <span className="chat-fresh-mark" aria-hidden="true">
        <i />
        <i />
        {agent === 'claude' ? <Asterisk size={30} /> : agent === 'agy' ? <GeminiSparkle size={32} /> : <LaunchIcon launch={agent} size={30} mono />}
      </span>
      <p className="chat-fresh-title">{kind === 'starting' ? t('chat.detached_starting_title') : kind === 'load' ? t('chat.fresh_load') : kind === 'resume' ? t('chat.fresh_resume') : t('chat.fresh_new')}</p>
      {kind === 'new' ? <p className="chat-note chat-fresh-sub">{t('chat.fresh_new_note')}</p> : title ? <p className="chat-note ellipsis chat-fresh-sub">{title}</p> : null}
      {onRetry && <Button variant="ghost" onClick={onRetry}>{t('rlink.retry')}</Button>}
      <span className="chat-fresh-dots" aria-hidden="true">
        <i />
        <i />
        <i />
      </span>
    </div>
  );
}

function useSuperTasks(id, session, enabled) {
  const [data, setData] = useState(null);
  useEffect(() => {
    if (!enabled) return;
    const url = `/api/instances/${encodeURIComponent(id)}/chat/super/events?v=2&session=${encodeURIComponent(session ?? '')}`;
    const es = new EventSource(terminalHref(id, url), {withCredentials:true});
    es.onmessage = e => {
      let reply;
      try { reply = JSON.parse(e.data); } catch { return; }
      const snapshot = Array.isArray(reply) ? {tasks:reply} : reply;
      if (!Array.isArray(snapshot?.tasks)) return;
      if (snapshot.session !== undefined && snapshot.session !== session) {
        setData(prev => prev?.id === id && prev.session === session ? {...prev,online:false} : prev);
        return;
      }
      setData({...snapshot,id,session,online:true,legacy:Array.isArray(reply),updated:Date.now()});
    };
    es.onerror = () => setData(prev=>prev?.id === id && prev.session === session ? {...prev,online:false} : prev);
    return () => es.close();
  }, [enabled, id, session]);
  return enabled && data?.id === id && data.session===session ? data : {tasks:[],online:false};
}

const SUPER_ACTIVE = new Set(['queued','starting','running','approval','stopping']);

function SuperProgress({id, state, session, turn, phase, device}) {
  const {tasks,paused,slots,online,legacy,updated,ceiling,budget_blocked:blocked} = state;
  const reported = tasks.reduce((sum, x) => sum + (x.tokens ?? 0), 0);
  const missing = tasks.filter(x => x.worker && x.tokens == null).length;
  const {t} = useT();
  const toast = useToast();
  const confirm = useConfirm();
  const [expanded,setExpanded] = useState(false);
  const [busy,setBusy] = useState(false);
  const [clock,setClock] = useState(Date.now);
  const controls = useRef(false);
  const panel = useRef(null);
  const trigger = useRef(null);
  const router = useRouter();
  const active = tasks.filter(x=>SUPER_ACTIVE.has(x.status));
  const queued = active.filter(x=>x.status==='queued').length;
  const stopping = active.filter(x=>x.status==='stopping').length;
  const unresolved = state.unresolved ?? [];
  const issues = unresolved.length + tasks.filter(x=>['failed','unknown'].includes(x.status)).length;
  const waiting = active.filter(x=>x.status==='approval');
  const done = tasks.filter(x=>x.status==='completed').length;
  const activeSince = active.reduce((oldest, task) => task.created ? Math.min(oldest,task.created) : oldest, Infinity);
  const disabled = busy || !online || !session || legacy;
  useEffect(() => {
    if (!Number.isFinite(activeSince)) return;
    const interval = setInterval(() => setClock(Date.now()), 15000);
    return () => clearInterval(interval);
  }, [activeSince]);
  useEffect(() => {
    if (expanded) panel.current?.focus();
  }, [expanded]);
  const close = () => {
    setExpanded(false);
    trigger.current?.focus();
  };
  useLayer(expanded, close, { history: touchUi });
  const control = async (action, extra={}) => {
    if (controls.current || busy || !online || legacy || (!session && action !== 'review_previous')) return;
    controls.current = true;
    try {
      if (action==='stop_all' && !await confirm({title:t('chat.co_stop_all'),body:t('chat.co_stop_hint'),confirm:t('chat.co_stop_all')})) return;
      setBusy(true);
      await deviceApi(device).post('/instances/'+id+'/chat/super/control',{session:session ?? '',action,turn,...extra});
    } catch(e) {
      toast(errorText(t,e),'error');
    } finally {
      controls.current = false;
      setBusy(false);
    }
  };
  const open = x => {
    rememberTerminals(device,[{id:x.worker}]);
    router.navigate(sessionDestination(router,x.worker));
  };
  const review = async (task, previous = false) => {
    const target = [AGENT_NAMES[task.agent], task.workspace, task.objective || task.task_id].filter(Boolean).join(' · ');
    if (await confirm({title:t('chat.co_release'), body:t('chat.co_release_hint',{target}), confirm:t('chat.co_confirm_stopped')})) {
      await control(previous ? 'review_previous' : 'review', {task:task.task_id, confirmed_stopped:true});
    }
  };
  const setBudget = async () => {
    const value = await confirm({ title:t('chat.co_ceiling'), body:t('chat.co_budget_hint'), input:{value:String(ceiling),maxLength:9} });
    if (value === false) return;
    if (!/^[0-9]{1,9}$/.test(value)) return toast(t('chat.co_budget_invalid'),'error');
    await control('budget', {ceiling:Number(value)});
  };
  const engineLabel = option => [AGENT_NAMES[option.engine], option.name || t('chat.co_default_account'), option.origin].filter(Boolean).join(' · ');
  const toggleEngine = async option => {
    const {engine, revision, enabled} = option;
    if (!enabled && !await confirm({
      title: t('chat.co_enable', {name:AGENT_NAMES[engine]}),
      body: t('chat.co_share_hint', {account:engineLabel(option)}),
      confirm: t('chat.co_allow'),
    })) return;
    await control(enabled ? 'disable_engine' : 'enable_engine', {engine, revision});
  };
  const retryDraft = task => {
    const text = t('chat.co_retry_text',{id:task.task_id,task:task.objective});
    window.dispatchEvent(new CustomEvent('ll-chat-insert:' + id,{detail:text}));
    close();
  };
  const pendingLabel = approval => t(approval?.kind==='permission' ? 'chat.co_open_permission' :
    approval?.kind==='question' ? 'chat.co_open_question' : 'chat.co_open_pending');
  const title = !online ? t(updated ? 'chat.co_stale' : 'chat.co_offline') : stopping ? t('chat.co_stop_pending',{n:stopping}) :
    waiting.length ? t('chat.co_wait',{n:waiting.length}) : blocked ? t('chat.co_budget_blocked') : paused ? t('chat.co_paused') :
    active.length ? t('chat.co_live',{n:active.length-queued,q:queued}) :
    phase==='running' ? t('chat.co_lead') : done ? t('chat.co_summary',{n:done}) : t('chat.co_ready');
  const elapsed = Number.isFinite(activeSince) ? Math.floor(Math.max(0,(Math.max(clock,updated||0)-activeSince)/60000)) : null;
  const byId = new Map(tasks.map(task=>[task.task_id,task]));
  return <>
    <div className="relay-strip super-progress">
      <button ref={trigger} type="button" aria-expanded={expanded} onClick={()=>expanded ? close() : setExpanded(true)}>
        {t('draft.mode_super')} · <span aria-live="polite">{title}</span> {expanded?'▴':'▾'}
      </button>
      {online && elapsed !== null && <small>{t('chat.co_elapsed',{n:elapsed})}</small>}
      {issues>0 && <button type="button" onClick={()=>setExpanded(true)}>{t('chat.co_check',{n:issues})}</button>}
    </div>
    {expanded && <section ref={panel} tabIndex={-1} className="super-drawer super-progress-details" aria-label={t('draft.mode_super')}
        onKeyDown={e=>{ if (e.key==='Escape' && !e.defaultPrevented) { e.stopPropagation(); close(); } }}>
      <div className="relay-strip super-progress-actions">
        {!legacy && <>
          <button disabled={disabled} onClick={()=>control(paused?'resume':'pause')}>{t(paused?'chat.co_resume':'chat.co_pause')}</button>
          <label className="inline small">{t('chat.co_slots')}
            <Select value={slots ?? 4} disabled={disabled} onChange={e=>control('slots',{slots:Number(e.target.value)})}>
              {[1,2,3,4].map(n=><option key={n} value={n}>{n}</option>)}
            </Select>
          </label>
          {ceiling != null && <button type="button" disabled={disabled} onClick={setBudget}>
            {t('chat.co_ceiling')}{ceiling > 0 && ' · '+ceiling.toLocaleString()}
          </button>}
          <button disabled={disabled || (!turn && !active.length)} onClick={()=>control('stop_all')}>{t('chat.co_stop_all')}</button>
        </>}
        <button type="button" onClick={close}>{t('chat.co_close_details')}</button>
      </div>
      {state.engines?.length > 0 && <details className="super-engines">
        <summary>{t('chat.co_engines')} · {state.engines.filter(o=>o.enabled).map(o=>AGENT_NAMES[o.engine]).join(', ') || t('chat.co_lead_only')}</summary>
        {state.engines.map(option=><div key={option.engine}>
          <span>{engineLabel(option)}</span>
          <button type="button" className="btn btn-sm" disabled={disabled} onClick={()=>toggleEngine(option)}>
            {t(option.enabled ? 'chat.co_disable' : 'chat.co_enable',{name:AGENT_NAMES[option.engine]})}
          </button>
        </div>)}
        <p className="muted">{t('chat.co_disable_hint')}</p>
      </details>}
      {(reported > 0 || missing > 0) && <p className="muted">
        {[reported > 0 && t('chat.co_tokens',{n:reported.toLocaleString()}),missing > 0 && t('chat.co_tokens_missing',{n:missing})].filter(Boolean).join(' · ')}
      </p>}
      {!online && updated && <p>{t('chat.co_last_update',{time:formatTime(new Date(updated).toISOString())})}</p>}
      {legacy && <p>{t('chat.co_legacy')}</p>}
      {unresolved.map(task=><div className="super-task" key={task.task_id}>
        <p>{t('chat.co_previous_unknown')} · {AGENT_NAMES[task.agent]} · {task.workspace} · {task.task_id}</p>
        <div className="relay-strip super-progress-actions">
          {task.worker && <button type="button" onClick={()=>open(task)}>{t('chat.co_open')}</button>}
          <button type="button" disabled={busy || !online || legacy} onClick={()=>review(task,true)}>{t('chat.co_review')}</button>
        </div>
      </div>)}
      {!tasks.length && !unresolved.length && <p>{t('chat.co_empty')}</p>}
      {[...tasks].reverse().map(x=><details key={x.task_id} className="super-task">
        <summary>
          <strong>{t(`chat.co_${x.status}`)}</strong>
          <span>{x.objective || x.log?.[0]?.text || AGENT_NAMES[x.agent]}</span>
        </summary>
        <div className="relay-strip super-progress-actions">
          {x.worker && <button type="button" onClick={()=>open(x)}>{x.status==='approval' ? pendingLabel(x.approval) : t('chat.co_open')}</button>}
          {['failed','cancelled','reviewed'].includes(x.status) && x.objective &&
            <button type="button" disabled={disabled} onClick={()=>retryDraft(x)}>{t('chat.co_retry_draft')}</button>}
          {x.status==='unknown' && <button disabled={disabled} onClick={()=>review(x)}>{t('chat.co_review')}</button>}
          {!legacy && SUPER_ACTIVE.has(x.status) && x.status!=='stopping' && <button disabled={disabled} onClick={()=>control('stop',{task:x.task_id})}>{t('chat.co_stop')}</button>}
        </div>
        <p>{AGENT_NAMES[x.agent]}{x.access ? ' · '+t(`chat.co_access_${x.access}`) : ''}</p>
        {x.criteria && <p>{t('chat.co_criteria',{checks:x.criteria})}</p>}
        {x.tokens != null && <p>{t('chat.co_tokens',{n:x.tokens.toLocaleString()})}</p>}
        {x.wait_reason && <p>{t(blocked ? 'chat.co_budget_blocked' : `chat.co_queue_${x.wait_reason}`)}</p>}
        {!!x.after?.length && <p>{t('chat.co_prerequisites',{tasks:x.after.map(dep=>byId.get(dep)?.objective || dep).join(' · ')})}</p>}
        {x.workspace && <p>{x.workspace}{x.baseline ? ` · HEAD ${x.baseline.slice(0,12)}` : ''}</p>}
        {x.reason && <p>{t(x.reason==='SUPER_PREREQUISITE_FAILED' ? 'chat.co_prerequisite_failed' : 'chat.co_worker_error',{reason:x.reason})}</p>}
        {x.log?.at(-1)?.role==='assistant' && <p>{x.log.at(-1).text}</p>}
      </details>)}
    </section>}
    {waiting.filter(x=>x.worker).map(x=><div className="relay-strip" key={x.task_id}>
      <span>{x.objective || AGENT_NAMES[x.agent]}</span>
      <button type="button" disabled={!online} onClick={()=>open(x)}>{pendingLabel(x.approval)}</button>
    </div>)}
  </>;
}

export default function ChatView({ id, progress = false, instance, device = null, launch, workdir = null, active, touch, offline = false, embedded = false, onTab, onDraftBack, label, readOnly = false, footer = null, emptyView = null, shortcuts = null, renderReply = null, messageReply = false, replyMessages, onOpenReference, replyOlder, replyOlderError }) {
  if (device && id) rememberTerminals(device, [{ id }]);
  const router = useRouter();
  const chat = useChat(id, active || !!renderReply, messageReply ? 32 : 200, device);
  const { status } = chat;
  const allItems = chat.items;
  const toastTop = useToast();
  const sessionStore = useSessions();
  const { status: appStatus, reload: reloadAppStatus } = useStatus();
  const me = useMe();
  const devices = useDevices();
  const canEditSettings = can(me, 'admin');
  const [permOffer, setPermOffer] = useState(null);
  const [permBusy, setPermBusy] = useState(false);
  const permDismissedRef = useRef(new Set());
  const permSeqRef = useRef(0);
  const currentIdRef = useRef(id);
  currentIdRef.current = id;
  const [picked, setPicked] = useState({id, rows: []});
  const refsList = picked.id === id ? picked.rows : [];
  const setRefsList = fn => setPicked(prev => ({id, rows: fn(prev.id === id ? prev.rows : [])}));
  const [revision, refreshRelay] = useState(0);
  const [relayStatus, setRelayStatus] = useState({});
  const relayKey = 'relay:' + id;
  const relay = useMemo(() => {
    try { return JSON.parse(localStorage.getItem(relayKey)) || {}; } catch { return {}; }
  }, [relayKey, revision]);
  const [switching, setSwitching] = useState(false);
  const markSent = ids => {
    setRefsList(rows => rows.filter(r => !ids.includes(r.logical_id)));
    localStorage.setItem(relayKey, JSON.stringify({...relay, pending: null, references: ids, labels: refsList.filter(r => ids.includes(r.logical_id)).map(r => r.title)}));
    refreshRelay(n => n + 1);
  };
  // 编辑重发：发出去就先把改的那条和之后的藏起来（新的那段写进记录之前，旧的不再显示，改过的那句先用“刚发出”显示）；
  // 收到重发的用户消息就恢复显示，最多藏 30 秒
  const [cut, setCut] = useState(null);
  const allRef = useRef(allItems);
  allRef.current = allItems;
  const itemsSessionId = chat.itemsSessionId;
  const sessionId = itemsSessionId ?? status?.session_id ?? null;
  const pendingEdit = cut && !editArrived(cut, allItems, itemsSessionId) ? cut : null;
  useEffect(() => {
    if (cut && !pendingEdit) setCut(null);
  }, [cut, pendingEdit]);
  useEffect(() => {
    if (!cut) return undefined;
    const timer = setTimeout(() => setCut(null), 30000);
    return () => clearTimeout(timer);
  }, [cut?.key]); // eslint-disable-line react-hooks/exhaustive-deps
  const fresh = useFresh(id, status?.session_id ?? null, allItems);
  const items = useMemo(() => {
    const i = pendingEdit ? allItems.findIndex((x) => x.key === pendingEdit.key) : -1;
    return fresh.hide(i < 0 ? allItems : allItems.slice(0, i));
  }, [allItems, pendingEdit, fresh.hide]);
  const automations = useMemo(() => automationLinks(items), [items]);
  const shownItems = useMemo(() => mergeReplyFeed(items, replyMessages, chat.start > 0), [items, replyMessages, chat.start]);
  const rootIndices = useMemo(() => new Map(allItems.map((x, i) => [x.key, chat.start + i])), [allItems, chat.start]);
  // 草稿页发出的第一句：起来前先显示；发出去、记录里有了之后换成真的那条
  const firstRaw = useFirstSend(id);
  // 只带了模型设置、没写字的：不显示
  const first = firstRaw && (firstRaw.text.trim() || firstRaw.files.length) && !(firstRaw.state === 'sent' && items.some((x) => x.k === 'user')) ? firstRaw : null;
  const sentEcho = useSentEcho(id, items, chat.status?.phase ?? 'detached', chat.status?.unconfirmed_input);
  const echo = pendingEdit ?? sentEcho;
  // 状态还没取到（刚切过来、连不上）时按终端的启动类型，不能先显示成 Claude Code
  const agentId = status?.agent ?? (AGENT_NAMES[launch] ? launch : 'claude');
  // label：界面上怎么称呼它（助理页传“助理”），默认是工具名
  const agentName = label ?? AGENT_NAMES[agentId] ?? AGENT_NAMES.claude;
  const { t } = useT(agentName);
  const codexTools = agentId === 'codex' && !messageReply && !readOnly && !footer;
  const [toolView, setToolView] = useState(null);
  const [rules, updateRules] = useChatRules(id, status?.session_id);
  const suggestion = useMemo(() => codexTools && status?.phase === 'idle' ? toolSuggestion(items) : null, [codexTools, status?.phase, items]);
  const toolScope = JSON.stringify([id, status?.session_id, terminalDevice(id)]);
  const openTools = (tab, query = '') => setToolView({ tab, query, scope: toolScope });
  const closeTools = () => setToolView(null);
  useEffect(() => { setToolView(null); }, [active, toolScope]);
  const useTool = tool => {
    const add = tool.kind === 'skills' ? '$' + tool.name + ' ' : t('ct.prompt', { name: tool.name || tool.id });
    closeTools();
    window.dispatchEvent(new CustomEvent(`ll-chat-insert:${id}`, { detail: add }));
  };
  const caps = status?.caps;
  const isNormalPermSession = !readOnly && !messageReply && !caps?.assistant;
  const handleModeChanged = useCallback(async (newMode) => {
    if (!isNormalPermSession || !canEditSettings || permDismissedRef.current.has(id)) return;
    if (modeToDefaultFullAccess(agentId, newMode) === null) {
      setPermOffer((cur) => (cur?.id === id ? null : cur));
      return;
    }
    const known = sessionStore?.known(id);
    const createdAt = known?.created_at ?? known?.started_at ?? null;
    const device = terminalDevice(id);
    const sameDev = !devices.multi || !device || device === devices.selected;
    const seq = ++permSeqRef.current;
    const reqId = id;
    const currentDefault = sameDev
      ? appStatus?.settings?.default_full_access ?? true
      : (await deviceApi(device).get('/status').catch(() => null))?.settings?.default_full_access;
    if (permSeqRef.current !== seq || currentIdRef.current !== reqId || permDismissedRef.current.has(reqId)) return;
    const offer = evaluateDefaultPermOffer({
      agent: agentId,
      mode: newMode,
      currentDefault,
      items,
      createdAt,
      isAdmin: canEditSettings,
      dismissed: permDismissedRef.current.has(reqId),
    });
    setPermOffer(offer ? { id: reqId, device, sameDev, mode: offer.mode, target: offer.target } : null);
  }, [isNormalPermSession, canEditSettings, id, agentId, sessionStore, devices.multi, devices.selected, appStatus?.settings?.default_full_access, items]);
  const applyPermOffer = useCallback(async () => {
    if (!permOffer || permOffer.id !== id || permBusy) return;
    const offer = permOffer;
    setPermBusy(true);
    try {
      await deviceApi(offer.device).put('/settings', { default_full_access: offer.target });
      if (offer.sameDev) reloadAppStatus();
      permDismissedRef.current.add(offer.id);
      setPermOffer((cur) => (cur?.id === offer.id ? null : cur));
      toastTop(t(offer.target ? 'chat.perm_offer_saved_full' : 'chat.perm_offer_saved_ask'), 'ok');
    } catch (e) {
      toastTop(errorText(t, e), 'error');
    } finally {
      setPermBusy(false);
    }
  }, [permOffer, id, permBusy, reloadAppStatus, toastTop, t]);
  const [catalog, setCatalog] = useState(null);
  const interrupted = quotaInterrupted(agentId, status);
  const agentCtx = useMemo(() => ({ interrupted, id: agentId, name: agentName, caps: caps ?? {}, sessionId: itemsSessionId, catalog, setCatalog }), [interrupted, agentId, agentName, caps, itemsSessionId, catalog]);
  const phase = status?.phase ?? 'detached';
  // 只在支线内容可见时确认已读。不要发送 active:true，避免弹层关闭后
  // 30 秒内完成的回复仍然被当成已读。
  useEffect(() => {
    if (!messageReply || !active || !chat.online || phase !== 'idle') return undefined;
    const seen = () => {
      if (!document.hidden && document.hasFocus()) api.post(`/instances/${id}/chat/seen`, { active: false }).catch(() => {});
    };
    seen();
    window.addEventListener('focus', seen);
    document.addEventListener('visibilitychange', seen);
    return () => {
      window.removeEventListener('focus', seen);
      document.removeEventListener('visibilitychange', seen);
    };
  }, [id, messageReply, active, chat.online, phase]);
  const replyPreview = phase === 'running' && status.preview ? status : chat.pendingPreview;
  const asyncCard = useMemo(
    () => agentId === 'codex' && !readOnly && !(offline && !chat.online) && !pendingEdit && !fresh.waiting && (phase === 'running' || phase === 'idle') ? asyncQuestionCard(shownItems) : null,
    [agentId, readOnly, offline, chat.online, pendingEdit, fresh.waiting, phase, shownItems],
  );
  const translator = useSessionTranslator(id, agentId === 'claude', false, { active, online: chat.online });
  const suggestionLabel = useLocalizedText(translator, phase === 'idle' ? status?.suggestion : null, 'assistant_text', 'suggested reply', true);
  const registerTrInput = translator?.registerSentInput;
  const latestUser = items.findLast(item => item.k === 'user');
  const originKey = latestUser?.uuid || latestUser?.key;
  const needOrigin = translator.enabled && originKey && !translator.lookupInputOriginal(latestUser.text, originKey);
  const refreshOrigins = translator.refresh;
  useEffect(() => {
    if (!needOrigin) return;
    // SDK writes from other tabs and background tasks have no local receipt.
    const timer = setTimeout(() => refreshOrigins(originKey.split(':')[0]), 350);
    return () => clearTimeout(timer);
  }, [needOrigin, originKey, refreshOrigins]);
  const editRunning = phase === 'running' || phase === 'approval';
  const editOff = offline ? t('chat.edit_offline') : '';
  const editCtx = useMemo(
    () => ({
      off: editOff,
      running: editRunning,
      run: async (key, text, keepImages, images, bypassTranslation = false) => {
        const all = allRef.current;
        const original = all.find((x) => x.key === key)?.text;
        // 切换会话前先把保留的图片取成 blob：后端 edit 切到新 thread 后旧 key 会 404，远程 WebRTC 也不能裸塞接口路径进 <img>
        const preview = images.length
          ? (await Promise.all(images.map((u) => fetchRaw(u).then((r) => r.blob()).catch(() => null)))).filter(Boolean)
          : [];
        setCut({ key, text, images: preview, original, sessionId, known: new Set(all.filter((x) => x.k === 'user').map((x) => x.key)) });
        try {
          const payload = { key, text, keep_images: keepImages };
          if (bypassTranslation) payload.bypass_translation = true;
          const r = await api.post(`/instances/${id}/chat/edit`, payload);
          if (r?.translation?.translated) {
            registerTrInput?.(r.translation);
          }
          if (r?.delivered === false) {
            setCut(null);
            toastTop(t('chat.not_delivered'), 'error');
          }
        } catch (e) {
          setCut(null);
          throw e;
        }
      },
    }),
    [id, sessionId, editOff, editRunning, t, toastTop, registerTrInput],
  );
  const viewRef = useRef(null);
  const list = useRef(null);
  const inner = useRef(null);
  const todos = useMemo(() => latestTodos(items), [items]);
  const [todosOpen, setTodosOpen] = useState(() => !touch && (typeof window === 'undefined' || window.innerWidth >= 720));
  useEffect(() => {
    if (!touch || !todosOpen) return undefined;
    const onFocusIn = (e) => {
      if (e.target?.matches?.('textarea, input')) setTodosOpen(false);
    };
    const onDown = (e) => {
      if (!e.target?.closest?.('.chat-dock-todos-wrap')) setTodosOpen(false);
    };
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('pointerdown', onDown, true);
    return () => {
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('pointerdown', onDown, true);
    };
  }, [touch, todosOpen]);
  const live = phase === 'running' || phase === 'approval';
  const bg = backgroundCounts(status);
  const [side, setSideState] = useState(null);
  const [ctxPop, setCtxPop] = useState(false);
  const setSide = useCallback((v) => {
    setSideState(v);
    if (v) setCtxPop(false);
  }, []);
  // 切换会话时收起底部舞台与上下文浮层，避免把上一段会话的面板带过来
  useEffect(() => {
    setSideState(null);
    setCtxPop(false);
  }, [id]);
  // 模型菜单的选项、上下文窗口：模型变了重新取
  const [profileGen, setProfileGen] = useState(0);
  useEffect(() => {
    const on = () => setProfileGen((n) => n + 1);
    window.addEventListener(`ll-chat-profile:${id}`, on);
    return () => window.removeEventListener(`ll-chat-profile:${id}`, on);
  }, [id]);
  const refreshModels = useCallback(() => setProfileGen((n) => n + 1), []);
  const modelKey = `${status?.version ?? ''}|${status?.actual_model ?? ''}|${status?.model ?? ''}|${phase === 'detached'}|${profileGen}`;
  const { data: models } = usePoll(`/instances/${id}/chat/models`, { enabled: caps?.models !== false && status != null && phase !== 'detached', deps: [modelKey] });
  const [usageRev, setUsageRev] = useState(0);
  const refreshUsage = useCallback(() => setUsageRev((n) => n + 1), []);
  useEffect(() => {
    window.addEventListener('ll-profiles-changed', refreshUsage);
    return () => window.removeEventListener('ll-profiles-changed', refreshUsage);
  }, [refreshUsage]);
  const { data: usage, error: usageError } = useCachedUsage(id, { enabled: caps?.usage !== false && status != null, deps: [status?.actual_model, status?.context, status?.limits_at, profileGen, usageRev] });
  const liveLimits = useLiveLimits(usage?.limits);
  const displayUsage = useMemo(
    () => (usage && liveLimits !== usage.limits ? { ...usage, limits: liveLimits } : usage),
    [usage, liveLimits],
  );
  // 产出的文件：对话有新条目时重新取（只有 Codex 有）
  const { data: arts } = usePoll(`/instances/${id}/chat/artifacts`, { enabled: agentId === 'codex' && status != null, deps: [items.length] });
  const files = usePreviewLinks(viewRef, active);
  // 网址：系统浏览器 / 远程浏览器（会话所在那台电脑上的）
  const links = useLinkOpen(terminalDevice(id));
  const knownDir = sessionStore?.known(id)?.workdir;
  const cwd = status?.cwd ?? knownDir ?? workdir ?? null;
  const steps = [...(relay.steps || []), {id, agent: agentId}];
  const changeAgent = async ({ launch, device, profile, model, preset, onDone }) => {
    if (!launch || switching) return;
    setSwitching(true);
    try {
      const client = deviceApi(device);
      const [{ current }, { settings }] = await Promise.all([
        client.get(`/instances/${id}/chat/mentions?sessions=true`),
        client.get('/status'),
      ]);
      if (!current) return toastTop('前情尚未写入历史，请稍后再试', 'error');
      const next = await client.post('/instances', {
        launch, workdir: cwd, chat_ui: true, start: true, full_access: defaultFullAccess(settings),
        [`${launch}_profile`]: profile || undefined,
        agy_model: launch === 'agy' && profile === 'auto' && model ? model : undefined,
      });
      rememberTerminals(device, [next]);
      if (preset) queueFirst(next.id, '', [], preset, launch);
      localStorage.setItem('relay:' + next.id, JSON.stringify({steps, pending: current}));
      sessionStore?.rememberItem?.(next, device);
      const sourceClient = deviceApi(terminalDevice(id) ?? device);
      let stopError = null;
      try {
        await sourceClient.post(`/instances/${encodeURIComponent(id)}/stop`, {});
      } catch (err) {
        stopError = err;
      }
      if (!stopError) {
        sessionStore?.closeTabs?.([id]);
      } else {
        toastTop(`已切换到新会话，但原会话未能停止：${errorText(t, stopError)}`, 'error');
      }
      sessionStore?.reload();
      onDone?.();
      router.navigate(sessionDestination(router, next.id));
    } catch (e) { toastTop(errorText(t, e), 'error'); }
    finally { setSwitching(false); }
  };

  const convFiles = useMemo(() => conversationFiles(items, cwd), [items, cwd]);
  const previewCtx = useMemo(() => ({ open: files.open, cwd, files: convFiles }), [files.open, cwd, convFiles]);
  // 右侧面板里打开着的子代理（对话里的卡片、运行中的子代理条、面板里的列表都能打开）；看步骤时面板可以加宽
  const [agentSel, setAgentSel] = useState(null);
  useLayer(active && touch && progress, () => onTab?.('chat'));
  const sideVisible = active && !progress && touch && Boolean(side);
  useLayer(sideVisible, () => { setSide(null); setAgentSel(null); });
  useLayer(sideVisible && Boolean(agentSel) && (side === 'agents' || side === 'tasks'), () => setAgentSel(null));
  const [wide, setWide] = useState(false);
  const openAgent = useCallback(
    (a) => {
      const targetTab = agentId === 'claude' ? 'tasks' : 'agents';
      setSideState((curSide) => {
        if (curSide === targetTab && ((!a && !agentSel) || (a && sameAgent(agentSel, a)))) {
          setAgentSel(null);
          return null;
        }
        setAgentSel(a);
        setCtxPop(false);
        return targetTab;
      });
    },
    [agentId, agentSel],
  );
  // 回复里提到的文件路径：问那台电脑哪些存在（相对路径按会话目录），存在的换成链接（files/pathLinks.js）
  const pathLinks = useMemo(() => {
    const ops = deviceApi(terminalDevice(id) ?? undefined);
    const resolve = pathResolver((paths) => ops.post('/fs/exists', { paths, base: cwd ?? undefined }).then((r) => r?.items ?? []));
    const root = cwd ? cwd.replace(/[\\/]+$/, '') : null;
    return {
      resolve,
      href: (abs, from, to) => `${localFileUrl(id, abs)}${from ? `&line=${from}&to=${to || from}` : ''}`,
      outside: (abs) => (root && abs !== root && !abs.startsWith(`${root}${pathSep(root)}`) ? t('chat.path_outside') : ''),
    };
  }, [id, cwd, t]);
  const fileUrl = useCallback((p) => localFileUrl(id, p), [id]);
  const artsKey = useMemo(() => (arts?.items ?? []).map((a) => `${a.path}\0${a.viewable ? 1 : 0}\0${(a.mentions ?? []).join(',')}`).join('\n'), [arts]);
  const artifactCtx = useMemo(() => {
    const list = arts?.items ?? [];
    const links = {};
    for (const a of list) {
      const url = artifactUrl(id, a.path, !a.viewable);
      // 文字里的写法，加上完整路径的两种斜杠（Codex 引用文件时用正斜杠，路径里可能有空格）
      for (const m of [...(a.mentions ?? []), a.path, a.path.replaceAll('\\', '/')]) links[m] = url;
    }
    return { list, links: list.length ? links : null, fileUrl, paths: pathLinks, cwd };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 按 artsKey 内容指纹更新，避免 Codex 每次轮询都令全量历史 Markdown 失效重解析
  }, [artsKey, id, fileUrl, pathLinks, cwd]);
  // 这一轮从什么时候开始跑的（运行中显示用了多久）；等审批时接着算
  const [since, setSince] = useState(null);
  useEffect(() => {
    if (phase === 'running' || phase === 'approval') setSince((x) => x ?? Date.now());
    else setSince(null);
  }, [phase]);
  const prev = useRef(phase);
  useAttention(id, phase, status?.pending?.kind, prev, bg.shell ?? 0, agentName);
  useEffect(() => {
    prev.current = phase;
  }, [phase]);
  const lastUserKey = useMemo(() => {
    for (let i = items.length - 1; i >= 0; i -= 1) if (items[i].k === 'user') return items[i].key;
    return null;
  }, [items]);
  const { following, followingRef, pausedByReply, toBottom, stopFollow, setScrollRef, setContentRef } = useFollow(list, inner, [items, status?.pending?.id, Boolean(echo), active, side], active !== false, lastUserKey);
  const timelineItems = asyncCard?.items ?? shownItems;
  const lastVisibleResult = shownItems.at(-1);
  useSeenPing(id, Boolean(!embedded && active && !readOnly && chat.online && !offline && following &&
    !status?.loading && phase==='idle' && lastVisibleResult && !['user','command'].includes(lastVisibleResult.k)), lastVisibleResult?.key);
  const [reactor] = useReactor();
  const unseen = useUnseenBelow(items.findLast((x) => x.k !== 'user')?.key, following) || pausedByReply;
  // 查找栏：已经开着时再按 Ctrl/⌘ F 是回到查找框
  const [finding, setFinding] = useState(false);
  const onFind = useCallback(() => {
    setFinding((was) => {
      if (was) window.dispatchEvent(new Event('ll-chat-find'));
      return true;
    });
  }, []);
  useChatKeys({ active, list, inner, onFind, onJump: stopFollow });
  const known = instance?.id === id ? instance : sessionStore?.known(id);
  const branchDraft = (target, text) => {
    const draft = chatDrafts.open(target);
    if (draft.text || draft.skills.length || draft.notice.kind === 'conflict') return 'existing';
    return draft.save(text).kind;
  };
  const spectating = !readOnly && isSpectating(me, known);
  const [takingOver, setTakingOver] = useState(false);
  const takeOverSession = async () => {
    setTakingOver(true);
    try {
      await deviceApi(device).post(`/instances/${encodeURIComponent(id)}/takeover`);
      toast(t('space.takeover_done'));
      sessionStore?.reload?.();
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      setTakingOver(false);
    }
  };
  const isSuper = !readOnly && !embedded && !!known?.super_session;
  const agentFlow = !embedded && !readOnly && !messageReply && !caps?.assistant && !isSuper;
  const sideCtx = useMemo(() => ({ openAgent, wide, onWide: setWide, agentFlow, active: active !== false, stopFollow }), [openAgent, wide, agentFlow, active, stopFollow]);
  const superTasks = useSuperTasks(id, sessionId, isSuper && active !== false);
  const title = known?.agent_title || known?.name || '';
  // 首个快照到达前还不知道进程是否启动。重试只重新订阅，不重启进程或重发消息。
  const opening = !first && !echo && !fresh.waiting && !shownItems.length && !relay.pending &&
    (!status || (phase === 'detached' && status.reason === 'starting' && !status.error));
  const [slowOpen, setSlowOpen] = useState(false);
  useEffect(() => {
    setSlowOpen(false);
    if (!active || !opening) return;
    const timer = setTimeout(() => setSlowOpen(true), 10000);
    return () => clearTimeout(timer);
  }, [id, active, opening]);
  const toast = useToast();
  // 分享（只读）：顶栏的分享按钮、/share
  const [sharing, setSharing] = useState(false);
  useEffect(() => {
    const on = () => setSharing(true);
    window.addEventListener(`ll-chat-share:${id}`, on);
    return () => window.removeEventListener(`ll-chat-share:${id}`, on);
  }, [id]);
  const chatRef = useRef(chat);
  chatRef.current = chat;
  // 分享前把更早的都取回来（一次 200 条，取到头为止）
  const loadAll = useCallback(async () => {
    for (let n = 0; n < 50 && chatRef.current.start > 0; n++) {
      await chatRef.current.loadOlder();
      await new Promise((r) => setTimeout(r, 0));
    }
  }, []);
  const onAction = (a) => {
    if (agentId === 'codex' && a === 'advanced') return router.navigate('/settings#codex-advanced');
    if (codexTools && ['all', 'skills', 'plugins', 'connections', 'config'].includes(a)) return openTools(a === 'config' ? 'connections' : a);
    if (a === 'share') setSharing(true);
    // /diff：终端那一页的 Git 标签（改动、差异）
    else if (a === 'git') onTab?.('git');
    // /agents：Claude 是设置栏里的子代理；Codex 是代理栏（切换子代理）
    else if (a === 'subagents' || a === 'plugins') {
      setSide(a === 'subagents' && agentId === 'codex' ? 'agents' : 'config');
      setTimeout(() => document.getElementById(`${a}-${id}`)?.scrollIntoView({ block: 'start', behavior: 'smooth' }), 120);
    } else if (a === 'ctx_pop') setCtxPop((v) => !v);
    else if (a === 'reactor') setSide('reactor');
    else if (ALL_SIDE_TABS.has(a)) {
      setSide(a);
      // 只打 /btw：打开旁聊、光标放到旁聊的输入框
      if (a === 'btw') setTimeout(() => window.dispatchEvent(new CustomEvent(`ll-side-focus:${id}`)), 60);
    }
  };
  // 划词“旁聊”：那段挂到旁聊输入框上方，打开旁聊
  useEffect(() => {
    const on = (e) => {
      putSide(id, { ...sideOf(id), quote: String(e.detail || '') });
      setSide('btw');
      setTimeout(() => window.dispatchEvent(new CustomEvent(`ll-side-focus:${id}`)), 60);
    };
    window.addEventListener(`ll-side-quote:${id}`, on);
    return () => window.removeEventListener(`ll-side-quote:${id}`, on);
  }, [id, setSide]);
  // Ctrl / ⌘ + ;：开关旁聊（和 Claude Code 桌面端一样）
  useEffect(() => {
    if (!active || touch) return undefined;
    const key = (e) => {
      if (e.key !== ';' || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      e.preventDefault();
      if (side === 'btw') setSide(null);
      else {
        setSide('btw');
        setTimeout(() => window.dispatchEvent(new CustomEvent(`ll-side-focus:${id}`)), 60);
      }
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [active, touch, side, setSide, id]);
  const compact = () => api.post(`/instances/${id}/chat/input`, { text: '/compact', images: [] }).catch((e) => toast(errorText(t, e), 'error'));
  const loading = useRef(false);
  // 往上翻到顶：加载更早的，保持看着的位置不动（含异步 Markdown 渲染完后的高度变化补偿）
  const loadOlder = useCallback(async () => {
    const el = list.current;
    if (!visibleChatList(el, active) || (chat.start <= 0 && !replyOlder) || loading.current) return;
    loading.current = true;
    const pinnedAtBottom = followingRef.current && el.scrollHeight - el.clientHeight < 40;
    if (!pinnedAtBottom) stopFollow();
    let prevHeight = el.scrollHeight;
    try {
      await Promise.all([chat.start > 0 && chat.loadOlder(), replyOlder?.()]);
    } catch (e) {
      toast(errorText(t, e), 'error');
    } finally {
      requestAnimationFrame(() => {
        if (pinnedAtBottom) {
          loading.current = false;
          return;
        }
        const delta = el.scrollHeight - prevHeight;
        if (delta > 0) el.scrollTop += delta;
        prevHeight = el.scrollHeight;
        loading.current = false;
        // 异步 Markdown/表格/图片在随后的 400ms 内定型时会继续撑高上方内容，持续补偿滚动位置；用户主动滚轮/触控时立即停止
        if (typeof ResizeObserver !== 'undefined' && inner.current) {
          let activeObs = true;
          const stop = () => {
            if (!activeObs) return;
            activeObs = false;
            ro.disconnect();
            clearTimeout(timer);
            el.removeEventListener('wheel', stop);
            el.removeEventListener('touchstart', stop);
          };
          const ro = new ResizeObserver(() => {
            if (!activeObs) return;
            const nextH = el.scrollHeight;
            const d = nextH - prevHeight;
            if (d > 0) el.scrollTop += d;
            prevHeight = nextH;
          });
          ro.observe(inner.current);
          el.addEventListener('wheel', stop, { passive: true });
          el.addEventListener('touchstart', stop, { passive: true });
          const timer = setTimeout(stop, 450);
        }
      });
    }
  }, [active, chat.start, chat.loadOlder, followingRef, replyOlder, stopFollow, t, toast]);
  const olderTop = useRef(0);
  const onScroll = (e) => {
    const top = e.currentTarget.scrollTop;
    const up = top < olderTop.current;
    olderTop.current = top;
    if (top < 40 && (up || (!messageReply && !replyMessages))) loadOlder();
  };
  // 已经在最顶上（或者内容不满一屏、根本滚不动）时不会再有 scroll 事件：往上滚轮、往下拉也算
  const touchY = useRef(null);
  const onWheel = (e) => {
    if (e.deltaY < 0 && e.currentTarget.scrollTop < 40) loadOlder();
  };
  const onTouchStart = (e) => {
    touchY.current = e.touches[0]?.clientY ?? null;
  };
  const onTouchMove = (e) => {
    const y = e.touches[0]?.clientY;
    if (touchY.current != null && y - touchY.current > 30 && e.currentTarget.scrollTop < 40) loadOlder();
  };
  // 条目常被折进“处理过程”，最近的（或刚取到的）可能不满一屏、根本滚不动：接着往前取
  useLayoutEffect(() => {
    if (!active || messageReply || replyMessages || !list.current || chat.start <= 0) return undefined;
    return watchChatFill(list.current, loadOlder);
  }, [active, chat.start, items.length, loadOlder, messageReply, replyMessages]);
  const rowsReply = useMemo(
    () => (renderReply && !readOnly && !pendingEdit && !fresh.waiting && sessionId
      ? (item) => renderReply(item, rootIndices.get(item.key), sessionId)
      : null),
    [renderReply, readOnly, pendingEdit, fresh.waiting, sessionId, rootIndices],
  );
  const [branchSource,setBranchSource] = useState(null);
  const branchDevice = device ?? terminalDevice(id) ?? null;
  const branchBorn = known?.created_at ?? null;
  const canBranch = active !== false && !embedded && !readOnly && !spectating && sessionId &&
    canEditSettings && !offline && (!devices.multi || !!branchDevice);
  const chooseBranch = useMemo(()=>canBranch ? item=>setBranchSource({
    id,session:sessionId,item,agentId,device:branchDevice,born:branchBorn,
  }) : null,[canBranch,id,sessionId,agentId,branchDevice,branchBorn]);
  // Tabbed conversations can stay mounted when inactive. A dialog belongs
  // to its original device, session and creation time, even after a retry.
  const showBranch = canBranch && branchSource?.id === id && branchSource.session === sessionId &&
    branchSource.device === branchDevice && branchSource.born === branchBorn && branchSource.agentId === agentId;
  useLayoutEffect(()=>{
    if (branchSource && !showBranch) setBranchSource(null);
  },[branchSource,showBranch]);
  if (chat.error && !status) {
    return (
      <div className="chat-view" data-agent={agentId}>
        <div className="chat-detached">
          <b>{t('chat.unavailable')}</b>
          <p className="muted">{errorText(t, chat.error)}</p>
        </div>
      </div>
    );
  }
  return (
    <TranslatorCtx.Provider value={translator}>
    <BranchContext.Provider value={chooseBranch}>
    {showBranch && <BranchDialog source={branchSource} device={branchSource.device} store={sessionStore} onClose={()=>setBranchSource(null)} writeDraft={branchDraft}/>}
    <AgentCtx.Provider value={agentCtx}>
      <AutomationContext.Provider value={automations}>
      <ArtifactCtx.Provider value={artifactCtx}>
      <PreviewCtx.Provider value={previewCtx}>
      <SideCtx.Provider value={sideCtx}>
    <div className="chat-view" ref={viewRef} data-side={side ? '' : undefined} data-reactor={reactor ? '' : undefined} data-agent={agentId} data-fv={files.size ?? undefined}
      data-agent-flow={agentFlow ? (active === false || offline || !chat.online ? 'paused' : 'live') : undefined}
      onClickCapture={links.onClickCapture} onClick={files.onClick} onAuxClick={files.onAuxClick}>
      {files.viewer}
      {links.menu}
      {progress && (
        <SessionProgress
          id={id} items={items} live={live} status={status} onTab={onTab}
          onOpen={(tab, agent = null) => {
            setAgentSel(agent);
            setSide(tab);
            onTab('chat');
          }}
        />
      )}
      <div className="chat-col" hidden={progress}>
        {isSuper && <SuperProgress key={id+sessionId} id={id} state={superTasks} session={sessionId} phase={phase} turn={status?.stop_turn} device={device ?? terminalDevice(id)}/>}
        <div className="chat-main">
          <TranslatorSessionBanner>
            {codexTools && status && !finding && (
              <button type="button" className="btn btn-plain ct-rules" aria-haspopup="dialog" data-set={rules.saved.trim() ? '' : undefined} onClick={() => openTools('rules')}>
                <PencilLine size={14} />{t('ct.rules')}{rules.saved.trim() && ' · ' + t('ct.on')}
              </button>
            )}
            {status && !messageReply && <SideToggle side={side} onSide={setSide} />}
          </TranslatorSessionBanner>
          <FromAssistant id={id} />
          {!finding && <ChatTurnNav items={timelineItems} list={list} inner={inner} onJump={stopFollow} />}
          {finding && <FindBar list={list} inner={inner} more={chat.start > 0} deps={[items, side]} onJump={stopFollow} onClose={() => setFinding(false)} />}
          <SelectionActions id={id} list={list} disabled={phase === 'detached'} />
          {reactor && side !== 'reactor' && status && caps?.usage !== false && <ReactorStrip items={items} used={status?.context} usage={usage} onOpen={() => setSide('reactor')} />}
          <div className="chat-list" data-welcome={emptyView && !items.length && !first && !echo ? '' : undefined} ref={setScrollRef} onScroll={onScroll} onWheel={onWheel} onTouchStart={onTouchStart} onTouchMove={onTouchMove} tabIndex={-1}>
            <QuoteMarks id={id} list={list} inner={inner} />
            <div className="chat-items" ref={setContentRef}>
              {known?.branch && !embedded && <BranchHistory key={id} id={id} device={device ?? terminalDevice(id)}/>}
              {(relay.steps?.length || relay.labels?.length) > 0 && (
                <RelayNotice key={id} relay={relay} state={relayStatus.id === id ? relayStatus.state : null}
                  openSession={embedded || readOnly || isSuper ? null : source => router.navigate('/s/' + source)} />
              )}
              {(chat.start > 0 || replyOlder) && (
                <button type="button" className="chat-event chat-older" onClick={loadOlder}>
                  {t(replyOlderError ? 'asst.reply.retry' : 'chat.older')}
                </button>
              )}
              {opening ? (
                <ChatFresh kind={status && chat.online ? 'starting' : 'load'} title={title} agent={agentId}
                  onRetry={slowOpen ? chat.reconnect : null} />
              ) : fresh.waiting ? (
                <ChatFresh kind={fresh.kind} title={fresh.title} agent={agentId} />
              ) : (
                !!status?.loading && phase !== 'detached' && !items.length && !first && !echo && <ChatFresh kind="load" title={title} agent={agentId} />
              )}
              {!relay.pending && !shownItems.length && status && phase !== 'detached' && !status.loading && !first && !echo && !fresh.waiting && (
                emptyView || (agentId === 'codex' ? <CodexWelcome id={id} disabled={readOnly || (offline && !chat.online) || phase !== 'idle'} /> : <div className="chat-empty">
                  <span className="chat-empty-mark" aria-hidden="true">
                    {agentId === 'claude' ? <Asterisk size={40} /> : agentId === 'agy' ? <GeminiSparkle size={38} /> : <LaunchIcon launch={agentId} size={40} mono />}
                  </span>
                  <p className="chat-empty-title">{t('chat.empty')}</p>
                  {/* 几个常用的开头：点了填进输入框，可以改了再发 */}
                  <div className="chat-starters">
                    {STARTERS.map((k) => (
                      <button key={k} type="button" className="chat-starter" onClick={() => fillInput(id, t(`chat.starter.${k}`))}>
                        {t(`chat.starter.${k}`)}
                      </button>
                    ))}
                  </div>
                  <ChatHowTo agent={agentId} touch={touch} />
                  <p className="chat-note">{t('chat.beta_note')}</p>
                </div>)
              )}
              <EditCtx.Provider value={editCtx}>
                <Rows id={id} items={timelineItems} live={live} trace openReference={onOpenReference} attention={phase === 'approval'} reply={rowsReply} />
              </EditCtx.Provider>
              {suggestion && !echo && !pendingEdit && !fresh.waiting && (
                <div className="chat-next-row">
                  <button type="button" className="chat-next" onClick={() => openTools(suggestion.tab, suggestion.query)}>
                    <Wrench size={15} />{suggestion.query ? t('ct.findPlugin', { name: suggestion.query }) : t(`ct.${suggestion.tab}`)}<ArrowRight size={15} />
                  </button>
                </div>
              )}
              {first && <FirstSend id={id} first={first} onBack={onDraftBack} />}
              {echo && !first && <SentEcho echo={echo} />}
              {replyPreview && !pendingEdit && !fresh.waiting && <ReplyPreview status={replyPreview} items={items} />}
              {phase === 'running' && <Live id={id} status={status} since={since} todos={todos} />}
              {asyncCard && <PendingCard key={`${id}:${sessionId}:${asyncCard.pending.id}`} id={id} pending={asyncCard.pending} active={active && chat.online && !readOnly} />}
              {status?.pending && <PendingCard
                id={id} pending={status.pending} active={active && chat.online && !readOnly} />}
              {/* 这一轮做完了，后台还有命令、子代理在跑 */}
              {phase === 'idle' && (bg.shell > 0 || bg.subagent > 0) && (
                <button type="button" className="chat-event chat-bg-note" onClick={() => openAgent(null)}>
                  <LoaderCircle size={13} className="spin" aria-hidden="true" />
                  {[bg.subagent > 0 && t('chat.bg_agents_still', { count: bg.subagent }), bg.shell > 0 && t('chat.bg_shells_still', { count: bg.shell })].filter(Boolean).join(t('chat.and'))}
                  <span className="chat-more">{t('chat.view')}</span>
                </button>
              )}
              {status?.stats?.failed > 0 && (
                <p className="chat-event">
                  <TriangleAlert size={13} aria-hidden="true" /> {t('chat.format_warning', { version: status.version ?? '?' })}
                </p>
              )}
            </div>
          </div>
          {!following && (
            <button
              type="button"
              className="chat-to-bottom"
              data-unseen={unseen ? '' : undefined}
              onClick={toBottom}
              aria-label={unseen ? t('chat.to_bottom_new') : t('chat.to_bottom')}
              title={unseen ? t('chat.to_bottom_new') : t('chat.to_bottom')}
            >
              <ArrowDown size={16} />
            </button>
          )}
          {active && codexTools && toolView?.scope === toolScope && (toolView.tab === 'rules'
            ? <RuleEditor rules={rules} update={updateRules} onClose={closeTools} />
            : <CodexTools key={toolScope} id={id} initial={toolView} onClose={closeTools} onUse={useTool} />)}
          {sharing && <ShareDialog id={id} device={terminalDevice(id)} items={allItems} more={chat.start > 0} loadAll={loadAll} title={title} agent={agentName} onClose={() => setSharing(false)} />}
          {phase === 'tui' && <TuiDialog id={id} dialog={status?.dialog ?? null} limit={status?.limit} />}
          <ChatPet id={id} active={active} status={status} items={items} touch={touch} />
        </div>
        <div className="chat-dock">
          {live && todos && todos.some((x) => x.status !== 'completed' && x.status !== 'skipped') && (() => {
            const doneCount = todos.filter((x) => x.status === 'completed').length;
            const totalCount = todos.length;
            const pct = totalCount ? Math.round((doneCount / totalCount) * 100) : 0;
            const cur = todos.find((x) => x.status === 'in_progress');
            return (
              <div className="chat-dock-todos-wrap" data-touch={touch ? '' : undefined} data-open={todosOpen ? '' : undefined}>
                <details className="chat-dock-todos" open={todosOpen} onToggle={(e) => setTodosOpen(e.currentTarget.open)}>
                  <summary>
                    <ListTodo size={14} className="chat-todo-ico" aria-hidden="true" />
                    <span className="chat-todo-count">{t('chat.todos', { done: doneCount, total: totalCount })}</span>
                    <span className="ellipsis chat-note">{cur?.activeForm || cur?.content || ''}</span>
                    <span className="chat-todo-bar" aria-hidden="true"><span style={{ width: `${pct}%` }} /></span>
                    {todosOpen ? <ChevronDown size={14} className="chat-todo-chev" aria-hidden="true" /> : <ChevronRight size={14} className="chat-todo-chev" aria-hidden="true" />}
                  </summary>
                  <TodoList todos={todos} active={phase === 'running'} />
                </details>
              </div>
            );
          })()}
          {/* 第一句在等它起来：上面已经写着“正在启动”，这里不再说一遍 */}
          {phase === 'detached' && status && !opening && !first && !fresh.waiting && <Detached id={id} status={status} />}
          {status?.other && phase !== 'tui' && phase !== 'detached' && <OtherScreen id={id} onTab={onTab} />}
          {agentId === 'claude' && phase === 'idle' && !status?.limit?.waiting && !status?.limit?.resume_at && ACCOUNT_ERRORS.includes(status?.error) && <AccountFail id={id} error={status.error} />}
          {agentId === 'agy' && phase === 'idle' && status?.restart_interrupted && <p role="status" className="chat-note chat-sdk-error">{t('chat.agy_restart_interrupted')}</p>}
          {agentId === 'agy' && status?.agy_switched && !status?.agy_quota && <AccountSwitched id={id} sw={status.agy_switched} />}
          {agentId === 'codex' && status?.codex_switched && !status?.codex_quota && <AccountSwitched id={id} agent="codex" sw={status.codex_switched} />}
          {agentId === 'codex' && status != null && <CodexSetup id={id} phase={phase} onTab={onTab} />}
          <OrbitDock
            id={id}
            usage={displayUsage}
            usageError={usageError}
            refreshUsage={refreshUsage}
            tab={progress ? null : side}
            onTab={setSide}
            onClose={() => {
              setSide(null);
              setAgentSel(null);
            }}
            status={status}
            items={items}
            onTermTab={(tab) => onTab?.(tab)}
            onCompact={compact}
            outline={{ list, inner, agent: agentName, title, more: chat.start > 0, onJump: stopFollow }}
            agentSel={agentSel}
            onAgentSel={setAgentSel}
            wide={wide}
            onWide={setWide}
            readOnly={readOnly}
            onConfig={codexTools ? () => openTools('all') : null}
            live={live}
            bg={bg}
            onOpenAgent={openAgent}
          />
          <OrbitContextPop
            id={id}
            agentId={agentId}
            open={ctxPop}
            onClose={() => setCtxPop(false)}
            usage={displayUsage}
            status={status}
            onCompact={compact}
            onOpenTab={(k) => setSide(k)}
            onConfig={codexTools ? () => openTools('all') : () => setSide('config')}
            readOnly={readOnly}
          />
          {agentId === 'codex' && phase === 'idle' && status?.codex_commands && (
            <CodexCommandNotice
              key={status.codex_commands.turn} id={id} notice={status.codex_commands}
              canSend={chat.online && !offline && !readOnly && !status.pending && !status.loading && !status.limit}
            />
          )}
          {!opening && <StatusNotice status={status} online={chat.online} offline={offline} />}
          <NotifyAsk active={active} phase={phase} />
          {active && permOffer?.id === id && (
            <TipBar
              icon={ShieldCheck}
              className="chat-tip"
              dismissOnAction={false}
              onDone={() => {
                permDismissedRef.current.add(id);
                setPermOffer(null);
              }}
              secondary={{
                label: t('chat.perm_offer_settings'),
                onClick: () => router.navigate('/settings#perm'),
              }}
              action={{
                label: permBusy ? t('settings.saving') : t('chat.perm_offer_apply'),
                disabled: permBusy,
                onClick: applyPermOffer,
              }}
            >
              <p>
                {permOffer.target
                  ? t('chat.perm_offer_full')
                  : agentId === 'codex'
                    ? t('chat.perm_offer_ask_codex', { mode: t(`chat.mode_${permOffer.mode}`, { defaultValue: permOffer.mode }) })
                    : t('chat.perm_offer_ask')}
              </p>
            </TipBar>
          )}
          {items.length > 0 && phase === 'idle' && !readOnly && shortcuts}
          {/* 额度用完等待：与输入框合体为单行顶眉（方案 C1）；只读模式下单独挂在底部上方 */}
          {(() => {
            const limitBanner =
              agentId === 'codex' && status?.codex_quota && !status?.limit?.resume_at && phase === 'idle' ? (
                <CodexQuotaOut id={id} error={status.error} readOnly={readOnly} />
              ) :
              (status?.limit?.waiting || status?.limit?.resume_at > 0) && phase !== 'tui' ? (
                <LimitWait id={id} agent={agentId} wait={status.limit} diagnostic={status.codex_quota ? status.error : null} readOnly={readOnly} />
              ) : null;
            const controllerLabel = known?.controller_name || memberName(me, sessionOwner(known)) || t('space.someone');
            return readOnly || spectating ? (
              <>
                {limitBanner && <div className="chat-limit-standalone">{limitBanner}</div>}
                {spectating && (
                  <div className="chat-takeover-bar" role="status">
                    <span className="grow small">
                      <Eye size={14} aria-hidden="true" style={{ verticalAlign: '-2px', marginRight: 6 }} />
                      {t('space.spectating_banner', { name: controllerLabel })}
                    </span>
                    {can(me, 'take_over', known) && (
                      <button type="button" className="btn btn-primary btn-sm" disabled={takingOver} onClick={takeOverSession}>
                        {takingOver && <LoaderCircle size={13} className="spin" aria-hidden="true" />}
                        {t('space.takeover_btn')}
                      </button>
                    )}
                  </div>
                )}
                {footer}
              </>
            ) : (
              <Composer
                suggestedReply={suggestionLabel}
                rules={codexTools ? rules.saved : ''}
                refsList={refsList}
                setRefsList={setRefsList}
                relay={relay}
                markSent={markSent}
                onRelayState={state => setRelayStatus({id, state})}
                handoff={!embedded && !readOnly && !isSuper && !messageReply ? {
                  disabled: !cwd || switching || (offline && !chat.online) || ['approval', 'running'].includes(phase),
                  busy: switching,
                  onPick: changeAgent,
                } : null}
                key={id}
                id={id}
                online={chat.online}
                messageReply={messageReply}
                active={active}
                status={status}
                phase={phase}
                touch={touch}
                offline={offline && !chat.online}
                models={models}
                refreshModels={refreshModels}
                usage={usage}
                items={items}
                onAction={onAction}
                onSide={setSide}
                sideOpen={Boolean(side)}
                onModeChanged={handleModeChanged}
                topBanner={limitBanner}
              />
            );
          })()}
        </div>
      </div>
      {files.dock}
    </div>
      </SideCtx.Provider>
      </PreviewCtx.Provider>
      </ArtifactCtx.Provider>
      </AutomationContext.Provider>
    </AgentCtx.Provider>
    </BranchContext.Provider>
    </TranslatorCtx.Provider>
  );
}
