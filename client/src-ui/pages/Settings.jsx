// 设置窗口（docs/SETTINGS_WINDOW_2026-12-07.md）：居中的一个窗口，盖在会话上面，关掉回到原处。
// 左边一栏按“想做什么”分组，彩色小图标方便一眼找到；右边一次只看一类（地址里的 #分类 决定）。
//   头像一行：账户、会员与安全
//   AI：账号与模型、通知与飞书、权限与工具、技能与宠物
//   这台电脑：外观、终端、远程与网络、文件与浏览器、电脑与成员
//   最下面：关于看看
// 以前的 /ai、/account、/membership、/devices、/members 和各种 #锚点都落到这里对应的分类（sectionOf）。
// 手机上：没带分类时是一整页清单（底栏“我”打开的就是它），点进去是二级页，左上角返回。
// 外观、终端、权限里的选项改了就自动保存，不需要点保存按钮。
import { TranslatorSettings } from './TranslatorSettings.jsx';
import {
  ArrowUpRight,
  Bell,
  Check,
  ChevronLeft,
  ChevronRight,
  Eraser,
  Folder,
  FolderOpen,
  History,
  Info,
  Laptop,
  Loader2,
  Palette,
  Puzzle,
  Search,
  Server,
  ShieldCheck,
  Sparkles,
  SquareTerminal,
  Activity,
  Wifi,
  X,
} from 'lucide-react';
import { idleDuration, idleSetting, idleSettingWasSaved } from '../shared/idle.js';
import { IdleCleanupDialog } from '../shared/IdleCleanup.jsx';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useStatus, webUrl } from '../App.jsx';
import { More, Row } from '../shared/page.jsx';
import { DeviceSwitcher, LocalOnlyToggle, useDevices } from '../shared/devices.jsx';
import { api } from '../shared/api.js';
import ConnectionCards from './Connection.jsx';
import AiNetworkCheck from './AiNetworkCheck.jsx';
import { AttachmentsCard } from '../shared/Attachments.jsx';
import { ClaudeLinkGuardCard, DefaultBrowserCard } from '../shared/linkOpen.jsx';
import { MacFoldersCard } from '../shared/MacFolders.jsx';
import { AgentsSection, ToolsCard, useHubStatus } from './Ai.jsx';
import GuardCard from './Guard.jsx';
import McpCard from './McpCard.jsx';
import NotifySection from './Notify.jsx';
import PetSection from './PetSettings.jsx';
import SkillsSection from './Skills.jsx';
import { CodexExtras } from './ChatManage.jsx';
import Account from './Account.jsx';
import Membership from './Membership.jsx';
import Computers from './Computers.jsx';
import Login from './Login.jsx';
import Members, { MembersCard } from './Members.jsx';
import { FolderField, ShellPicker } from './Terminals.jsx';
import { setLocale } from '../shared/i18n.js';
import { TERM_THEMES, termTheme } from '../shared/termTheme.js';
import { DiagCard, useReportDialog } from '../shared/Report.jsx';
import RelayPicker, { RELAYS_ANCHOR } from '../shared/RelayPicker.jsx';
import { useRouter } from '../shared/router.jsx';
import { shouldRemind, UpdateCheck } from '../shared/Update.jsx';
import { formatDisplayVersion, shortPatchTag } from '../shared/updateHelpers.js';
import { Button, Card, CopyButton, ErrorNote, Modal, Seg, Spinner, Switch, useAction, useLoad, useToast } from '../shared/ui.jsx';
import { useTips } from '../shared/tips.jsx';
import { SyncCard, SyncLabel } from '../shared/SettingsSync.jsx';
import { isTouch } from '../shared/KeyBar.jsx';
import { AUTO_HOURS, useTabPrefs } from '../shared/tabPrefs.js';
import { refreshNativeTerms, useNativeTerms } from '../shared/nativeTerm.js';
import { can, useMe } from '../shared/me.jsx';
import { keyLabel } from '../shared/hotkeys.js';
import { rtcMode, terminalDevice } from '../shared/api.js';
import { consoleHost } from '../shared/consoleHost.js';
import { hasNext, nextAddress, nextBase } from '../shared/nextEntry.js';
import Select from '../shared/Select.jsx';
import { pickLocalized, pluginIcon, pluginRoute } from '../shared/plugins.jsx';

// 开源仓库（客户端 AGPL-3.0-or-later）

const SYSTEM_CJK = '"PingFang SC", "Hiragino Sans GB", "Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans Mono CJK SC", "Noto Sans CJK SC", monospace';

export function fontFamily(font) {
  return `"JetBrains Mono", ${font === 'wenkai' ? '"LXGW WenKai Mono", ' : ''}${SYSTEM_CJK}`;
}

/** 在管理台里加载终端字体（用于预览）。 */
function useTerminalFonts(enabled) {
  useEffect(() => {
    if (!enabled || document.getElementById('ll-term-fonts')) return;
    const l = document.createElement('link');
    l.id = 'll-term-fonts';
    l.rel = 'stylesheet';
    l.href = '/fonts/fonts.css';
    document.head.appendChild(l);
  }, [enabled]);
}

// 分段选择挪到了 shared/ui.jsx；别的页面还从这里引用
export { Seg };

/** 终端配色：每个选项是一小块终端的样子（栏、提示符、光标、几种 ANSI 颜色） */
const THEME_IDS = Object.keys(TERM_THEMES);

function ThemePicker({ value, onChange }) {
  const { t } = useTranslation();
  const active = TERM_THEMES[value] ? value : THEME_IDS[0];
  return (
    <div className="theme-pick" role="group" aria-label={t('settings.theme')}>
      {THEME_IDS.map((id) => {
        const th = TERM_THEMES[id];
        const selected = active === id;
        return (
          <button key={id} type="button" aria-pressed={selected} onClick={() => onChange(id)}>
            <span className="theme-sample" style={{ background: th.bg, borderColor: th.border, color: th.fg }}>
              <span className="theme-sample-bar" style={{ background: th.bar, borderColor: th.border }} />
              <span className="theme-sample-line">
                <span style={{ color: th.accent }}>$</span>
                <span>ls</span>
                <i style={{ background: th.accent }} aria-hidden="true" />
              </span>
              <span className="theme-sample-dots" aria-hidden="true">
                {th.ansi.slice(0, 5).map((c) => (
                  <i key={c} style={{ background: c }} />
                ))}
              </span>
            </span>
            <span className="theme-name">
              {selected && <Check size={14} aria-hidden="true" />}
              <span>{t(`settings.theme_${id}`)}</span>
            </span>
          </button>
        );
      })}
    </div>
  );
}


// 自动保存的设置项（自动更新、附件保留天数在各自的卡片里单独保存）
const KEYS = ['theme', 'font', 'font_size', 'default_workdir', 'default_shell', 'device_name', 'default_full_access', 'idle_stop_minutes', 'idle_stop_days', 'native_terminal'];
const norm = (v, k) => String(v?.[k] ?? '');
const differs = (a, b) => (k) => norm(a, k) !== norm(b, k);
const same = (a, b) => !KEYS.some(differs(a, b));

/** 改动停下 600 毫秒后保存；离开页面时把没保存的立即发出去。保存完成后自动淡出提示。 */
function useAutoSave(status, reload) {
  const [s, setS] = useState(status.settings);
  const [state, setState] = useState({ phase: 'idle', error: null });
  const saved = useRef(status.settings);
  const latest = useRef({ s, status });
  const fadeTimer = useRef(null);
  latest.current = { s, status };

  // 只发改了的项：其余的（包括别的电脑刚同步过来的）由后端沿用现在的值
  const body = (v) =>
    Object.fromEntries(
      KEYS.filter(differs(v, saved.current)).map((k) => [
        k,
        k === 'font_size' || k === 'idle_stop_minutes' || k === 'idle_stop_days' ? Number(v[k]) : v[k],
      ]),
    );

  // 没有未保存的改动时跟着最新状态走（比如别的电脑同步来了新字号）
  useEffect(() => {
    if (same(latest.current.s, saved.current) && !same(status.settings, saved.current)) {
      saved.current = status.settings;
      setS(status.settings);
    }
  }, [status.settings]);

  useEffect(() => {
    if (same(s, saved.current)) return;
    if (fadeTimer.current) {
      clearTimeout(fadeTimer.current);
      fadeTimer.current = null;
    }
    const id = setTimeout(async () => {
      const sent = s;
      setState({ phase: 'saving', error: null });
      try {
        const patch = body(sent);
        const r = await api.put('/settings', patch);
        if (!idleSettingWasSaved(patch, r)) {
          // 保存途中切了电脑或版本：服务端没接受该字段，不显示“已保存”。
          saved.current = r;
          if (latest.current.s === sent) setS(r);
          reload();
          setState({ phase: 'error', error: { code: 'IDLE_TIMEOUT_NOT_APPLIED' } });
          return;
        }
        saved.current = r;
        // 保存期间又改了的话，不覆盖正在输入的内容
        if (latest.current.s === sent) setS(r);
        setState({ phase: 'saved', error: null });
        fadeTimer.current = setTimeout(() => {
          setState((cur) => (cur.phase === 'saved' ? { phase: 'idle', error: null } : cur));
        }, 2200);
        reload();
      } catch (e) {
        setState({ phase: 'error', error: e });
      }
    }, 600);
    return () => clearTimeout(id);
  }, [s]);

  useEffect(
    () => () => {
      if (fadeTimer.current) clearTimeout(fadeTimer.current);
      if (!same(latest.current.s, saved.current)) api.put('/settings', body(latest.current.s)).then(reload, () => {});
    },
    [],
  );

  return [s, setS, state];
}

function IdleTimeout({ settings, set }) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(null);
  const setting = idleSetting(settings);
  if (!setting) return null;
  const { key, value, step, presets, custom } = setting;
  const values = presets.includes(value) ? presets : [...presets, value];
  const options = values.map((n) => [String(n), idleDuration(t, n * step)]);
  const onChange = set(key);
  if (custom) options.push(['custom', t('idle.custom')]);
  return (
    <>
      <Select value={String(value)} aria-label={t('idle.auto_label')} options={options}
        onChange={({ target }) => target.value === 'custom' ? setDraft(String(value || 60)) : onChange(Number(target.value))} />
      {custom && draft !== null && (
        <Modal open title={t('idle.custom')} onClose={() => setDraft(null)}>
          <form onSubmit={(e) => { e.preventDefault(); onChange(Number(draft)); setDraft(null); }}>
            <label>{t('idle.range')}
              <input className="confirm-input" type="number" required min={5} max={525600} step={1} autoFocus
                value={draft} onChange={(e) => setDraft(e.target.value)} />
            </label>
            <div className="modal-actions">
              <Button type="button" variant="ghost" onClick={() => setDraft(null)}>{t('action.cancel')}</Button>
              <Button type="submit">{t('action.confirm')}</Button>
            </div>
          </form>
        </Modal>
      )}
    </>
  );
}

function IdleCard({ settings, set }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <Card id="set-idle" title={t('idle.card')}>
      <Row label={<SyncLabel text={t('idle.auto_label')} />} hint={t('idle.auto_hint')} stack>
        <IdleTimeout settings={settings} set={set} />
      </Row>
      <Row label={t('idle.now_label')} hint={t('idle.now_hint')}>
        <Button variant="ghost" icon={Eraser} onClick={() => setOpen(true)}>
          {t('idle.pick')}
        </Button>
      </Row>
      {open && <IdleCleanupDialog onClose={() => setOpen(false)} />}
    </Card>
  );
}

/** 使用提示：看过的一次性提示、上手清单都重新出现（shared/tips.jsx）。 */
function TipsField() {
  const { t } = useTranslation();
  const tips = useTips();
  const toast = useToast();
  const { busy, run } = useAction();
  const reset = () =>
    run(async () => {
      await tips.reset();
      toast(t('tips.reset_done'));
    });
  return (
    <Row label={t('tips.reset_label')} hint={t('tips.reset_hint')}>
      <Button variant="ghost" busy={busy} onClick={reset}>
        {t('tips.reset')}
      </Button>
    </Row>
  );
}

function SavePill({ state }) {
  const { t } = useTranslation();
  if (state.phase !== 'saving' && state.phase !== 'saved') return null;
  return (
    <div className={`save-pill ${state.phase === 'saved' ? 'ok' : ''}`} role="status" aria-live="polite">
      {state.phase === 'saving' ? (
        <>
          <Loader2 size={14} className="spin" aria-hidden="true" />
          <span>{t('settings.saving')}</span>
        </>
      ) : (
        <>
          <Check size={14} aria-hidden="true" />
          <span>{t('settings.saved')}</span>
        </>
      )}
    </div>
  );
}

/** 滚动到指定锚点并短暂高亮，帮用户一眼锁定目标设置项 */
function focusAnchor(anchor) {
  if (!anchor) return;
  setTimeout(() => {
    const el = document.getElementById(anchor);
    if (!el) return;
    el.scrollIntoView({ behavior: 'smooth', block: 'center' });
    el.classList.remove('settings-flash');
    void el.offsetWidth;
    el.classList.add('settings-flash');
    setTimeout(() => el.classList.remove('settings-flash'), 1600);
  }, 60);
}

// ---------- 分类 ----------
// 左栏：AI 一组、这台电脑一组；账户在顶上的头像一行，关于在最下面。tile 是小图标底色（深浅模式都用同一组，白字够对比）
const NAV = [
  {
    id: 'ai',
    admin: true,
    items: [
      { id: 'ai', icon: Sparkles, tile: '#5b55e6' },
      { id: 'notify', icon: Bell, tile: '#e5534b' },
      { id: 'perm', icon: ShieldCheck, tile: '#2a9461' },
      { id: 'skills', icon: Puzzle, tile: '#8b5cf6' },
    ],
  },
  {
    id: 'pc',
    items: [
      { id: 'look', icon: Palette, tile: '#3478f0' },
      { id: 'term', icon: SquareTerminal, tile: '#3f3f46' },
      { id: 'remote', icon: Wifi, tile: '#0e958f' },
      { id: 'files', icon: Folder, tile: '#d98512' },
      { id: 'devices', icon: Laptop, tile: '#7c7c86' },
    ],
  },
];
const AI_SECTIONS = new Set(['ai', 'notify', 'perm', 'skills']);
const ALL = new Set(['account', 'about', 'members', ...NAV.flatMap((g) => g.items.map((x) => x.id))]);
// 旧地址的锚点（以前设置页四个分区、AI 助手页五块、各卡片 id）落到哪一类
const ALIAS = {
  'codex-advanced': 'perm',
  general: 'look',
  'set-next': 'look',
  terminal: 'term',
  network: 'remote',
  access: 'remote',
  'public-https': 'remote',
  [RELAYS_ANCHOR]: 'remote',
  'ai-network-check': 'remote',
  'set-sync': 'devices',
  'set-members': 'devices',
  'set-attachments': 'files',
  'fingerprint-browser': 'files',
  'claude-link-guard': 'files',
  'set-diag': 'about',
  'set-telemetry': 'about',
  'set-about': 'about',
  accounts: 'ai',
  model: 'ai',
  claude: 'ai',
  'claude-accounts': 'ai',
  'codex-profiles': 'ai',
  'agy-accounts': 'ai',
  usage: 'ai',
  updates: 'ai',
  'agent-updates': 'ai',
  'claude-entrypoint': 'ai',
  translator: 'ai',
  feishu: 'notify',
  tools: 'perm',
  mcp: 'perm',
  guard: 'perm',
  pet: 'skills',
};
// 这些地址以前是单独的页面，现在都是这个窗口里的一类
export const SETTINGS_PATHS = { '/settings': null, '/ai': 'ai', '/account': 'account', '/membership': 'account', '/devices': 'devices', '/members': 'members' };

/** 地址 → 分类；没带分类时是 null（电脑上显示第一类，手机上显示清单） */
export function sectionOf(path, hash) {
  const h = hash.replace(/^#/, '');
  // 老 AI 助手页的 #remote 是“离开电脑也能用”（通知、飞书），不是现在的远程与网络
  const id = path === '/ai' && h === 'remote' ? 'notify' : (ALIAS[h] ?? h);
  if (ALL.has(id)) return id;
  return SETTINGS_PATHS[path] ?? null;
}

/** 搜索用的索引：每项落在哪一类、滚到哪个锚点；kw 是常见说法和同义词 */
const SEARCH_ITEMS = [
  { id: 'codex-advanced', section: 'perm', anchor: 'codex-advanced', titleKey: 'ct.advanced', hintKey: 'ct.advancedHint', kw: 'codex hooks experimental 高级设置 实验功能 自动化' },
  { id: 'ai_accounts', section: 'ai', titleKey: 'setwin.sec.ai', hintKey: 'ai.hub.accounts_desc', kw: 'claude codex agy antigravity model api key account usage quota update 模型 账号 额度 用量 第三方 版本 更新' },
  { id: 'translator', section: 'ai', anchor: 'translator', titleKey: 'translator.title', hintKey: 'translator.desc', kw: 'translator translate claude chinese english openai responses oauth chatgpt 翻译 翻译官 降智 风控 出口 语言 订阅' },
  { id: 'notify', section: 'notify', titleKey: 'setwin.sec.notify', hintKey: 'ai.hub.remote_desc', kw: 'feishu lark bark webhook push notification wecom dingtalk ntfy 通知 飞书 提醒 推送 企业微信 钉钉 勿扰 静音' },
  { id: 'full_access', section: 'perm', anchor: 'set-perm', titleKey: 'settings.default_full_access', hintKey: 'settings.default_full_access_hint', kw: 'permission approve auto ai 权限 审批 确认 全部权限 全权' },
  { id: 'guard', section: 'perm', anchor: 'guard', titleKey: 'guard.title', hintKey: 'guard.lead', kw: 'guard safety command deny checkpoint 安全网 命令规则 拒绝 检查点' },
  { id: 'mcp', section: 'perm', titleKey: 'mcp.title', hintKey: 'ai.hub.tools_desc', kw: 'mcp tool token install 工具 接口 令牌 安装' },
  { id: 'skills', section: 'skills', titleKey: 'skills.title', hintKey: 'skills.sub', kw: 'skill skills 技能 说明书 回收站' },
  { id: 'pet', section: 'skills', titleKey: 'pet.title', hintKey: 'ai.hub.pet_desc', kw: 'pet desk mascot 宠物 桌宠' },
  { id: 'next', section: 'look', anchor: 'set-next', titleKey: 'settings.next_title', hintKey: 'settings.next_hint', kw: 'next nsh beta 试用 新版 界面 经典版' },
  { id: 'language', section: 'look', anchor: 'set-lang', titleKey: 'settings.language', hintKey: 'settings.language_hint', kw: 'lang locale chinese english 中文 英文 语言 界面' },
  { id: 'theme', section: 'look', anchor: 'set-term-appearance', titleKey: 'settings.theme', hintKey: 'settings.terminal', kw: 'color dark light theme 配色 主题 深色 浅色 终端外观' },
  { id: 'font', section: 'look', anchor: 'set-text', titleKey: 'settings.font', hintKey: 'setwin.font_hint', kw: 'font wenkai mono cjk 字体 霞鹜文楷 中文字体' },
  { id: 'font_size', section: 'look', anchor: 'set-text', titleKey: 'settings.font_size', hintKey: 'setwin.font_size_hint', kw: 'font size text 字号 字体大小 大小 放大 缩小' },
  { id: 'tabs_preview', section: 'look', anchor: 'set-tabs', pcOnly: true, titleKey: 'setwin.tabs_preview', hintKey: 'setwin.tabs_preview_hint', kw: 'tab tabs preview italic 标签 预览 斜体 替换' },
  { id: 'tabs_auto', section: 'look', anchor: 'set-tabs', pcOnly: true, titleKey: 'setwin.tabs_auto', hintKey: 'setwin.tabs_auto_hint', kw: 'tab tabs close archive auto 标签 自动 收起 关闭 太多' },
  { id: 'workdir', section: 'term', anchor: 'set-term-defaults', titleKey: 'settings.workdir', hintKey: 'settings.workdir_hint', kw: 'folder directory cwd path 默认文件夹 目录 路径' },
  { id: 'shell', section: 'term', anchor: 'set-term-defaults', titleKey: 'shell.label', hintKey: 'settings.new_terminal', kw: 'bash zsh fish powershell cmd 终端 shell 命令行' },
  { id: 'idle', section: 'term', anchor: 'set-idle', titleKey: 'idle.card', hintKey: 'idle.auto_hint', kw: 'idle stop cleanup session 后台 会话 清理 休眠 自动停止' },
  { id: 'relays', section: 'remote', anchor: RELAYS_ANCHOR, titleKey: 'relays.title', hintKey: 'relays.intro', kw: 'relay latency speed proxy clash 中转 线路 延迟 测速 代理 卡 慢' },
  { id: 'connection', section: 'remote', anchor: 'public-https', titleKey: 'conn_cfg.title', hintKey: 'conn_cfg.intro', kw: 'lan public ipv6 ipv4 direct https cert port nat tunnel frp cloudflare 直连 局域网 公网 穿透 证书 端口' },
  { id: 'access', section: 'remote', anchor: 'access', titleKey: 'conn_cfg.sec_title', hintKey: 'conn_cfg.sec_intro', kw: 'password code whitelist ip security 访问码 密码 白名单 安全' },
  { id: 'ai_network', section: 'remote', anchor: 'ai-network-check', titleKey: 'ai_net.title', hintKey: 'ai_net.intro', kw: 'openai claude gemini chatgpt anthropic google cf cloudflare waf risk block connectivity 连通性 风控 地区 代理 检测' },
  { id: 'attachments', section: 'files', anchor: 'set-attachments', titleKey: 'att.title', hintKey: 'att.lead', kw: 'image screenshot file temp cache 附件 截图 图片 清理 保留天数' },
  { id: 'claude_guard', section: 'files', anchor: 'claude-link-guard', titleKey: 'link_guard.card_title', hintKey: 'link_guard.card_desc', kw: 'claude link domain ban risk 链接 风控 拦截 防封' },
  { id: 'browser_bind', section: 'files', anchor: 'fingerprint-browser', titleKey: 'browser_bind.card_title', hintKey: 'browser_bind.card_desc', kw: 'fingerprint browser profile facet default 指纹 浏览器 远程 默认' },
  { id: 'device_name', section: 'devices', anchor: 'set-general', titleKey: 'settings.device_name', hintKey: 'settings.device_name_hint', kw: 'name host computer 电脑 名称 名字 设备名' },
  { id: 'sync', section: 'devices', anchor: 'set-sync', titleKey: 'sync.title', hintKey: 'sync.lead', kw: 'sync devices multi 同步 多设备 云同步' },
  { id: 'computers', section: 'devices', titleKey: 'acct.computers', hintKey: 'devices.list_hint', kw: 'computer device logout revoke add 电脑 设备 添加 退出 名额' },
  { id: 'members', section: 'devices', anchor: 'set-members', titleKey: 'mem.title', hintKey: 'mem.manage_hint', kw: 'members team role invite admin viewer 成员 团队 角色 邀请 管理员 协作者 负责人' },
  { id: 'account', section: 'account', titleKey: 'acct.account', hintKey: 'setwin.account_sub', kw: 'password 2fa totp email security membership invite renew 密码 两步验证 邮箱 安全 会员 续费 邀请 专属地址' },
  { id: 'telemetry', section: 'about', anchor: 'set-telemetry', titleKey: 'update.telemetry', hintKey: 'update.telemetry_hint', kw: 'privacy telemetry 隐私 遥测' },
  { id: 'update', section: 'about', anchor: 'set-about', titleKey: 'settings.check_update', hintKey: 'update.auto_hint', kw: 'version update auto upgrade 版本 更新 自动更新 升级' },
  { id: 'tips', section: 'about', anchor: 'set-help', titleKey: 'tips.reset_label', hintKey: 'tips.reset_hint', kw: 'tips onboarding guide 新手 引导 提示 重置 上手' },
  { id: 'diag', section: 'about', anchor: 'set-diag', titleKey: 'diag.title', hintKey: 'diag.intro', kw: 'log error bug report feedback 日志 报错 反馈 问题 诊断' },
];

const NARROW = '(max-width: 720px)';
function useNarrow() {
  const [narrow, setNarrow] = useState(() => typeof window !== 'undefined' && window.matchMedia?.(NARROW).matches);
  useEffect(() => {
    const m = window.matchMedia?.(NARROW);
    if (!m) return undefined;
    const on = () => setNarrow(m.matches);
    m.addEventListener('change', on);
    return () => m.removeEventListener('change', on);
  }, []);
  return narrow;
}

function Tile({ icon: Icon, color, size = 22 }) {
  return (
    <span className="sw-tile" style={{ background: color, width: size, height: size }}>
      <Icon size={Math.round(size * 0.6)} strokeWidth={2.2} aria-hidden="true" />
    </span>
  );
}

function Initial({ name, size = 34 }) {
  return (
    <span className="sw-avatar" style={{ width: size, height: size, fontSize: size * 0.42 }} aria-hidden="true">
      {(name || '?').trim().slice(0, 1).toUpperCase()}
    </span>
  );
}

/** 手机清单顶上一排：会话以外的工具（历史、文件、SSH、系统、装着的插件），以前在“我的”弹层的格子里 */
function ToolShortcuts({ onGo }) {
  const { t, i18n } = useTranslation();
  const { status } = useStatus();
  const me = useMe();
  const items = [
    { to: '/history', icon: History, label: t('nav.short.history') },
    { to: '/files', icon: FolderOpen, label: t('nav.short.files') },
    can(me, 'ssh') && { to: '/ssh', icon: Server, label: t('nav.short.ssh') },
    can(me, 'admin') && { to: '/system', icon: Activity, label: t('nav.short.system') },
    ...(status.plugins ?? []).filter((p) => !p.incompatible).map((p) => ({ to: pluginRoute(p.name), icon: pluginIcon(p.icon), label: pickLocalized(p.title, i18n.language) || p.name })),
  ].filter(Boolean);
  return (
    <nav className="sw-tools" aria-label={t('setwin.tools')}>
      {items.map((x) => (
        <button key={x.to} type="button" className="sw-tool" onClick={() => onGo(x.to)}>
          <span className="sw-tool-ico">
            <x.icon size={20} aria-hidden="true" />
          </span>
          <span className="ellipsis">{x.label}</span>
        </button>
      ))}
    </nav>
  );
}

/** 关于：版本、更新、帮助、问题与日志 */
function AboutSection() {
  const { t } = useTranslation();
  const { status } = useStatus();
  const { navigate } = useRouter();
  const tips = useTips();
  const openReport = useReportDialog();
  const caps = status.capabilities;
  const guest = !status.account.logged_in;
  const fine = typeof window !== 'undefined' && window.matchMedia?.('(pointer: fine)').matches;
  const activePatch = status.update?.patch?.active || status.patch_id || '';
  const patchTag = shortPatchTag(activePatch, status.version);
  const displayVer = formatDisplayVersion(status.version, activePatch);
  const versionCopyText = `Looklook ${displayVer}${status.target ? ` (${status.target})` : ''}`;
  const open = (path) => window.open(webUrl(status, path), '_blank', 'noopener');
  return (
    <>
      <div className="sw-hero" id="set-about">
        <span className="sw-hero-icon" aria-hidden="true">
          看
        </span>
        <span className="sw-hero-text">
          <b>
            {t('brand')} {status.version}
            {patchTag && <span className="badge badge-ok">{t('update.patch_badge', { tag: patchTag })}</span>}
            {status.target?.startsWith('windows') && <span className="badge badge-warn">{t('settings.beta')}</span>}
          </b>
          <span className="muted small">{status.target}</span>
        </span>
        <CopyButton text={versionCopyText} variant="ghost" />
      </div>
      <Card>
        <UpdateCheck />
      </Card>
      <Card id="set-help" title={t('setwin.help')}>
        <Row label={t('onboard.menu')}>
          <Button
            variant="ghost"
            onClick={() => {
              tips.unmark('onboard.hide');
              navigate('/');
            }}
          >
            {t('setwin.open')}
          </Button>
        </Row>
        {fine && (
          <Row label={t('keys.title')}>
            <Button variant="ghost" onClick={() => window.dispatchEvent(new Event('ll-shortcuts'))}>
              {keyLabel('mod+/')}
            </Button>
          </Row>
        )}
        <TipsField />
        <Row label={t('nav.docs')}>
          <Button variant="ghost" icon={ArrowUpRight} onClick={() => open('/docs')}>
            {t('setwin.open')}
          </Button>
        </Row>
        <Row label={t('nav.home_page')}>
          <Button variant="ghost" icon={ArrowUpRight} onClick={() => open('/')}>
            {t('setwin.open')}
          </Button>
        </Row>
        {!guest && (
          <Row label={t('report.title')}>
            <Button variant="ghost" onClick={openReport}>
              {t('setwin.open')}
            </Button>
          </Row>
        )}
      </Card>
      <div id="set-diag" className="anchor">
        <DiagCard />
      </div>
      <More summary={t('settings.details')}>
        <dl className="kv">
          <dt>{t('settings.platform')}</dt>
          <dd className="mono">{status.target}</dd>
          <dt>{t('settings.backend')}</dt>
          <dd>{t(caps.persistent ? 'settings.backend_persistent' : 'settings.backend_direct')}</dd>
          <dt>{t('settings.server')}</dt>
          <dd className="mono">{status.account.server}</dd>
          <dt>{t('settings.source')}</dt>
          <dd>AGPL-3.0</dd>
        </dl>
      </More>
    </>
  );
}

/**
 * 设置窗口的内容（外框在 App.jsx 的 SettingsWindow 里）：左栏分类 + 右边一类的内容。
 * `onClose` 关掉整个窗口；`onGo` 去窗口外面的页面（手机清单里的工具）。
 */
function CodexAdvanced() {
  const { t } = useTranslation();
  const [list, error, reload, loading] = useLoad(() => api.get('/instances'));
  const [picked, setPicked] = useState('');
  const rows = (list?.items ?? []).filter(x => x.launch === 'codex' && x.chat_ui);
  const current = rows.find(x => x.id === picked) ?? (rows.length === 1 ? rows[0] : null);
  return <Card id="codex-advanced" title={t('ct.advanced')} sub={t('ct.advancedHint')}>
    {error ? <><ErrorNote error={error} /><Button onClick={reload}>{t('action.refresh')}</Button></>
      : loading ? <p>{t('common.loading')}</p>
      : !rows.length ? <p className="muted small">{t('ct.noSessions')}</p>
      : <Select value={current?.id ?? ''} aria-label={t('ct.session')} onChange={e => setPicked(e.target.value)}
          options={[[ '', t('ct.session') ], ...rows.map(x => [x.id, [x.name || x.id, x.workdir].filter(Boolean).join(' · ')])]} />}
    {current && <div key={current.id} className="ct-advanced"><CodexExtras id={current.id} /></div>}
  </Card>;
}

function NextEntry({ behind, devices }) {
  const { t } = useTranslation();
  const [result, setResult] = useState(null);
  const [attempt, retry] = useState(0);
  const host = rtcMode ? window.top.__llrtc?.deviceOf?.(nextBase) : null;
  const id = behind?.match(/^\/[st]\/([a-z2-7]{8})$/)?.[1];
  const owner = id && terminalDevice(id);
  const href = nextAddress({
    host: rtcMode ? host || '' : null, behind,
    selected: devices.selected, owner, multiple: devices.multi || !!devices.pinned,
  });
  const available = !!href;
  const state = result?.host === host && result?.attempt === attempt ? result.state : 'checking';
  useEffect(() => {
    if (!available) return;
    let live = true;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 8000);
    const setState = state => setResult({ state, host, attempt });
    hasNext(controller.signal).then(
      ok => { if (live) setState(ok ? 'ready' : 'missing'); },
      () => { if (live) setState('error'); },
    ).finally(() => clearTimeout(timer));
    return () => { live = false; clearTimeout(timer); controller.abort(); };
  }, [host, attempt, available]);
  if (!href) return null;
  return (
    <Card id="set-next">
      <Row label={t('settings.next_title')} hint={t(state === 'missing' ? 'settings.next_missing' : state === 'error' ? 'settings.next_error' : 'settings.next_hint')}>
        {state === 'ready' && (
          <a className="btn btn-ghost" href={href} target="_blank" rel="noopener noreferrer">
            {t('settings.next_open')} <ArrowUpRight size={15} aria-hidden="true" />
          </a>
        )}
        {state === 'checking' && <Spinner size={16} />}
        {state === 'error' && <Button variant="ghost" onClick={() => retry(x => x + 1)}>{t('update.retry')}</Button>}
      </Row>
    </Card>
  );
}

export default function Settings({ path = '/settings', behind = '/', onClose, onGo }) {
  const { t, i18n } = useTranslation();
  const { status, reload, stale } = useStatus();
  const { hash, navigate } = useRouter();
  const devices = useDevices();
  const me = useMe();
  const narrow = useNarrow();
  const admin = can(me, 'admin');
  const [s, setS, saveState] = useAutoSave(status, reload);
  const [shells] = useLoad(() => api.get('/shells'));
  const [query, setQuery] = useState('');
  const [version, setVersion] = useState(0);
  const [tabPrefs, setTabPrefs] = useTabPrefs();
  const pc = !isTouch();
  const autoOptions = AUTO_HOURS.map((h) => [String(h), h ? t('setwin.tabs_auto_hours', { count: h }) : t('setwin.tabs_auto_off')]);
  const hub = useHubStatus(version);
  const searchRef = useRef(null);
  const bodyRef = useRef(null);
  const caps = status.capabilities;
  const native = useNativeTerms();
  const nativeHere = native.items.length > 0 && (!devices.multi || devices.selected === devices.def);
  useTerminalFonts(caps.fonts);
  const set = (k) => (v) => setS({ ...s, [k]: v });
  const guest = !status.account.logged_in;
  const sess = status.account.session;
  const visible = (id) => admin || !AI_SECTIONS.has(id);
  const asked = sectionOf(path, hash);
  // 电脑上没带分类就看第一类；手机上没带分类是清单
  const section = asked && visible(asked) ? asked : narrow ? null : admin ? 'ai' : 'look';
  const activeTheme = TERM_THEMES[s.theme] ? s.theme : THEME_IDS[0];
  const th = termTheme(activeTheme);
  const updateDot = shouldRemind(status.update);
  const searching = query.trim().length > 0;
  const perDevice = section !== 'account' && (devices.multi || devices.localOnly);

  const go = (id) => {
    setQuery('');
    if (!id && window.history.state?.llSettingsList) window.history.back();
    else navigate(id ? `/settings#${id}` : '/settings', { replace: !(narrow && !section && id) });
    bodyRef.current?.scrollTo?.(0, 0);
  };

  // 按 / 快速聚焦搜索框（不在输入框里时）
  useEffect(() => {
    const onKey = (e) => {
      if (e.key !== '/' || e.metaKey || e.ctrlKey || e.altKey) return;
      const tag = document.activeElement?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || document.activeElement?.isContentEditable) return;
      e.preventDefault();
      searchRef.current?.focus();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // 带着卡片锚点（#access、#relays……）进来时滚到那张卡片
  useEffect(() => {
    const h = hash.replace(/^#/, '');
    if (h && ALIAS[h] && document.getElementById(h)) focusAnchor(h);
  }, [hash]);

  const results = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return [];
    const terms = q.split(/\s+/).filter(Boolean);
    return SEARCH_ITEMS.filter((item) => {
      if (item.id === 'next' && consoleHost.base) return false;
      if (item.id === 'relays' && status.public_direct) return false;
      if (!visible(item.section)) return false;
      if (item.pcOnly && !pc) return false;
      const hay = [t(item.titleKey), t(item.hintKey), t(`setwin.sec.${item.section}`), item.kw].join(' ').toLowerCase();
      return terms.every((term) => hay.includes(term));
    });
  }, [query, t, admin, status.public_direct]);
  const hits = useMemo(() => {
    const n = {};
    for (const r of results) n[r.section] = (n[r.section] ?? 0) + 1;
    return n;
  }, [results]);

  const jumpTo = (item) => {
    go(item.section);
    focusAnchor(item.anchor);
  };

  // 左栏每一类旁边的小字：要你处理的（飞书断了）点个红点，搜索时是命中几条
  const badge = (id) => {
    if (searching) return hits[id] ? <span className="sw-count">{hits[id]}</span> : null;
    if (id === 'notify' && hub.remote?.warn) return <i className="sw-dot" title={hub.remote.text} />;
    return null;
  };

  const sections = {
    account: guest ? (
      <Login drawer />
    ) : (
      <>
        <div className="sw-hero">
          <Initial name={sess?.user.nickname} size={56} />
          <span className="sw-hero-text">
            <b>{sess?.user.nickname}</b>
            <span className="muted small">{t('setwin.account_sub')}</span>
          </span>
        </div>
        <Account />
        <Membership />
      </>
    ),
    ai: (
      <>
        <AgentsSection />
        <TranslatorSettings />
      </>
    ),
    notify: <NotifySection />,
    perm: (
      <>
        <Card id="set-perm" title={t('setwin.perm_title')}>
          <Row label={<SyncLabel text={t('settings.default_full_access')} />} hint={t('settings.default_full_access_hint')}>
            <Seg
              value={Boolean(s.default_full_access)}
              label={t('settings.default_full_access')}
              onChange={set('default_full_access')}
              options={[
                [false, t('settings.default_full_access_ask')],
                [true, t('settings.default_full_access_on')],
              ]}
            />
          </Row>
        </Card>
        <div id="guard" className="anchor">
          <GuardCard />
        </div>
        <McpCard onChange={() => setVersion((v) => v + 1)} />
        <ToolsCard version={version} />
        <CodexAdvanced key={devices.selected} />
      </>
    ),
    skills: (
      <>
        <SkillsSection onChange={() => setVersion((v) => v + 1)} />
        <PetSection />
      </>
    ),
    look: (
      <>
        {!consoleHost.base && <NextEntry behind={behind} devices={devices} />}
        <Card id="set-lang">
          <Row label={t('settings.language')} hint={devices.multi ? t('settings.language_hint') : undefined}>
            <Seg
              value={i18n.language?.startsWith('en') ? 'en-US' : 'zh-CN'}
              label={t('settings.language')}
              onChange={setLocale}
              options={[
                ['zh-CN', '中文'],
                ['en-US', 'English'],
              ]}
            />
          </Row>
        </Card>
        <Card id="set-term-appearance" title={<SyncLabel text={t('settings.theme')} />}>
          <div
            className="term-preview"
            style={{
              '--preview-font': fontFamily(s.font),
              '--term-bg': th.bg,
              '--term-bar': th.bar,
              '--term-line': th.border,
              '--term-fg': th.fg,
              '--term-muted': th.muted,
              '--term-accent': th.accent,
            }}
          >
            <div className="term-preview-bar" aria-hidden="true">
              <span className="term-preview-dots">
                <i style={{ background: th.ansi[0] }} />
                <i style={{ background: th.ansi[2] }} />
                <i style={{ background: th.ansi[1] }} />
              </span>
              <span className="term-preview-title">
                {t(`settings.theme_${activeTheme}`)} · {s.font_size}px
              </span>
            </div>
            <div className="font-preview" style={{ color: th.fg, fontSize: `${s.font_size}px` }}>
              {t('settings.preview')}
            </div>
          </div>
          <ThemePicker value={activeTheme} onChange={set('theme')} />
        </Card>
        <Card id="set-text" title={t('setwin.text')}>
          <Row label={<SyncLabel text={t('settings.font')} />} hint={caps.fonts ? undefined : t('settings.font_missing')}>
            <Seg
              value={s.font}
              label={t('settings.font')}
              onChange={set('font')}
              options={[
                ['wenkai', t('settings.font_wenkai')],
                ['system', t('settings.font_system')],
              ]}
            />
          </Row>
          <Row label={<SyncLabel text={t('settings.font_size')} />}>
            <Seg value={Number(s.font_size)} label={t('settings.font_size')} onChange={set('font_size')} options={[13, 14, 15, 16, 18, 20].map((n) => [n, String(n)])} />
          </Row>
        </Card>
        {pc && (
          <Card id="set-tabs" title={t('setwin.tabs_title')}>
            <Row label={t('setwin.tabs_preview')} hint={t('setwin.tabs_preview_hint')}>
              <Switch checked={tabPrefs.preview} onChange={(v) => setTabPrefs({ preview: v })} label={t('setwin.tabs_preview')} />
            </Row>
            <Row label={t('setwin.tabs_auto')} hint={`${t('setwin.tabs_auto_hint')} ${t('setwin.tabs_only_pc')}`}>
              <Select value={String(tabPrefs.autoHours)} aria-label={t('setwin.tabs_auto')} onChange={(e) => setTabPrefs({ autoHours: Number(e.target.value) })} options={autoOptions} />
            </Row>
          </Card>
        )}
      </>
    ),
    term: (
      <>
        <Card id="set-term-defaults" title={t('settings.new_terminal')}>
          <FolderField label={t('settings.workdir')} hint={t('settings.workdir_hint')} value={s.default_workdir} onChange={set('default_workdir')} />
          <ShellPicker value={s.default_shell ?? ''} onChange={set('default_shell')} data={shells} />
          {nativeHere && (
            <Row label={t('native.setting')} hint={t('native.setting_hint')} stack>
              <Seg
                value={s.native_terminal || ''}
                label={t('native.setting')}
                onChange={(v) => {
                  set('native_terminal')(v);
                  setTimeout(refreshNativeTerms, 1500);
                }}
                options={[['', t('native.builtin')], ...native.items.map((x) => [x.id, x.name])]}
              />
            </Row>
          )}
        </Card>
        <IdleCard settings={s} set={set} />
      </>
    ),
    remote: (
      <>
        {!status.public_direct && status.relay && status.relay.state !== 'off' && <RelayPicker />}
        <ConnectionCards />
        {(devices.localOnly || (devices.canLocalOnly && (!devices.multi || devices.selected === devices.def))) && (
          <Card title={t('devices.mine')}>
            <LocalOnlyToggle menu={false} />
          </Card>
        )}
        <AiNetworkCheck />
      </>
    ),
    files: (
      <>
        <div id="set-attachments" className="anchor">
          <AttachmentsCard />
        </div>
        <ClaudeLinkGuardCard />
        <DefaultBrowserCard
          device={devices.selected}
          onOpenBrowser={() => {
            if (onGo) onGo('/browser');
            else {
              onClose?.();
              navigate('/browser');
            }
          }}
        />
        {caps.os === 'darwin' && status.access === 'local' && <MacFoldersCard />}
      </>
    ),
    devices: (
      <>
        <Card id="set-general" title={t('setwin.this_pc')}>
          <Row label={t('settings.device_name')} hint={t('settings.device_name_hint')}>
            <div className="srow2-input-wrap">
              <input className="srow2-input" value={s.device_name} onChange={(e) => set('device_name')(e.target.value)} maxLength={64} placeholder={t('settings.device_name_auto')} />
              {s.device_name && (
                <button type="button" className="srow2-clear" aria-label={t('settings.device_name_clear')} title={t('settings.device_name_clear')} onClick={() => set('device_name')('')}>
                  <X size={14} aria-hidden="true" />
                </button>
              )}
            </div>
          </Row>
        </Card>
        <div id="set-sync" className="anchor">
          <SyncCard />
        </div>
        {(!guest || !rtcMode) && <Computers />}
        <MembersCard />
      </>
    ),
    members: <Members />,
    about: <AboutSection />,
  };
  const autosaved = section === 'look' || section === 'term' || section === 'perm' || section === 'devices';
  const title = section ? t(`setwin.sec.${section}`) : t('setwin.title');

  // 搜索结果里能直接改的项（开关、分段、下拉、电脑名）；别的点进去改
  const inline = (id) => {
    switch (id) {
      case 'language':
        return <Seg value={i18n.language?.startsWith('en') ? 'en-US' : 'zh-CN'} label={t('settings.language')} onChange={setLocale} options={[['zh-CN', '中文'], ['en-US', 'English']]} />;
      case 'full_access':
        return <Seg value={Boolean(s.default_full_access)} label={t('settings.default_full_access')} onChange={set('default_full_access')} options={[[false, t('settings.default_full_access_ask')], [true, t('settings.default_full_access_on')]]} />;
      case 'theme':
        return <Select value={activeTheme} aria-label={t('settings.theme')} onChange={(e) => set('theme')(e.target.value)} options={THEME_IDS.map((id) => [id, t(`settings.theme_${id}`)])} />;
      case 'font':
        return <Seg value={s.font} label={t('settings.font')} onChange={set('font')} options={[['wenkai', t('settings.font_wenkai')], ['system', t('settings.font_system')]]} />;
      case 'font_size':
        return <Seg value={Number(s.font_size)} label={t('settings.font_size')} onChange={set('font_size')} options={[13, 14, 15, 16, 18, 20].map((n) => [n, String(n)])} />;
      case 'idle':
        return <IdleTimeout settings={s} set={set} />;
      case 'tabs_preview':
        return <Switch checked={tabPrefs.preview} onChange={(v) => setTabPrefs({ preview: v })} label={t('setwin.tabs_preview')} />;
      case 'tabs_auto':
        return <Select value={String(tabPrefs.autoHours)} aria-label={t('setwin.tabs_auto')} onChange={(e) => setTabPrefs({ autoHours: Number(e.target.value) })} options={autoOptions} />;
      case 'termd':
        return <Switch checked={Boolean(s.termd)} onChange={set('termd')} label={t('settings.termd')} />;
      case 'device_name':
        return <input className="srow2-input" value={s.device_name} onChange={(e) => set('device_name')(e.target.value)} maxLength={64} placeholder={t('settings.device_name_auto')} aria-label={t('settings.device_name')} />;
      default:
        return null;
    }
  };
  const resultsView =
    results.length === 0 ? (
      <p className="muted">{t('settings.search_empty', { query: query.trim() })}</p>
    ) : (
      <Card title={t('settings.search_results', { count: results.length })}>
        <ErrorNote error={saveState.error} />
        <ul className="settings-hits">
          {results.map((item) => {
            const ctl = inline(item.id);
            const text = (
              <span className="settings-hit-main">
                <span className="settings-hit-title">{t(item.titleKey)}</span>
                <span className="settings-hit-hint">
                  {t(`setwin.sec.${item.section}`)} · {t(item.hintKey)}
                </span>
              </span>
            );
            return (
              <li key={item.id}>
                {ctl ? (
                  <div className="settings-hit settings-hit-edit">
                    {text}
                    <span className="settings-hit-ctl">{ctl}</span>
                    <button type="button" className="btn btn-plain btn-icon settings-hit-go" onClick={() => jumpTo(item)} aria-label={t('setwin.go_to', { name: t(`setwin.sec.${item.section}`) })} title={t('setwin.go_to', { name: t(`setwin.sec.${item.section}`) })}>
                      <ChevronRight size={16} aria-hidden="true" />
                    </button>
                  </div>
                ) : (
                  <button type="button" className="settings-hit" onClick={() => jumpTo(item)}>
                    {text}
                    <ChevronRight size={16} className="sw-chev" aria-hidden="true" />
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      </Card>
    );

  const nav = (
    <aside className="sw-side" aria-label={t('setwin.title')}>
      {narrow && (
        <header className="sw-list-head">
          <h1>{t('setwin.title')}</h1>
          <button type="button" className="btn btn-plain btn-icon" onClick={onClose} aria-label={t('action.close')}>
            <X size={20} />
          </button>
        </header>
      )}
      <label className="sw-search">
        <Search size={14} aria-hidden="true" />
        <input
          ref={searchRef}
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape' && query) {
              e.preventDefault();
              e.stopPropagation();
              setQuery('');
            } else if (e.key === 'Enter' && results.length > 0) {
              e.preventDefault();
              jumpTo(results[0]);
            }
          }}
          placeholder={t('setwin.search')}
          aria-label={t('settings.search_placeholder')}
          autoComplete="off"
          spellCheck={false}
        />
      </label>
      <button type="button" className={`sw-item sw-me ${section === 'account' && !searching ? 'active' : ''}`} onClick={() => go('account')} aria-current={section === 'account' ? 'page' : undefined}>
        <Initial name={guest ? null : sess?.user.nickname} />
        <span className="sw-me-text">
          <b className="ellipsis">{guest ? t('upsell.menu') : sess?.user.nickname}</b>
          <span className="ellipsis">{guest ? t('upsell.menu_hint') : t('setwin.account_sub')}</span>
        </span>
        {narrow && <ChevronRight size={16} className="sw-chev" aria-hidden="true" />}
      </button>
      {narrow && searching && <div className="sw-narrow-hits">{resultsView}</div>}
      {narrow && !searching && <ToolShortcuts onGo={onGo} />}
      {!(narrow && searching) &&
        NAV.filter((g) => !g.admin || admin).map((g) => (
        <div key={g.id} className="sw-group" role="group" aria-label={t(`setwin.group.${g.id}`)}>
          {narrow && <p className="sw-group-label">{t(`setwin.group.${g.id}`)}</p>}
          <div className="sw-group-box">
          {g.items.map((x) => {
            const on = (section === x.id || (x.id === 'devices' && section === 'members')) && !searching;
            return (
              <button key={x.id} type="button" className={`sw-item ${on ? 'active' : ''} ${searching && !hits[x.id] ? 'dim' : ''}`} onClick={() => go(x.id)} aria-current={on ? 'page' : undefined}>
                <Tile icon={x.icon} color={x.tile} />
                <span className="grow ellipsis">{t(`setwin.sec.${x.id}`)}</span>
                {badge(x.id)}
                {narrow && <ChevronRight size={16} className="sw-chev" aria-hidden="true" />}
              </button>
            );
          })}
          </div>
        </div>
      ))}
      <span className="grow" />
      <button type="button" className={`sw-item sw-about ${section === 'about' && !searching ? 'active' : ''}`} onClick={() => go('about')} aria-current={section === 'about' ? 'page' : undefined}>
        {narrow && <Tile icon={Info} color="#7c7c86" />}
        <span className="grow ellipsis">{t('setwin.sec.about')}</span>
        {updateDot ? (
          <i className="sw-dot" title={t('update.badge')} />
        ) : (
          <span className="sw-ver">{formatDisplayVersion(status.version, status.update?.patch?.active || status.patch_id)}</span>
        )}
        {narrow && <ChevronRight size={16} className="sw-chev" aria-hidden="true" />}
      </button>
    </aside>
  );

  const main = (
    <section className="sw-main" aria-label={title}>
      <header className="sw-head">
        {narrow && (
          <button type="button" className="btn btn-plain btn-icon sw-back" onClick={() => go(null)} aria-label={t('setwin.title')} title={t('setwin.title')}>
            <ChevronLeft size={22} aria-hidden="true" />
          </button>
        )}
        <h2 className="ellipsis">{searching ? t('setwin.search_title', { query: query.trim() }) : title}</h2>
        {perDevice && !searching && <DeviceSwitcher perDevice helpUrl={webUrl(status, '/docs/remote')} />}
        {perDevice && !searching && stale && <span className="badge" role="status">{t('devices.cached_state')}</span>}
        <span className="grow" />
        {!narrow && (
          <button type="button" className="btn btn-plain btn-icon" onClick={onClose} aria-label={t('action.close')} title={`${t('action.close')} (Esc)`}>
            <X size={18} />
          </button>
        )}
      </header>
      <div className="sw-body" ref={bodyRef}>
        <div className="sw-content">
          {searching ? (
            resultsView
          ) : (
            <>
              {autosaved && <ErrorNote error={saveState.error} />}
              {sections[section]}
            </>
          )}
        </div>
      </div>
      {(autosaved || searching) && <SavePill state={saveState} />}
    </section>
  );

  // 手机：清单和二级页只显示一个；搜索时显示结果
  if (narrow) return <div className="sw sw-narrow">{section || searching ? (searching ? <>{nav}</> : main) : nav}</div>;
  return (
    <div className="sw">
      {nav}
      {main}
    </div>
  );
}
