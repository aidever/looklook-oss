// 输入框的 @ 文件、/ 命令和技能（Claude Code）、$ 技能（Codex）提示，给还没有会话的草稿页用（Draft.jsx）。
// 和对话页输入框（ChatView.jsx 的 Composer）同样的写法、同样的样子；区别是按要开的工具和项目目录取
// （/draft/commands、/draft/mentions），不是按会话。
import { FileText, Folder, Sparkles, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';

import { useCommands } from './useCommands.js';
import { assistTrigger, commandMatches, insertMention, insertSkill, skillRefs, removeSkill, mentionAt, skillAt, slashAt } from './chat.js';
import { imeComposing } from './ime.js';

const enc = encodeURIComponent;

/**
 * `agent`：'claude' / 'codex' / 'agy'；`workdir`：项目目录；`area`：输入框的 ref。
 * 返回 { list（放在输入框上面）, onKeyDown（处理了返回 true）, onCaret（输入框的 onSelect/onClick/onKeyUp）, trigger(ch), chips }
 */
export function useComposeAssist({ client, device, agent, workdir, text, setText, area }) {
  const { t } = useTranslation();
  const on = (agent === 'claude' || agent === 'codex' || agent === 'agy');
  const [caret, setCaret] = useState(0);
  const at = Math.min(caret, text.length);
  const slashWord = on && (agent === 'claude' || agent === 'agy') ? slashAt(text, at) : null;
  const skillQ = on && !slashWord ? skillAt(text, at, agent) : null;
  const [off, setOff] = useState(null);
  const wantCmds = slashWord != null || skillQ != null;
  const path = workdir ? `/draft/commands?agent=${agent}&workdir=${enc(workdir)}` : '/skills';
  const commands = useCommands(client, path, [device, agent], on && (wantCmds || /(^|\s)\$\S|^\/\S/.test(text)), agent);
  const cmds = commands.items;
  useEffect(() => setOff(null), [text, device, agent, workdir]);
  const mention = on && workdir && slashWord == null && !skillQ ? mentionAt(text, at) : null;
  const mentQ = mention && mention.start !== off ? mention.q : null;
  const [found, setFound] = useState({ q: null, items: [] });
  useEffect(() => {
    if (mentQ == null) return undefined;
    let alive = true;
    const timer = setTimeout(() => {
      client.get(`/draft/mentions?workdir=${enc(workdir)}&q=${enc(mentQ)}`).then(
        (r) => alive && setFound({ q: mentQ, items: r?.items ?? [] }),
        () => {},
      );
    }, 120);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [mentQ, workdir]);
  const items = useMemo(() => {
    if (slashWord != null && off !== 0) {
      return commandMatches(cmds, slashWord, true).map(c => ({ ...c, kind: 'slash' }));
    }
    if (skillQ && skillQ.start !== off) {
      return commandMatches(cmds, (agent === 'codex' ? '$' : '/') + skillQ.q, true).map(c => ({ ...c, kind: 'skill' }));
    }
    if (mentQ != null && found.q != null) return found.items.map((m) => ({ ...m, kind: 'file' }));
    return [];
  }, [slashWord, skillQ?.start, skillQ?.q, off, cmds, mentQ, found, agent]);
  const listRef = useRef(null);
  const [pick, setPick] = useState(0);
  useEffect(() => setPick(0), [items.length, slashWord, skillQ?.q, mentQ]);
  useEffect(() => {
    listRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [pick, items.length]);
  // 程序改了字以后把光标放好（渲染完、下一个按键之前）
  const pending = useRef(null);
  useLayoutEffect(() => {
    const p = pending.current;
    const el = area.current;
    if (p == null || !el) return;
    pending.current = null;
    el.focus();
    el.setSelectionRange(p, p);
  });
  const caretTo = (p) => {
    pending.current = p;
    setCaret(p);
  };
  const choose = (x) => {
    if (!x) return;
    let r;
    if (x.kind === 'slash') {
      const rest = text.slice(slashWord.length).replace(/^\s+/, '');
      r = { text: `${x.name} ${rest}`, caret: x.name.length + 1 };
    } else if (x.kind === 'skill') r = insertSkill(text, skillQ.start, at, x.name);
    else r = insertMention(text, mention.start, at, x.path);
    setOff(null);
    setText(r.text);
    caretTo(r.caret);
  };
  const onKeyDown = (e) => {
    if (wantCmds && !items.length && off == null && !imeComposing(e)) {
      if (e.key === 'Escape') {
        e.preventDefault();
        setOff(skillQ?.start ?? 0);
        return true;
      }
      if (!cmds && (e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey) {
        e.preventDefault();
        return true;
      }
    }
    if (!items.length || imeComposing(e) || e.altKey || e.ctrlKey || e.metaKey) return false;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setPick((p) => (p + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length);
      return true;
    }
    if ((e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey) {
      e.preventDefault();
      choose(items[pick] ?? items[0]);
      return true;
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      setOff(slashWord != null ? 0 : (skillQ ?? mention).start);
      return true;
    }
    return false;
  };
  const onCaret = (e) => setCaret(e.currentTarget.selectionStart ?? text.length);
  // 输入框下面的 @、技能按钮（手机上打 @、$、/ 不方便）：在光标处插入，弹出同样的提示
  const trigger = (ch) => {
    const el = area.current;
    const p = el ? el.selectionStart ?? text.length : text.length;
    setOff(null);
    if (ch !== '@') commands.reload();
    const next = assistTrigger(text, p, ch);
    setText(next.text);
    caretTo(next.caret);
    el?.focus();
  };
  const list = items.length ? (
    <ul ref={listRef} className={`chat-slash draft-assist ${items[0].kind === 'file' ? 'chat-mention' : ''}`} role="listbox" aria-label={t(items[0].kind === 'file' ? 'chat.mention' : 'chat.skill_pick')}>
      {items.map((x, n) => (
        <li key={`${x.kind}:${x.path ?? x.name}`}>
          <button type="button" aria-selected={pick === n} onMouseDown={(e) => e.preventDefault()} onClick={() => choose(x)} title={x.path ?? x.description ?? x.name}>
            {x.kind === 'file' ? (
              <>
                {x.dir ? <Folder size={15} aria-hidden="true" /> : <FileText size={15} aria-hidden="true" />}
                <span className="ellipsis">{x.path}</span>
              </>
            ) : (
              <>
                <b>{x.name}</b>
                <span className="chat-note ellipsis">{x.description}</span>
                {x.source && <span className="badge">{t(`chat.cmd_source_${x.source}`, { defaultValue: '' })}</span>}
              </>
            )}
          </button>
        </li>
      ))}
    </ul>
  ) : wantCmds && off == null ? <CommandStatus commands={commands} /> : null;
  const chips = on && <SkillChips text={text} catalog={commands.catalog} area={area} setText={setText} caretTo={caretTo} />;
  return { on, chips, list, onKeyDown, onCaret, trigger };
}

export function CommandStatus({ commands }) {
  const { t } = useTranslation();
  return (
    <div className="chat-slash command-status" role="status">
      {commands.failed ? (
        <button type="button" onMouseDown={e => e.preventDefault()} onClick={commands.reload}>{t('chat.skill_retry')}</button>
      ) : t(commands.items ? 'chat.skill_empty' : 'chat.skill_loading')}
    </div>
  );
}

export function SkillChips({ text, catalog, area, setText, caretTo, disabled }) {
  const { t } = useTranslation();
  const refs = useMemo(() => skillRefs(text, catalog), [text, catalog]);
  if (!refs.length) return null;
  return (
    <div className="skill-refs" role="group" aria-label={t('chat.skill_pick')}>
      {refs.map(ref => (
        <span className="skill-ref" key={ref.start} title={ref.description}>
          <Sparkles size={13} aria-hidden="true" />
          <span className="ellipsis">{ref.name}</span>
          <button type="button" disabled={disabled} aria-label={t('chat.skill_remove', { name: ref.name })}
            onMouseDown={e => e.preventDefault()}
            onClick={() => {
              const next = removeSkill(text, ref, area.current?.selectionStart ?? text.length);
              setText(next.text);
              caretTo(next.caret);
            }}>
            <X size={13} aria-hidden="true" />
          </button>
        </span>
      ))}
    </div>
  );
}

export function SkillText({ text, catalog }) {
  const refs = useMemo(() => skillRefs(text, catalog), [text, catalog]);
  if (!refs.length) return text;
  const nodes = [];
  let offset = 0;
  for (const ref of refs) {
    nodes.push(text.slice(offset, ref.start), <span key={ref.start} className="skill-ref" title={ref.description}><Sparkles size={13} aria-hidden="true" />{ref.name}</span>);
    offset = ref.end;
  }
  return [...nodes, text.slice(offset)];
}
