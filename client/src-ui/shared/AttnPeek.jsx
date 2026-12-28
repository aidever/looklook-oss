// 会话在等你的那件事（提问、选择框、计划、额度用完；工具审批不在这里：全权执行，不叫人批），就地处理：任务看板的展开、助理页的活动面板和对话上方的提醒条共用。
// 数据是会话简报里的 attn（chat/mod.rs brief），操作走对话界面的接口（按终端自动发给它所在的电脑）。
import { Check } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';

import { api } from './api.js';
import { limitAt } from './board.js';
import { errorText } from './i18n.js';
import { Button, Spinner, useToast } from './ui.jsx';
import { useSubmitLock } from './submitLock.js';
import { useSessionTranslator, useLocalizedText } from './translator.js';

function OptionText({ tr, text }) {
  return useLocalizedText(tr, text, 'questions', 'question option', true);
}

// 额度菜单里“等重置后自动继续”（Claude Code 的原文，同客户端 screen.rs 的 LIMIT_AUTO）
const LIMIT_AUTO = 'Wait here, then continue automatically';

/**
 * `id`：会话；`attn`：它在等的事；`agent`：显示名（Claude / Codex）；`launch`：claude / codex / agy；`limit`：额度状态；
 * `open`：打开会话的按钮（放在操作那一行最后）；`compact`：窄的地方（助理页右栏、提醒条）用小一号的
 */
export default function AttnPeek({ id, attn: a, agent, launch, limit, open = null, compact = false, className = '', checking = false, canSend }) {
  const { t } = useTranslation();
  const toast = useToast();
  const tr = useSessionTranslator(id, launch === 'claude', true);
  const detail = useLocalizedText(tr, a.detail, a.kind === 'question' ? 'questions' : 'plan', 'pending request');
  const title = useLocalizedText(tr, a.title, 'questions', 'dialog title');
  const [other, setOther] = useState('');
  // 点一下就锁住，直到这件事换了（列表几秒才取一次，请求早就回来了，这段时间不锁着会被连点、看着也像没点上）。
  // 已经在别处处理过了（CHAT_STALE）也当送到：等下一次刷新自然消失
  const lock = useSubmitLock(`${id}|${a.kind ?? ''}|${a.pending_id ?? ''}|${a.title ?? ''}|${a.detail ?? ''}|${(a.options ?? []).join('|')}`);
  const busy = lock.what ?? '';
  // 答完马上告诉页面去刷新（助理页几秒才取一次，不刷的话卡片一直挂着，看着像没送到）
  const answered = () => window.dispatchEvent(new CustomEvent('ll:attn-answered', { detail: { id } }));
  const run = (key, fn) =>
    lock
      .run(key, fn)
      .then(answered, (e) => toast(errorText(t, e), 'error'));
  const reply = (text, custom = false) => {
    if (checking) return;
    const question = a.question ?? a.detail;
    return run(`a:${text}`, () => api.post(`/instances/${id}/chat/permission`, {
      id: a.pending_id, decision: 'answer', answers: { [question]: text },
      ...(launch === 'claude' && { answer_labels: { [question]: custom ? [] : [text] } }),
    }, { canSend }));
  };
  const choose = (index) => run(`d${index}`, () => api.post(`/instances/${id}/chat/dialog`, { index, title: a.title ?? '', label: a.options[index] }));

  let body = null;
  let actions = open;
  if (a.kind === 'question') {
    body = (
      <>
        <p className="bd-peek-lead">{detail}</p>
        {a.options?.length > 0 && (
          <div className="bd-options">
            {a.options.map((o) => (
              <button key={o} type="button" className="bd-option" disabled={checking || Boolean(busy)} aria-busy={busy === `a:${o}` || undefined} onClick={() => reply(o)}>
                {busy === `a:${o}` && <Spinner size={14} />}
                <OptionText tr={tr} text={o} />
              </button>
            ))}
          </div>
        )}
        {a.options?.length > 0 && (
          <form
            className="bd-other"
            onSubmit={(e) => {
              e.preventDefault();
              if (!busy && other.trim()) reply(other.trim(), true);
            }}
          >
            <input value={other} onChange={(e) => setOther(e.target.value)} placeholder={t('board.other')} aria-label={t('board.other')} />
            <Button variant="ghost" type="submit" busy={busy === `a:${other.trim()}`} disabled={checking || !other.trim() || Boolean(busy)}>
              {t('board.send')}
            </Button>
          </form>
        )}
      </>
    );
  } else if (a.kind === 'limit') {
    const auto = (a.options ?? []).findIndex((o) => o.startsWith(LIMIT_AUTO));
    body = <p className="bd-peek-lead">{limitAt(limit) ? t('board.limit_waiting', { at: limitAt(limit) }) : t('board.limit_body')}</p>;
    actions = (
      <>
        {auto >= 0 && (
          <Button busy={busy === `d${auto}`} disabled={Boolean(busy)} onClick={() => choose(auto)}>
            {t('board.limit_wait')}
          </Button>
        )}
        {open}
      </>
    );
  } else if (a.kind === 'dialog') {
    const opts = a.options ?? [];
    body = (
      <>
        <p className="bd-peek-lead">{title || t('board.dialog_unknown')}</p>
        {opts.length > 0 && opts.length <= 4 && (
          <div className="bd-options">
            {opts.map((o, n) => (
              <button key={o} type="button" className="bd-option" disabled={Boolean(busy)} aria-busy={busy === `d${n}` || undefined} onClick={() => choose(n)}>
                {busy === `d${n}` && <Spinner size={14} />}
                <OptionText tr={tr} text={o} />
              </button>
            ))}
          </div>
        )}
      </>
    );
  } else {
    body = <p className="bd-peek-lead">{a.detail ? t('board.plan', { p: detail }) : t('board.dialog_unknown')}</p>;
  }
  return (
    <div className={`bd-peek ${compact ? 'bd-peek-compact' : ''} ${className}`} aria-busy={Boolean(busy) || undefined}>
      {body}
      <div className="bd-actions">
        {actions}
        {lock.sent && (
          <span className="bd-sent" role="status">
            <Check size={14} aria-hidden="true" /> {t('board.sent')}
          </span>
        )}
      </div>
    </div>
  );
}
