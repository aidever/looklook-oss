// 助理「记住的事」面板：极简亮色单页视图，统一展示约定（新增 / 编辑 / 删除）与记忆页（查看 / 遗忘）。
// 去掉多 Tab、预算进度条、待确认徽章、项目筛选。
import { touchUi, useLayer } from '../shared/layers.js';
import { Check, ChevronLeft, ChevronRight, Pencil, Plus, Trash2, X } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { deviceApi } from '../shared/api.js';
import { useAssistantDevice } from '../shared/assistantDevice.jsx';
import { errorText } from '../shared/i18n.js';
import { Button, Skeleton, useConfirm, useToast } from '../shared/ui.jsx';

const withSpace = (url, space) => (space === 'shared' ? `${url}${url.includes('?') ? '&' : '?'}space=shared` : url);
const bodySpace = (body, space) => (space === 'shared' ? { ...body, space: 'shared' } : body);

const DIRS = ['you', 'projects', 'notes'];
const SHARED_DIRS = ['projects', 'notes'];

/** 一页去掉开头 frontmatter (`---`) 后的正文行，去掉前后空行 */
function bodyLines(text) {
  const all = String(text || '').split('\n');
  let from = 0;
  if (all[0] === '---') {
    const end = all.indexOf('---', 1);
    if (end > 0) from = end + 1;
  }
  const out = all.slice(from);
  while (out.length && !out[0].trim()) out.shift();
  while (out.length && !out[out.length - 1].trim()) out.pop();
  return out;
}

function Line({ text }) {
  if (text.startsWith('## ') || text.startsWith('### ')) return <h5>{text.replace(/^#+ /, '')}</h5>;
  if (/^\s*[-*] /.test(text)) return <span className="li">{text.replace(/^\s*[-*] /, '')}</span>;
  if (!text.trim()) return <span className="gap" />;
  return text;
}

export default function MemoryTab({ active = true, space = 'personal', agreements: propAgreements, onAgreementsChange, onChange } = {}) {
  const { t } = useTranslation();
  const toast = useToast();
  const confirm = useConfirm();
  const { selected: dev } = useAssistantDevice();
  const shared = space === 'shared';

  const [memData, setMemData] = useState(null);
  const [localAgreements, setLocalAgreements] = useState(propAgreements ?? []);
  const [activePageId, setActivePageId] = useState(null);
  useLayer(active && touchUi && Boolean(activePageId), () => setActivePageId(null));

  useEffect(() => {
    if (Array.isArray(propAgreements)) setLocalAgreements(propAgreements);
  }, [propAgreements]);

  const loadMemory = useCallback(
    () =>
      deviceApi(dev)
        .get(withSpace('/assistant/memory', space))
        .then(
          (d) => {
            setMemData(d);
            onChange?.(d);
          },
          (e) => toast(errorText(t, e), 'error'),
        ),
    [dev, onChange, space, t, toast],
  );

  const loadAgreements = useCallback(() => {
    if (onAgreementsChange) {
      onAgreementsChange();
      return;
    }
    if (shared) return;
    deviceApi(dev)
      .get('/assistant')
      .then((d) => setLocalAgreements(d?.agreements ?? []), () => {});
  }, [dev, onAgreementsChange, shared]);

  useEffect(() => {
    setMemData(null);
    setActivePageId(null);
    loadMemory();
    if (!Array.isArray(propAgreements) && !shared) {
      deviceApi(dev)
        .get('/assistant')
        .then((d) => setLocalAgreements(d?.agreements ?? []), () => {});
    }
  }, [dev, loadMemory, propAgreements, shared]);

  const agreements = Array.isArray(propAgreements) ? propAgreements : localAgreements;

  const forgetPage = async (page) => {
    const ok = await confirm({
      title: t('asst.mem.forget_confirm_title', { name: page.name }),
      body: t('asst.mem.forget_confirm_body'),
      confirm: t('asst.mem.forget'),
      danger: true,
    });
    if (!ok) return;
    try {
      await deviceApi(dev).post('/assistant/memory/page/purge', bodySpace({ id: page.id }, space));
      toast(t('asst.mem.forgot'), 'success');
      if (activePageId === page.id) setActivePageId(null);
      loadMemory();
    } catch (e) {
      toast(errorText(t, e), 'error');
    }
  };

  if (activePageId) {
    return (
      <section className="mem mem-minimal">
        <PageDetail
          id={activePageId}
          space={space}
          onBack={() => setActivePageId(null)}
          onForget={(page) => forgetPage(page)}
        />
      </section>
    );
  }

  const pages = memData?.pages ?? [];
  const teamPage = shared ? pages.find((p) => p.id === 'team') : null;
  const dirs = shared ? SHARED_DIRS : DIRS;

  return (
    <section className="mem mem-minimal">
      {!shared && (
        <AgreementsCard
          space={space}
          agreements={agreements}
          onMutated={loadAgreements}
        />
      )}

      <div className="mem-card-box">
        <div className="mem-card-head">
          <h3 className="mem-card-title">{t('asst.mem.pages_title')}</h3>
          {memData && <span className="mem-card-count">{pages.length}</span>}
        </div>

        {!memData ? (
          <Skeleton height={64} />
        ) : pages.length === 0 ? (
          <p className="muted asst-small mem-empty">{t('asst.mem.empty')}</p>
        ) : (
          <div className="mem-groups">
            {teamPage && (
              <div className="mem-group">
                <h4 className="mem-group-label">{t('team_assistant.team_dir_name')}</h4>
                <ul className="mem-list">
                  <PageItem p={teamPage} onOpen={() => setActivePageId(teamPage.id)} onForget={() => forgetPage(teamPage)} />
                </ul>
              </div>
            )}
            {dirs.map((d) => {
              const list = pages.filter((p) => p.dir === d && p.id !== 'team');
              if (!list.length) return null;
              return (
                <div key={d} className="mem-group">
                  <h4 className="mem-group-label">{t(`asst.mem.dir_name.${d}`)}</h4>
                  <ul className="mem-list">
                    {list.map((p) => (
                      <PageItem key={p.id} p={p} onOpen={() => setActivePageId(p.id)} onForget={() => forgetPage(p)} />
                    ))}
                  </ul>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </section>
  );
}

/** 约定区：支持直接新增 / 编辑 / 删除 */
function AgreementsCard({ space, agreements, onMutated }) {
  const { t } = useTranslation();
  const toast = useToast();
  const { selected: dev } = useAssistantDevice();

  const [adding, setAdding] = useState(false);
  const [newText, setNewText] = useState('');
  const [newUntil, setNewUntil] = useState('');
  const [editingId, setEditingId] = useState(null);
  const [editText, setEditText] = useState('');
  const [editUntil, setEditUntil] = useState('');
  const [busy, setBusy] = useState(false);

  const submitAdd = async (e) => {
    e.preventDefault();
    const text = newText.trim();
    if (!text) return;
    setBusy(true);
    try {
      await deviceApi(dev).post(
        '/assistant/agreements/add',
        bodySpace({ text, until: newUntil.trim() || undefined }, space),
      );
      setNewText('');
      setNewUntil('');
      setAdding(false);
      toast(t('asst.mem.agree_added'), 'success');
      onMutated();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setBusy(false);
    }
  };

  const startEdit = (a) => {
    setAdding(false);
    setEditingId(a.id);
    setEditText(a.text ?? '');
    setEditUntil(a.until ?? '');
  };

  const submitEdit = async (e) => {
    e.preventDefault();
    const text = editText.trim();
    if (!text || !editingId) return;
    setBusy(true);
    try {
      await deviceApi(dev).put(
        '/assistant/agreements/update',
        bodySpace({ id: editingId, text, until: editUntil.trim() || undefined }, space),
      );
      setEditingId(null);
      toast(t('asst.mem.agree_saved'), 'success');
      onMutated();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setBusy(false);
    }
  };

  const remove = async (id) => {
    setBusy(true);
    try {
      await deviceApi(dev).post('/assistant/agreements/remove', bodySpace({ id }, space));
      if (editingId === id) setEditingId(null);
      toast(t('asst.mem.agree_removed'), 'success');
      onMutated();
    } catch (err) {
      toast(errorText(t, err), 'error');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mem-card-box">
      <div className="mem-card-head">
        <h3 className="mem-card-title">{t('asst.mem.agree_title')}</h3>
        <span className="mem-card-count">{agreements.length}</span>
        {!adding && (
          <button
            type="button"
            className="btn btn-plain btn-sm mem-add-btn"
            onClick={() => {
              setEditingId(null);
              setAdding(true);
            }}
          >
            <Plus size={14} aria-hidden="true" />
            {t('asst.mem.agree_add')}
          </button>
        )}
      </div>

      {adding && (
        <form className="mem-agree-form" onSubmit={submitAdd}>
          <input
            type="text"
            value={newText}
            onChange={(e) => setNewText(e.target.value)}
            maxLength={300}
            placeholder={t('asst.mem.agree_placeholder')}
            autoFocus
            disabled={busy}
          />
          <input
            type="text"
            value={newUntil}
            onChange={(e) => setNewUntil(e.target.value)}
            maxLength={80}
            placeholder={t('asst.mem.agree_until_placeholder')}
            disabled={busy}
          />
          <div className="mem-agree-form-acts">
            <Button type="submit" className="btn-sm" busy={busy} disabled={!newText.trim()}>
              {t('action.save')}
            </Button>
            <Button
              type="button"
              variant="plain"
              className="btn-sm"
              disabled={busy}
              onClick={() => {
                setAdding(false);
                setNewText('');
                setNewUntil('');
              }}
            >
              {t('action.cancel')}
            </Button>
          </div>
        </form>
      )}

      {agreements.length === 0 ? (
        !adding && <p className="muted asst-small mem-empty">{t('asst.agreements_empty')}</p>
      ) : (
        <ul className="mem-agree-list">
          {agreements.map((a) =>
            editingId === a.id ? (
              <li key={a.id} className="mem-agree-item mem-agree-editing">
                <form className="mem-agree-form" onSubmit={submitEdit}>
                  <input
                    type="text"
                    value={editText}
                    onChange={(e) => setEditText(e.target.value)}
                    maxLength={300}
                    placeholder={t('asst.mem.agree_placeholder')}
                    autoFocus
                    disabled={busy}
                  />
                  <input
                    type="text"
                    value={editUntil}
                    onChange={(e) => setEditUntil(e.target.value)}
                    maxLength={80}
                    placeholder={t('asst.mem.agree_until_placeholder')}
                    disabled={busy}
                  />
                  <div className="mem-agree-form-acts">
                    <Button type="submit" className="btn-sm" busy={busy} disabled={!editText.trim()}>
                      <Check size={13} aria-hidden="true" />
                      {t('action.save')}
                    </Button>
                    <Button type="button" variant="plain" className="btn-sm" disabled={busy} onClick={() => setEditingId(null)}>
                      {t('action.cancel')}
                    </Button>
                  </div>
                </form>
              </li>
            ) : (
              <li key={a.id} className="mem-agree-item">
                <div className="mem-agree-body">
                  <span className="mem-agree-text">{a.text}</span>
                  {a.until && <span className="mem-agree-until">{t('asst.until', { until: a.until })}</span>}
                </div>
                <div className="mem-agree-acts">
                  <button
                    type="button"
                    className="btn btn-plain btn-icon btn-sm"
                    disabled={busy}
                    onClick={() => startEdit(a)}
                    aria-label={t('asst.mem.agree_edit')}
                    title={t('asst.mem.agree_edit')}
                  >
                    <Pencil size={13} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="btn btn-plain btn-icon btn-sm mem-icon-danger"
                    disabled={busy}
                    onClick={() => remove(a.id)}
                    aria-label={t('asst.mem.agree_delete')}
                    title={t('asst.mem.agree_delete')}
                  >
                    <X size={14} aria-hidden="true" />
                  </button>
                </div>
              </li>
            ),
          )}
        </ul>
      )}
    </div>
  );
}

/** 单条记忆页行：点击查看详情，右侧可快速遗忘 */
function PageItem({ p, onOpen, onForget }) {
  const { t } = useTranslation();
  return (
    <li className="mem-page-row">
      <button type="button" className="mem-pg" onClick={onOpen}>
        <span className="mem-pg-main">
          <span className="mem-pg-name">{p.name}</span>
          {p.description && <span className="mem-pg-desc">{p.description}</span>}
        </span>
        <ChevronRight size={14} aria-hidden="true" />
      </button>
      <button
        type="button"
        className="btn btn-plain btn-icon btn-sm mem-icon-danger mem-page-forget"
        onClick={onForget}
        aria-label={t('asst.mem.forget')}
        title={t('asst.mem.forget')}
      >
        <Trash2 size={13} aria-hidden="true" />
      </button>
    </li>
  );
}

/** 记忆页详情：只读查看 + 遗忘 */
function PageDetail({ id, space, onBack, onForget }) {
  const { t } = useTranslation();
  const toast = useToast();
  const { selected: dev } = useAssistantDevice();
  const [detail, setDetail] = useState(null);

  useEffect(() => {
    let live = true;
    deviceApi(dev)
      .get(withSpace(`/assistant/memory/page?id=${encodeURIComponent(id)}`, space))
      .then(
        (r) => live && setDetail(r),
        (e) => {
          if (live) toast(errorText(t, e), 'error');
        },
      );
    return () => {
      live = false;
    };
  }, [dev, id, space, t, toast]);

  const page = detail?.page;
  const title = page?.name || id.split('/').slice(1).join('/') || id;
  const lines = page ? bodyLines(page.text) : [];

  return (
    <div className="mem-card-box mem-detail-box">
      <div className="mem-ph">
        <button type="button" className="btn btn-plain btn-icon" onClick={onBack} aria-label={t('asst.mem.back')} title={t('asst.mem.back')}>
          <ChevronLeft size={18} aria-hidden="true" />
        </button>
        <h3>{title}</h3>
        {page && (
          <Button variant="plain" className="btn-sm mem-danger" onClick={() => onForget(page)}>
            <Trash2 size={13} aria-hidden="true" />
            {t('asst.mem.forget')}
          </Button>
        )}
      </div>

      {!detail ? (
        <Skeleton height={80} />
      ) : !page ? (
        <p className="muted asst-small">{t('asst.mem.page_gone')}</p>
      ) : (
        <>
          {page.description && <p className="mem-desc">{page.description}</p>}
          <div className="mem-doc mem-doc-clean">
            {lines.length === 0 ? (
              <p className="muted asst-small">{t('asst.mem.empty')}</p>
            ) : (
              lines.map((line, idx) => (
                <div key={idx} className="mem-ln mem-ln-clean">
                  <Line text={line} />
                </div>
              ))
            )}
          </div>
        </>
      )}
    </div>
  );
}
