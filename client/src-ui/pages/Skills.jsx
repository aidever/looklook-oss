// AI 助手页 → 技能：这台电脑上各 AI 工具在用户级目录里装的技能（后端 src/skills.rs）。
// 列表只放能管的（用户装的），按工具筛选，多了才有搜索框；Codex 内置的、Claude Code 插件带的收在底下“只能看”。
// 点一行看详情（抽屉：说明、谁在用、SKILL.md、文件、路径）；删除先进回收站，提示里能撤销，7 天后自动清掉。
// 远程看别的电脑时（页头设备切换）列的就是那台电脑的，删除一样能用。
import { ChevronRight, FolderSymlink, RefreshCw, Share2, Sparkles, Trash2 } from 'lucide-react';
import { createContext, useContext, useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api as baseApi } from '../shared/api.js';

// 技能是哪台电脑上的：AI 助手页是顶栏选中的那台；对话页的 /skills 弹窗是会话所在那台（deviceApi）
const ApiCtx = createContext(baseApi);
const useApi = () => useContext(ApiCtx);
export const SkillsApi = ApiCtx.Provider;
import { errorText } from '../shared/i18n.js';
import Markdown from '../shared/Markdown.jsx';
import { can, memberName, useMe } from '../shared/me.jsx';
import { More } from '../shared/page.jsx';
import { Button, Card, CopyButton, Drawer, Empty, ErrorNote, Skeleton, Time, useConfirm, useLoad, useToast } from '../shared/ui.jsx';
import { formatBytes } from '../shared/xfer.js';

export const TOOL_NAMES = { claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity' };
const TOOL_ORDER = ['claude', 'codex', 'agy'];
const SEARCH_FROM = 8;

const skillUrl = (id) => `/skills/${id.split('/').map(encodeURIComponent).join('/')}`;
const toolList = (tools) => tools.map((x) => TOOL_NAMES[x] ?? x);
const iso = (ms) => (ms ? new Date(ms).toISOString() : null);

/** 渲染时去掉开头的 frontmatter（说明已经在上面显示了） */
function stripFrontmatter(text) {
  const m = /^---\r?\n[\s\S]*?\r?\n---[^\n]*\n?/.exec(text);
  return m ? text.slice(m[0].length) : text;
}

function ToolTags({ tools }) {
  return toolList(tools).map((n) => (
    <span key={n} className="badge skill-tag">
      {n}
    </span>
  ));
}

function SkillRow({ item, onOpen, onDelete, onShare, canDelete = item.deletable, gone = false }) {
  const { t } = useTranslation();
  const me = useMe();
  const sharer = item.shared_by ? memberName(me, item.shared_by) || item.shared_by : '';
  return (
    <li className={`skill-row${gone ? ' skill-gone' : ''}`}>
      <button type="button" className="skill-main" onClick={() => onOpen(item)}>
        <span className="skill-name">
          <b className="ellipsis">{item.name}</b>
          {item.ours && <span className="badge skill-tag brand">{t('skills.ours')}</span>}
          {item.source === 'team' && <span className="badge skill-tag brand">{t('team_assistant.team_dir_name')}</span>}
          {item.link && <span className="badge skill-tag">{t('skills.link')}</span>}
        </span>
        {item.description && <span className="skill-desc small muted">{item.description}</span>}
        <span className="skill-meta small muted">
          <ToolTags tools={item.tools} />
          {item.source === 'team' && sharer && <span>{t('team_assistant.shared_by', { who: sharer })}</span>}
          {item.source === 'system' && <span>{t('skills.system')}</span>}
          {item.source === 'project' && <span>{t('skills.project')}</span>}
          {item.source === 'plugin' && <span className="ellipsis">{t('skills.plugin', { name: item.plugin })}</span>}
          {item.mtime && (
            <span>
              · <Time value={iso(item.mtime)} only="relative" />
            </span>
          )}
        </span>
      </button>
      {onShare && (
        <Button variant="plain" icon={Share2} className="skill-del" aria-label={t('team_assistant.share_to_team')} title={t('team_assistant.share_to_team')} onClick={() => onShare(item)} />
      )}
      {canDelete ? (
        <Button variant="plain" icon={Trash2} className="skill-del" aria-label={t('skills.delete_named', { name: item.name })} title={t('skills.delete')} onClick={() => onDelete(item)} />
      ) : (
        <span className="small muted nowrap">{t('skills.readonly')}</span>
      )}
      <ChevronRight size={16} className="skill-chev" aria-hidden="true" />
    </li>
  );
}

function Detail({ item, query = '', onClose, onDelete }) {
  const { t } = useTranslation();
  const api = useApi();
  const [data, error] = useLoad(() => api.get(skillUrl(item.id) + query), [item.id]);
  const [raw, setRaw] = useState(false);
  const it = data?.item ?? item;
  return (
    <Drawer open onClose={onClose} title={it.name}>
      <div className="stack skill-detail">
        {it.description && <p className="skill-lead">{it.description}</p>}
        <div className="skill-stats small muted">
          <ToolTags tools={it.tools} />
          <span>
            {t('skills.files_n', { count: it.files })} · {formatBytes(it.bytes)}
            {it.mtime && (
              <>
                {' · '}
                <Time value={iso(it.mtime)} only="relative" />
              </>
            )}
          </span>
        </div>
        {it.source !== 'user' && (
          <p className="small muted">
            {it.source === 'team'
              ? t('team_assistant.team_skill_hint')
              : it.source === 'system'
                ? t('skills.system_hint')
                : it.source === 'project'
                  ? t('skills.project_hint')
                  : t('skills.plugin_hint', { name: it.plugin })}
          </p>
        )}
        <div>
          <p className="skill-label">{t('skills.location')}</p>
          <div className="skill-path">
            {it.link && <FolderSymlink size={14} aria-label={t('skills.link')} />}
            <code className="mono small ellipsis">{it.path}</code>
            <CopyButton text={it.path} label={false} />
          </div>
        </div>
        <ErrorNote error={error} />
        {!data && !error && <Skeleton height={160} />}
        {data && (
          <section className="skill-md">
            <div className="between">
              <p className="skill-label">SKILL.md</p>
              <button type="button" className="link-btn small" onClick={() => setRaw(!raw)}>
                {raw ? t('skills.rendered') : t('skills.raw')}
              </button>
            </div>
            {raw ? <pre className="log-box skill-raw">{data.body}</pre> : <Markdown text={stripFrontmatter(data.body)} />}
            {data.truncated && <p className="small muted">{t('skills.truncated')}</p>}
          </section>
        )}
        {data && (
          <More summary={t('skills.files_title', { count: it.files })}>
            <ul className="skill-files">
              {data.files.map(([p, n]) => (
                <li key={p}>
                  <span className="mono small ellipsis">{p}</span>
                  <span className="small muted nowrap">{formatBytes(n)}</span>
                </li>
              ))}
            </ul>
            {data.more_files && <p className="small muted">{t('skills.more_files')}</p>}
          </More>
        )}
      </div>
      {it.deletable && (
        <footer className="skill-foot">
          <span className="small muted grow">{t('skills.delete_effect', { tools: toolList(it.tools).join(t('skills.and')) })}</span>
          <Button variant="danger" icon={Trash2} onClick={() => onDelete(it)}>
            {t('skills.delete_this')}
          </Button>
        </footer>
      )}
    </Drawer>
  );
}

/** `bare`：放在对话页的弹窗里（不要卡片，标题由弹窗给）；`initialTool`：先按这个工具筛（会话用的那个）；
 *  `instance`：会话 id，另外列出它项目里的技能（只能看） */
export default function SkillsSection({ onChange, bare, initialTool, instance }) {
  const { t } = useTranslation();
  const api = useApi();
  const me = useMe();
  const toast = useToast();
  const confirm = useConfirm();
  const query = instance ? `?instance=${encodeURIComponent(instance)}` : '';
  const [data, error, reload, loading] = useLoad(() => api.get(`/skills${query}`), [query]);
  const [tool, setTool] = useState(initialTool ?? 'all');
  const [q, setQ] = useState('');
  const [open, setOpen] = useState(null);
  const [gone, setGone] = useState(() => new Set());
  // 列表刷新后，淡出中的那行已经不在了
  useEffect(() => setGone(new Set()), [data]);

  const items = data?.items ?? [];
  const team = items.filter((x) => x.source === 'team');
  const mine = items.filter((x) => x.source === 'user');
  const project = items.filter((x) => x.source === 'project');
  const builtin = items.filter((x) => x.source !== 'user' && x.source !== 'project' && x.source !== 'team');
  const canShare = !me.solo && (me?.role === 'admin' || me?.role === 'member');
  const canDeleteTeam = (it) => can(me, 'admin') || (it.shared_by && it.shared_by === me?.member?.id);
  const counts = useMemo(() => {
    const c = {};
    for (const x of [...team, ...mine, ...project]) for (const k of x.tools) c[k] = (c[k] ?? 0) + 1;
    return c;
  }, [data]);
  const tools = TOOL_ORDER.filter((k) => counts[k]);
  // 先按会话的工具筛：这个工具一个技能都没有时看全部
  const cur = tool === 'all' || counts[tool] ? tool : 'all';
  const needle = q.trim().toLowerCase();
  const pass = (x) => (cur === 'all' || x.tools.includes(cur)) && (!needle || x.name.toLowerCase().includes(needle) || x.description.toLowerCase().includes(needle));
  const shownTeam = team.filter(pass);
  const shown = mine.filter(pass);
  const shownProject = project.filter(pass);

  const changed = () => {
    reload();
    onChange?.();
  };

  const share = async (it) => {
    try {
      await api.post('/skills/share', { name: it.id });
      toast(t('team_assistant.shared_ok', { name: it.name }), 'success');
      changed();
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };

  const remove = async (it) => {
    if (it.source === 'team') {
      const ok = await confirm({
        title: t('skills.confirm_title', { name: it.name }),
        body: t('team_assistant.team_skill_hint'),
        confirm: t('skills.delete'),
        danger: true,
      });
      if (!ok) return;
      try {
        const dirName = it.id.split('/').slice(1).join('/') || it.name;
        await api.del(`/skills/team/${encodeURIComponent(dirName)}`);
        setOpen(null);
        toast(t('team_assistant.team_skill_deleted', { name: it.name }), 'ok');
        changed();
      } catch (e) {
        toast(errorText(t, e), 'error');
      }
      return;
    }
    const names = toolList(it.tools).join(t('skills.and'));
    const lines = [
      it.link ? t('skills.confirm_link', { path: it.path }) : t('skills.confirm_tools', { tools: names }),
      t('skills.confirm_reopen'),
      it.ours && t('skills.confirm_ours'),
      !it.link && t('skills.confirm_trash'),
    ].filter(Boolean);
    const ok = await confirm({
      title: t('skills.confirm_title', { name: it.name }),
      body: (
        <span className="skill-confirm">
          {lines.map((l) => (
            <span key={l}>{l}</span>
          ))}
        </span>
      ),
      confirm: t('skills.delete'),
      danger: true,
    });
    if (!ok) return;
    try {
      const r = await api.del(skillUrl(it.id));
      setOpen(null);
      setGone((s) => new Set(s).add(it.id));
      setTimeout(changed, 220);
      toast(t('skills.deleted', { name: it.name }), 'ok', {
        label: t('skills.undo'),
        onClick: async () => {
          try {
            await api.post('/skills/restore', { trash: r.trash });
            toast(t('skills.restored', { name: it.name }));
            changed();
          } catch (e) {
            toast(errorText(t, e), 'error');
          }
        },
      });
    } catch (e) {
      toast(errorText(t, e), 'error');
      changed();
    }
  };

  const refresh = <Button variant="plain" icon={RefreshCw} busy={loading && Boolean(data)} aria-label={t('action.refresh')} title={t('action.refresh')} onClick={reload} />;
  return (
    <Shell bare={bare} title={t('skills.title')} sub={t('skills.sub')} actions={refresh}>
      {error && (
        <div className="stack">
          <ErrorNote error={error} />
          <div>
            <Button variant="secondary" onClick={reload}>
              {t('skills.retry')}
            </Button>
          </div>
        </div>
      )}
      {!data && !error && <Skeleton height={120} />}
      {data && team.length === 0 && mine.length === 0 && project.length === 0 && (
        <Empty icon={Sparkles} title={t('skills.empty_title')}>
          <p className="muted small">{t('skills.empty_body')}</p>
        </Empty>
      )}
      {team.length + mine.length + project.length > 0 && (
        <div className="skill-tools">
          {tools.length > 1 && (
            <div className="skill-chips" role="group" aria-label={t('skills.filter')}>
              {[['all', t('skills.all'), team.length + mine.length + project.length], ...tools.map((k) => [k, TOOL_NAMES[k], counts[k]])].map(([k, label, n]) => (
                <button key={k} type="button" className="skill-chip" aria-pressed={cur === k} onClick={() => setTool(k)}>
                  {label}
                  <span className="skill-chip-n">{n}</span>
                </button>
              ))}
            </div>
          )}
          {team.length + mine.length + project.length > SEARCH_FROM && (
            <input type="search" className="skill-search" value={q} onChange={(e) => setQ(e.target.value)} placeholder={t('skills.search')} aria-label={t('skills.search')} />
          )}
        </div>
      )}
      {/* 团队共享技能（自动挂载到所有成员的新会话） */}
      {shownTeam.length > 0 && (
        <>
          <h4 className="skill-group skill-group-first">{t('team_assistant.team_skills_title', { count: shownTeam.length })}</h4>
          <ul className="skill-list">
            {shownTeam.map((it) => (
              <SkillRow key={it.id} item={it} onOpen={setOpen} onDelete={remove} canDelete={canDeleteTeam(it)} gone={gone.has(it.id)} />
            ))}
          </ul>
        </>
      )}
      {/* 会话项目里的放在前面：这段对话最相关的 */}
      {shownProject.length > 0 && (
        <>
          <h4 className={`skill-group${shownTeam.length === 0 ? ' skill-group-first' : ''}`}>{t('skills.project_title', { count: shownProject.length })}</h4>
          <ul className="skill-list">
            {shownProject.map((it) => (
              <SkillRow key={it.id} item={it} onOpen={setOpen} onDelete={remove} onShare={canShare ? share : null} />
            ))}
          </ul>
        </>
      )}
      {(shownTeam.length > 0 || shownProject.length > 0) && mine.length > 0 && <h4 className="skill-group">{t('skills.mine_title')}</h4>}
      {mine.length > 0 && (
        <ul className="skill-list">
          {shown.map((it) => (
            <SkillRow key={it.id} item={it} onOpen={setOpen} onDelete={remove} onShare={canShare ? share : null} gone={gone.has(it.id)} />
          ))}
          {shown.length === 0 && <li className="small muted skill-none">{t('skills.no_match')}</li>}
        </ul>
      )}
      {builtin.length > 0 && (
        <More summary={t('skills.builtin', { count: builtin.length })}>
          <ul className="skill-list">
            {builtin.map((it) => (
              <SkillRow key={it.id} item={it} onOpen={setOpen} onDelete={remove} />
            ))}
          </ul>
        </More>
      )}
      {open && <Detail item={open} query={query} onClose={() => setOpen(null)} onDelete={remove} />}
    </Shell>
  );
}

/** AI 助手页里是一张卡片；对话页的弹窗里不要卡片，说明放在列表上面 */
function Shell({ bare, title, sub, actions, children }) {
  if (!bare) {
    return (
      <Card id="skills" title={title} sub={sub} actions={actions}>
        {children}
      </Card>
    );
  }
  return (
    <>
      <div className="skill-bare-head">
        <p className="muted small grow">{sub}</p>
        {actions}
      </div>
      {children}
    </>
  );
}
