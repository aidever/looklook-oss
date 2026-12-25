// 分享会话（团队沟通 + 公开实时围观 + 离线导出）：
// 1. 在线链接（默认 Tab）：
//    - 统一由目标电脑解析对外可达基址（公网 HTTPS > 公网直连 > 自定义直连 > 共享接入地址 > 局域网），绝不输出 127.0.0.1 或个人平台中转域名；
//    - 团队成员直达链接（<origin>/chat/<id>）及飞书免登链接；
//    - 公开只读“实时围观”链接（<origin>/s/chat/<token>），免登录、实时同步最新进度、支持有效期与随时撤销。
// 2. 离线导出（次级 Tab）：整段或挑几条，导出独立只读 HTML、复制 Markdown 或移动端系统分享。
import {
  ChevronDown,
  ChevronUp,
  ClipboardCopy,
  Copy,
  Download,
  ExternalLink,
  Eye,
  Link2,
  LoaderCircle,
  Share2,
  Trash2,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceApi } from '../shared/api.js';
import { copyText } from '../shared/chatCopy.js';
import { replyText, shareHtml, shareMarkdown, shareName, turnsOf } from '../shared/chatShare.js';
import { errorText } from '../shared/i18n.js';
import { createMarked } from '../shared/markdown.js';
import { buildShareUrl } from '../shared/shareOrigin.js';
import ShareOriginPicker, { useShareOrigins } from '../shared/ShareOriginPicker.jsx';
import { formatTime } from '../shared/time.js';
import { Modal, useToast } from '../shared/ui.jsx';

import { ExportPreview, useExportItems } from './ChatCopy.jsx';

let libs = null;
const loadLibs = () => {
  libs ??= Promise.all([import('marked'), import('dompurify')]).then(([m, d]) => ({ marked: createMarked(m.Marked), purify: d.default }));
  return libs;
};

/** 折起来时显示几行；超过就给“展开” */
const CLAMP = 3;
const isLong = (s) => s.split('\n').length > CLAMP || s.length > 180;

function Turn({ turn, n, on, open, onPick, onOpen }) {
  const { t } = useTranslation();
  const me = turn.user?.text.trim() ?? '';
  const ai = replyText(turn).replace(/^\s*```.*$\n?/gm, '').trim();
  const long = isLong(me) || isLong(ai);
  return (
    <li className="share-turn" data-on={on ? '' : undefined} data-open={open ? '' : undefined}>
      <button type="button" className="share-turn-main" onClick={(e) => onPick(e.shiftKey)} aria-pressed={on}>
        <span className="share-check" aria-hidden="true" />
        <span className="share-turn-body">
          <span className="share-turn-head">
            <b>#{n}</b>
            <span>{t('share.meta', { chars: turn.chars.toLocaleString(), count: turn.steps })}</span>
          </span>
          {turn.user && (
            <span className="share-me">
              {me || (turn.user.images ? t('chat.images', { n: turn.user.images }) : '')}
            </span>
          )}
          {ai ? <span className="share-ai">{ai}</span> : turn.steps > 0 && <span className="share-ai share-ai-none">{t('share.only_steps', { count: turn.steps })}</span>}
        </span>
      </button>
      {long && (
        <button type="button" className="share-more" onClick={onOpen} aria-expanded={open}>
          {open ? <ChevronUp size={14} aria-hidden="true" /> : <ChevronDown size={14} aria-hidden="true" />}
          {t(open ? 'share.collapse' : 'share.expand')}
        </button>
      )}
    </li>
  );
}

// 换设备或会话后必须重新选择是否公开译文。
export default function ShareDialog(props) {
  return <SessionShare key={JSON.stringify([props.device, props.id])} {...props} />;
}

function SessionShare({ id, device = null, items, more, loadAll, title, agent, onClose }) {
  const { t, i18n } = useTranslation();
  const toast = useToast();
  const client = useMemo(() => deviceApi(device), [device]);
  const originState = useShareOrigins(device);

  const [tab, setTab] = useState(id ? 'link' : 'export');

  // ---- 在线实时围观链接状态 ----
  const [liveMode, setLiveMode] = useState('original');
  const [preview, setPreview] = useState(null);
  const [revision, setRevision] = useState(0);
  const [liveTools, setLiveTools] = useState(true);
  const [ttlHours, setTtlHours] = useState(168); // 默认 7 天
  const [liveShares, setLiveShares] = useState([]);
  const [liveLoading, setLiveLoading] = useState(false);
  const [creatingLive, setCreatingLive] = useState(false);
  const [latestLiveUrl, setLatestLiveUrl] = useState('');

  // 服务端按链接规则预览，不使用可能含旧译文或本地文本匹配的聊天视图。
  const request = useMemo(() => tab === 'link' && id ? {
    query: new URLSearchParams({ instance_id: id, display_mode: liveMode, include_tools: String(liveTools) }),
    revision,
  } : null, [tab, id, liveMode, liveTools, revision]);
  useEffect(() => {
    if (!request) return;
    let active = true;
    client.get(`/chat/shares/preview?${request.query}`).then(data => {
      if (!active) return;
      const valid = data?.display_mode === liveMode && Array.isArray(data.items) && (liveMode === 'original' || data.user_lang);
      setPreview({ request, data: valid ? data : null });
    }).catch(() => {
      if (active) setPreview({ request, data: null });
    });
    return () => { active = false; };
  }, [client, request, liveMode]);
  const current = preview?.request === request ? preview.data : undefined;
  const canCreate = !!originState.origin && !creatingLive && (liveMode === 'original' || !!current);
  const refreshPreview = () => setRevision(n => n + 1);

  const loadLiveShares = useCallback(async () => {
    if (!id) return;
    setLiveLoading(true);
    try {
      const r = await client.get(`/chat/shares?instance_id=${encodeURIComponent(id)}`);
      setLiveShares(Array.isArray(r?.items) ? r.items : []);
    } catch {
      // 权限不足或旧版客户端不支持时静默忽略
    } finally {
      setLiveLoading(false);
    }
  }, [client, id]);

  useEffect(() => {
    if (tab === 'link' && id) {
      loadLiveShares();
    }
  }, [tab, id, loadLiveShares]);

  const name = title || t('share.untitled');
  const teamDirectUrl = originState.origin && id ? buildShareUrl(originState.origin, `/chat/${encodeURIComponent(id)}`) : '';
  const feishuDirectUrl =
    originState.origin && id && originState.feishuEnabled
      ? buildShareUrl(originState.origin, `/__looklook/feishu/login?next=${encodeURIComponent(`/chat/${id}`)}`)
      : '';

  const copyLink = async (url, okMsg) => {
    if (!url) return;
    if (await copyText(url)) toast(okMsg || t('action.copied'));
    else window.prompt('', url);
  };

  const createLiveShare = async () => {
    if (!id || !canCreate) return;
    setCreatingLive(true);
    try {
      const r = await client.post('/chat/shares', {
        instance_id: id,
        title: name,
        agent: agent || '',
        include_tools: liveTools,
        display_mode: liveMode,
        expected_user_lang: liveMode === 'original' ? undefined : current.user_lang,
        ttl_hours: ttlHours > 0 ? ttlHours : null,
      });
      const url = buildShareUrl(originState.origin, r.path || `/s/chat/${r.share?.token}`);
      setLatestLiveUrl(url);
      setLiveMode('original');
      await loadLiveShares();
      if (await copyText(url)) toast(t('share.live_created_copied'));
    } catch (e) {
      if (e?.params?.field === 'expected_user_lang') {
        refreshPreview();
        toast(t('share.live_lang_changed'), 'error');
      } else toast(errorText(t, e), 'error');
    } finally {
      setCreatingLive(false);
    }
  };

  const revokeLiveShare = async (token) => {
    try {
      await client.del(`/chat/shares/${encodeURIComponent(token)}`);
      await loadLiveShares();
      toast(t('share.live_revoked'));
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };

  // ---- 离线导出状态 ----
  const { output, selector } = useExportItems(items);
  const turns = useMemo(() => turnsOf(output), [output]);
  const [mode, setMode] = useState('all');
  const [picked, setPicked] = useState(() => new Set());
  const [opened, setOpened] = useState(() => new Set());
  const [tools, setTools] = useState(true);
  const [busy, setBusy] = useState(null);
  const last = useRef(null);
  const chosen = mode === 'all' ? turns : turns.filter((x) => picked.has(x.key));

  const pick = (i, range) => {
    const key = turns[i].key;
    const from = last.current;
    setPicked((s) => {
      const n = new Set(s);
      if (range && from != null) {
        const want = !n.has(key);
        const [a, b] = [Math.min(from, i), Math.max(from, i)];
        for (let j = a; j <= b; j++) want ? n.add(turns[j].key) : n.delete(turns[j].key);
      } else if (n.has(key)) n.delete(key);
      else n.add(key);
      return n;
    });
    last.current = i;
  };
  const toggleOpen = (key) =>
    setOpened((s) => {
      const n = new Set(s);
      n.has(key) ? n.delete(key) : n.add(key);
      return n;
    });

  const mdText = () => shareMarkdown(chosen, { user: t('chat.export_me'), agent, title: name, tools, images: (n) => `[${t('chat.images', { n })}]` });
  const htmlText = async () => {
    const { marked, purify } = await loadLibs();
    const md = (s) => purify.sanitize(marked.parse(s, { async: false }), { FORBID_TAGS: ['style', 'form', 'input', 'button'], FORBID_ATTR: ['style'] });
    return shareHtml(chosen, {
      md,
      tools,
      lang: i18n.language,
      labels: {
        title: name,
        user: t('chat.export_me'),
        agent,
        readonly: t('share.page_readonly'),
        exported: (when) => t('share.page_exported', { when }),
        steps: (count) => t('share.page_steps', { count }),
        images: (n) => t('chat.images', { n }),
        more: (count) => t('share.page_more', { count }),
      },
    });
  };
  const run = async (what, fn) => {
    setBusy(what);
    try {
      await fn();
    } catch (e) {
      if (e?.name !== 'AbortError') toast(errorText(t, e), 'error');
    } finally {
      setBusy(null);
    }
  };
  const save = (text, type, ext) => {
    const url = URL.createObjectURL(new Blob([text], { type }));
    const a = document.createElement('a');
    a.href = url;
    a.download = shareName(name, ext);
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };
  const download = () => run('html', async () => save(await htmlText(), 'text/html;charset=utf-8', 'html'));
  const copyMd = () =>
    run('md', async () => {
      const text = mdText();
      if (await copyText(text)) toast(t('share.copied', { count: chosen.length }));
      else window.prompt('', text);
    });
  const canShare = typeof navigator !== 'undefined' && typeof navigator.canShare === 'function' && navigator.canShare({ files: [new File(['x'], 'x.html', { type: 'text/html' })] });
  const shareFile = () =>
    run('share', async () => {
      const file = new File([await htmlText()], shareName(name, 'html'), { type: 'text/html' });
      await navigator.share({ files: [file], title: name });
    });
  const none = chosen.length === 0;

  return (
    <Modal open onClose={onClose} title={t('share.title')} wide className="share-modal">
      {id && (
        <div className="share-seg" role="tablist" style={{ marginBottom: 14 }}>
          <button type="button" role="tab" aria-selected={tab === 'link'} onClick={() => setTab('link')}>
            {t('share.tab_link')}
          </button>
          <button type="button" role="tab" aria-selected={tab === 'export'} onClick={() => setTab('export')}>
            {t('share.tab_export')}
          </button>
        </div>
      )}

      {tab === 'link' && id && (
        <div className="stack">
          <ShareOriginPicker state={originState} onCloseModal={onClose} />

          {/* 团队成员直达 */}
          <div className="share-section">
            <div className="share-section-head">
              <strong className="small">{t('share.team_direct_title')}</strong>
              <span className="small muted">{t('share.team_direct_desc')}</span>
            </div>
            {teamDirectUrl && (
              <div className="docs-share-row">
                <span className="docs-share-url" title={teamDirectUrl}>
                  {teamDirectUrl}
                </span>
                <button type="button" className="btn btn-sm" onClick={() => copyLink(teamDirectUrl, t('share.team_direct_copied'))}>
                  <Link2 size={13} aria-hidden="true" />
                  {t('share.copy_link')}
                </button>
              </div>
            )}
            {feishuDirectUrl && (
              <div className="inline" style={{ marginTop: 6 }}>
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => copyLink(feishuDirectUrl, t('share.feishu_copied'))}>
                  <Copy size={13} aria-hidden="true" />
                  {t('share.copy_feishu_link')}
                </button>
              </div>
            )}
          </div>

          {/* 公开只读“实时围观” */}
          <div className="share-section">
            <div className="share-section-head">
              <strong className="small">{t('share.live_public_title')}</strong>
              <span className="small muted">{t('share.live_public_desc')}</span>
            </div>

            <div className="share-live-opts">
              <label className="inline small" style={{ gap: 6 }}>
                {t('share.live_mode')}
                <select className="input share-ttl-select" value={liveMode} disabled={creatingLive} onChange={e => setLiveMode(e.target.value)}>
                  {['original', 'translated', 'bilingual'].map(m => <option key={m} value={m}>{t(`translator.mode_${m}`)}</option>)}
                </select>
              </label>
              <label className="share-opt small" style={{ margin: 0 }}>
                <input type="checkbox" disabled={creatingLive} checked={liveTools} onChange={(e) => setLiveTools(e.target.checked)} />
                {t('share.live_include_tools')}
              </label>
              <label className="inline small" style={{ gap: 6 }}>
                <span className="muted">{t('share.live_ttl')}</span>
                <select className="input share-ttl-select" disabled={creatingLive} value={ttlHours} onChange={(e) => setTtlHours(Number(e.target.value))}>
                  <option value={24}>{t('share.ttl_24h')}</option>
                  <option value={168}>{t('share.ttl_7d')}</option>
                  <option value={0}>{t('share.ttl_forever')}</option>
                </select>
              </label>
            </div>

            <p className="small" role="status">
              {t(liveMode === 'original' ? 'share.live_original_hint' : 'share.live_cache_hint')}
            </p>
            <div className="small" aria-busy={current === undefined}>
              <div className="inline" style={{ justifyContent: 'space-between' }}>
                <strong>{t('share.live_preview')}{current?.user_lang && ` · ${current.user_lang}`}</strong>
                <button type="button" className="btn btn-plain btn-sm" disabled={current === undefined || creatingLive} onClick={refreshPreview}>
                  {current === undefined && <LoaderCircle size={13} className="spin" aria-hidden="true" />}
                  {t('action.refresh')}
                </button>
              </div>
              {current === null && <p role="alert">{t('share.live_preview_failed')}</p>}
              {current && (
                <div key={revision + liveMode} style={{ maxHeight: '24vh', overflow: 'auto', overflowWrap: 'anywhere', whiteSpace: 'pre-wrap' }}>
                  {current.items.length === 0 && <span className="muted">{t('share.live_preview_empty')}</span>}
                  {current.items.map(item => (
                    <p key={item.key} style={{ margin: '6px 0' }}>
                      <b>{item.kind === 'user' ? t('chat.export_me') : agent || 'AI'}</b>{'\n'}{item.text}
                      {item.images > 0 && <span className="muted"> {t('chat.images', { n: item.images })}</span>}
                    </p>
                  ))}
                </div>
              )}
            </div>
            <div className="inline" style={{ marginTop: 10 }}>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={!canCreate}
                onClick={createLiveShare}
              >
                {creatingLive ? <LoaderCircle size={14} className="spin" aria-hidden="true" /> : <Eye size={14} aria-hidden="true" />}
                {t('share.live_create')}
              </button>
              {latestLiveUrl && (
                <a className="btn btn-ghost btn-sm" href={latestLiveUrl} target="_blank" rel="noopener noreferrer">
                  <ExternalLink size={14} aria-hidden="true" />
                  {t('action.open')}
                </a>
              )}
            </div>

            {liveLoading && liveShares.length === 0 ? (
              <p className="small muted" style={{ marginTop: 8 }}>
                {t('share.origin_loading')}
              </p>
            ) : (
              liveShares.length > 0 && (
                <div className="stack" style={{ marginTop: 10 }}>
                  <strong className="small">{t('share.live_active', { count: liveShares.length })}</strong>
                  {liveShares.map((s) => {
                    const url = originState.origin ? buildShareUrl(originState.origin, `/s/chat/${s.token}`) : `/s/chat/${s.token}`;
                    return (
                      <div key={s.token} className="docs-share-row">
                        <div className="grow" style={{ minWidth: 0 }}>
                          <div className="docs-share-url" title={url}>
                            {url}
                          </div>
                          <div className="small muted" style={{ fontSize: 11 }}>
                            {t(`translator.mode_${s.display_mode || 'original'}`)}{s.user_lang && ` (${s.user_lang})`}
                            {' · '}
                            {s.include_tools ? t('share.live_badge_tools') : t('share.live_badge_clean')}
                            {' · '}
                            {s.expires_at ? t('share.live_expires', { time: formatTime(s.expires_at) }) : t('share.ttl_forever')}
                          </div>
                        </div>
                        <button type="button" className="btn btn-plain btn-sm" onClick={() => copyLink(url)} title={t('share.copy_link')}>
                          <Copy size={13} aria-hidden="true" />
                        </button>
                        {originState.origin && (
                          <a className="btn btn-plain btn-sm" href={url} target="_blank" rel="noopener noreferrer" title={t('action.open')}>
                            <ExternalLink size={13} aria-hidden="true" />
                          </a>
                        )}
                        <button type="button" className="btn btn-plain btn-sm" onClick={() => revokeLiveShare(s.token)} title={t('share.live_revoke')}>
                          <Trash2 size={13} aria-hidden="true" />
                        </button>
                      </div>
                    );
                  })}
                </div>
              )
            )}
          </div>
        </div>
      )}

      {tab === 'export' && (
        <>
          <p className="muted small share-intro">{t('share.intro')}</p>
          <div>{selector}</div>
          <div className="share-seg" role="tablist">
            <button type="button" role="tab" aria-selected={mode === 'all'} onClick={() => setMode('all')}>
              {t('share.mode_all', { count: turns.length })}
            </button>
            <button type="button" role="tab" aria-selected={mode === 'pick'} onClick={() => setMode('pick')}>
              {t('share.mode_pick')}
            </button>
          </div>
          {more && (
            <p className="share-older small">
              {t('share.older')}{' '}
              <button type="button" className="btn btn-plain btn-sm" disabled={busy === 'older'} onClick={() => run('older', loadAll)}>
                {busy === 'older' && <LoaderCircle size={13} className="spin" aria-hidden="true" />}
                {t('share.load_older')}
              </button>
            </p>
          )}
          {mode === 'pick' && (
            <>
              <div className="share-pickbar small">
                <span className="grow">{t('share.picked', { count: picked.size, total: turns.length })}</span>
                <button type="button" className="btn btn-plain btn-sm" onClick={() => setPicked(new Set(turns.map((x) => x.key)))}>
                  {t('share.all')}
                </button>
                <button type="button" className="btn btn-plain btn-sm" onClick={() => setPicked(new Set())} disabled={!picked.size}>
                  {t('share.none')}
                </button>
              </div>
              <ol className="share-turns">
                {turns.map((turn, i) => (
                  <Turn
                    key={turn.key}
                    turn={turn}
                    n={i + 1}
                    on={picked.has(turn.key)}
                    open={opened.has(turn.key)}
                    onPick={(range) => pick(i, range)}
                    onOpen={() => toggleOpen(turn.key)}
                  />
                ))}
              </ol>
              <p className="chat-note share-tip">{t('share.range_tip')}</p>
            </>
          )}
          <label className="share-opt small">
            <input type="checkbox" checked={tools} onChange={(e) => setTools(e.target.checked)} />
            {t('share.with_steps')}
          </label>
          <div hidden={none}><ExportPreview render={mdText} /></div>
          <div className="modal-actions share-acts">
            {canShare && (
              <button type="button" className="btn" onClick={shareFile} disabled={none || !!busy}>
                {busy === 'share' ? <LoaderCircle size={15} className="spin" aria-hidden="true" /> : <Share2 size={15} aria-hidden="true" />}
                {t('share.system')}
              </button>
            )}
            <button type="button" className="btn" onClick={copyMd} disabled={none || !!busy}>
              <ClipboardCopy size={15} aria-hidden="true" />
              {t('share.copy_md')}
            </button>
            <button type="button" className="btn btn-primary" onClick={download} disabled={none || !!busy}>
              {busy === 'html' ? <LoaderCircle size={15} className="spin" aria-hidden="true" /> : <Download size={15} aria-hidden="true" />}
              {t('share.download_html', { count: chosen.length })}
            </button>
          </div>
        </>
      )}
    </Modal>
  );
}
