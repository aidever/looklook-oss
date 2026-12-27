// 助理 100x 工作台组件：
// - AssistantWelcome：空白对话时的任务指挥台（问候、工作区脉搏、6 张高频快捷指令卡、最近项目直达标签）
// - AssistantLiveBar：右栏收起时对话顶部的紧凑实时执行条（耗时计时、当前步骤、侧栏速览、一键停止）
// - AssistantCommandPalette：⌘K / Ctrl+K 全局助理命令面板（跳会话、提前启动排队、插入指令、切面板、重启）
import { touchUi, useLayer } from '../shared/layers.js';
import {
  Activity,
  ArrowRight,
  BookOpen,
  Command,
  Compass,
  FolderGit2,
  GitBranch,
  Hourglass,
  Layers,
  ListChecks,
  Loader2,
  Play,
  RotateCcw,
  Search,
  Shield,
  Sparkles,
  Square,
  X,
} from 'lucide-react';
import { PageActive } from '../shared/ui.jsx';
import { useContext, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import {
  assistantPulse,
  buildCommandPaletteItems,
  filterPaletteItems,
  formatElapsed,
  greetingPeriod,
} from '../shared/assistantHelpers.js';
import { AssistantShortcuts } from './AssistantDesk.jsx';
import { LaunchIcon } from '../shared/brands.jsx';
import { baseName } from '../shared/sessions.jsx';

const WELCOME_ACTIONS = [
  ['brief', Compass],
  ['parallel', Layers],
  ['errand', Search],
  ['wait', Hourglass],
  ['memory', BookOpen],
  ['agreement', Shield],
];

/** 往助理输入框插入一段内容并聚焦（用户可微调后发送） */
export function insertIntoAssistant(brainId, text) {
  if (!brainId || !text) return;
  window.dispatchEvent(new CustomEvent(`ll-chat-insert:${brainId}`, { detail: text }));
}

/** 空白助理对话时的任务指挥台 */
export function AssistantWelcome({ brainId, state, groups, onOpenTab }) {
  const { t } = useTranslation();
  const period = greetingPeriod();
  const pulse = useMemo(() => assistantPulse(state), [state]);
  const projects = state?.projects ?? [];
  const agreements = state?.agreements?.length ?? 0;

  return (
    <div className="asst-welcome">
      <div className="asst-welcome-hero">
        <span className="asst-welcome-eyebrow">
          <Sparkles size={14} aria-hidden="true" />
          {t('asst.welcome.eyebrow')}
        </span>
        <h2>{t(`asst.welcome.greeting.${period}`)}</h2>
        <p>{t('asst.welcome.subtitle')}</p>
      </div>

      {(pulse.working > 0 || pulse.waiting > 0 || pulse.queued > 0 || pulse.pendingMem > 0 || agreements > 0) && (
        <div className="asst-welcome-pulse" role="group" aria-label={t('asst.welcome.pulse_label')}>
          {pulse.waiting > 0 && (
            <button type="button" className="asst-pulse-chip is-warn" onClick={() => onOpenTab?.('activity')}>
              <Activity size={13} aria-hidden="true" />
              {t('asst.row_waiting', { count: pulse.waiting })}
            </button>
          )}
          {pulse.working > 0 && (
            <button type="button" className="asst-pulse-chip is-live" onClick={() => onOpenTab?.('activity')}>
              <Loader2 size={13} className="spin" aria-hidden="true" />
              {t('asst.row_working', { count: pulse.working })}
            </button>
          )}
          {pulse.queued > 0 && (
            <button type="button" className="asst-pulse-chip" onClick={() => onOpenTab?.('activity')}>
              <Layers size={13} aria-hidden="true" />
              {t('asst.welcome.queued_n', { count: pulse.queued })}
            </button>
          )}
          {pulse.pendingMem > 0 && (
            <button type="button" className="asst-pulse-chip is-warn" onClick={() => onOpenTab?.('memory')}>
              <BookOpen size={13} aria-hidden="true" />
              {t('asst.mem.pending_n', { count: pulse.pendingMem })}
            </button>
          )}
          {agreements > 0 && (
            <button type="button" className="asst-pulse-chip" onClick={() => onOpenTab?.('agreements')}>
              <ListChecks size={13} aria-hidden="true" />
              {t('asst.welcome.agreements_n', { count: agreements })}
            </button>
          )}
        </div>
      )}

      <AssistantShortcuts id={brainId} groups={groups} />
      <div className="asst-welcome-grid">
        {WELCOME_ACTIONS.map(([key, Icon]) => (
          <button
            key={key}
            type="button"
            className="asst-welcome-card"
            onClick={() => insertIntoAssistant(brainId, t(`asst.welcome.act_${key}_prompt`))}
          >
            <span className="asst-welcome-ico">
              <Icon size={16} aria-hidden="true" />
            </span>
            <span className="asst-welcome-copy">
              <strong>{t(`asst.welcome.act_${key}_title`)}</strong>
              <span>{t(`asst.welcome.act_${key}_desc`)}</span>
            </span>
            <ArrowRight size={14} className="asst-welcome-arrow" aria-hidden="true" />
          </button>
        ))}
      </div>

      {projects.length > 0 && (
        <div className="asst-welcome-projects">
          <span className="asst-welcome-label">
            <FolderGit2 size={13} aria-hidden="true" />
            {t('asst.welcome.recent_projects')}
          </span>
          <div className="asst-proj-chips">
            {projects.slice(0, 8).map((p) => (
              <button
                key={p.path}
                type="button"
                className="asst-proj-chip"
                title={p.path}
                onClick={() => insertIntoAssistant(brainId, `@${p.name} `)}
              >
                {p.name}
              </button>
            ))}
          </div>
        </div>
      )}

      <p className="asst-welcome-hint">
        <Command size={12} aria-hidden="true" />
        {t('asst.welcome.hotkey_hint')}
      </p>
    </div>
  );
}

/** 实时执行条：当右栏收起且有派出去的会话 / 跑腿正在执行时，在对话顶部安静地展示实时进度与耗时 */
export function AssistantLiveBar({ tasks, queue = [], onOpen, onStop, onOpenActivity }) {
  const { t } = useTranslation();
  const active = useContext(PageActive);
  const working = useMemo(() => (tasks ?? []).filter((x) => x.state === 'working'), [tasks]);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!active || working.length === 0) return undefined;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [active, working.length]);
  if (working.length === 0 && queue.length === 0) return null;
  const primary = working[0];
  const elapsed = primary?.since ? formatElapsed(now - primary.since) : '';
  return (
    <div className="asst-livebar" role="status" aria-live="polite">
      {primary ? (
        <>
          <button type="button" className="asst-livebar-main" onClick={() => onOpen(primary.session)}>
            <Loader2 size={14} className="spin asst-livebar-ico" aria-hidden="true" />
            {primary.engine && <LaunchIcon launch={primary.engine} size={13} />}
            {primary.errand && <span className="asst-chip-tag">{t('asst.errand')}</span>}
            <strong className="ellipsis">{primary.title}</strong>
            <span className="muted ellipsis">
              · {baseName(primary.project) || primary.project}
              {primary.doing ? ` · ${primary.doing}` : ''}
            </span>
          </button>
          {elapsed && <span className="asst-livebar-time">{elapsed}</span>}
          {working.length > 1 && (
            <button type="button" className="btn btn-plain btn-sm asst-livebar-more" onClick={onOpenActivity}>
              +{working.length - 1}
            </button>
          )}
          {queue.length > 0 && (
            <button type="button" className="btn btn-plain btn-sm asst-livebar-more" onClick={onOpenActivity}>
              {t('asst.welcome.queued_n', { count: queue.length })}
            </button>
          )}
          <button
            type="button"
            className="btn btn-plain btn-icon btn-sm"
            onClick={() => onStop?.(primary.session)}
            aria-label={t('asst.stop')}
            title={t('asst.stop')}
          >
            <Square size={11} aria-hidden="true" />
          </button>
        </>
      ) : (
        <button type="button" className="asst-livebar-main" onClick={onOpenActivity}>
          <Layers size={14} className="asst-livebar-ico" aria-hidden="true" />
          <span>{t('asst.welcome.queued_n', { count: queue.length })}</span>
          <span className="muted ellipsis">· {queue[0]?.title}</span>
        </button>
      )}
    </div>
  );
}

/** ⌘K / Ctrl+K 助理命令面板 */
export function AssistantCommandPalette({ open, onClose, state, brainId, onOpenSession, onOpenTab, onStartQueue, onRestart }) {
  useLayer(open, onClose, { history: touchUi });
  const { t } = useTranslation();
  const [q, setQ] = useState('');
  const [idx, setIdx] = useState(0);
  const inputRef = useRef(null);

  const allItems = useMemo(() => (open ? buildCommandPaletteItems(state, t) : []), [open, state, t]);
  const filtered = useMemo(() => filterPaletteItems(allItems, q), [allItems, q]);

  useEffect(() => {
    if (!open) return;
    setQ('');
    setIdx(0);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, [open]);

  useEffect(() => {
    setIdx(0);
  }, [q]);

  if (!open) return null;

  const run = (item) => {
    if (!item) return;
    onClose();
    const act = item.action;
    if (act.type === 'open_session') onOpenSession?.(act.session);
    else if (act.type === 'start_queue') onStartQueue?.(act.dispatch);
    else if (act.type === 'insert_prompt') insertIntoAssistant(brainId, act.prompt);
    else if (act.type === 'open_tab') onOpenTab?.(act.tab);
    else if (act.type === 'restart') onRestart?.();
  };

  const onKeyDown = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      onClose();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      setIdx((i) => (filtered.length ? (i + 1) % filtered.length : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setIdx((i) => (filtered.length ? (i - 1 + filtered.length) % filtered.length : 0));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      run(filtered[idx]);
    }
  };

  const groupIcon = (g) => {
    if (g === 'sessions') return Activity;
    if (g === 'queue') return Play;
    if (g === 'projects') return GitBranch;
    if (g === 'prompts') return Sparkles;
    return RotateCcw;
  };

  return (
    <div className="asst-cmd-backdrop" role="presentation" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="asst-cmd" role="dialog" aria-modal="true" aria-label={t('asst.cmd.title')} onKeyDown={onKeyDown}>
        <div className="asst-cmd-head">
          <Search size={15} aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder={t('asst.cmd.placeholder')}
            aria-label={t('asst.cmd.placeholder')}
          />
          <button type="button" className="btn btn-plain btn-icon btn-sm" onClick={onClose} aria-label={t('action.close')}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div className="asst-cmd-list" role="listbox">
          {filtered.length === 0 ? (
            <p className="asst-cmd-empty">{t('asst.cmd.empty')}</p>
          ) : (
            filtered.slice(0, 24).map((item, i) => {
              const Icon = groupIcon(item.group);
              return (
                <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={i === idx}
                  className="asst-cmd-item"
                  data-active={i === idx ? '' : undefined}
                  onMouseEnter={() => setIdx(i)}
                  onClick={() => run(item)}
                >
                  <Icon size={14} className="asst-cmd-ico" aria-hidden="true" />
                  <span className="asst-cmd-text">
                    <span className="asst-cmd-title">
                      {item.badge && <span className="asst-chip-tag">{item.badge}</span>}
                      <span className="ellipsis">{item.title}</span>
                    </span>
                    {item.sub && <span className="asst-cmd-sub ellipsis">{item.sub}</span>}
                  </span>
                  <span className="asst-cmd-group">{t(`asst.cmd.group.${item.group}`)}</span>
                </button>
              );
            })
          )}
        </div>
        <div className="asst-cmd-foot">
          <span>↑↓ {t('asst.cmd.move')}</span>
          <span>↵ {t('asst.cmd.run')}</span>
          <span>Esc {t('action.close')}</span>
        </div>
      </div>
    </div>
  );
}
