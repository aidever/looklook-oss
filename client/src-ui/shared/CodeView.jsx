// 文件预览里的文字和代码（CodeMirror 6，只读）：按文件名语法高亮、行号、折叠、Ctrl/⌘+F 搜索、选中同词高亮、自动换行开关。
// 按需加载（FileBrowser 的 Preview 里 lazy），各语言的语法也是用到时才取（@codemirror/language-data）。
// `focus`（{ from, to }，从 1 开始）：那几行标出来，打开时滚到上面三分之一处（对话里“读的那段、改的地方”）。
// `editable`：可以改（文件预览的“编辑”），改动经 `onChange` 报给外面，⌘S / Ctrl+S 调 `onSave`；
// `onSelect`：选中的几行（{ from, to, text }，没选中时 null），给“让 AI 改”；`atEnd`：打开时滚到最后（跟随日志）。
// `original`：对比模式（@codemirror/merge 的单栏对比），和这份比，删掉的行显示在改过的行上面；编辑时每块旁边能“还原”；
// `onChunks({ add, del, n })`：改了几行；`lineStart`：第一行的行号（大文件分段看时不从 1 起）；
// `api`（ref）：{ gotoLine(n), nextChunk(), prevChunk(), insert(text), focus() } 给外面的按钮（跳到行、上一处 / 下一处改动、手机编辑工具条）。
import { Compartment, EditorState, RangeSetBuilder, Text } from '@codemirror/state';
import { Decoration, drawSelection, EditorView, highlightSpecialChars, keymap, lineNumbers } from '@codemirror/view';
import { defaultKeymap, history, historyKeymap, redo, undo } from '@codemirror/commands';
import { bracketMatching, codeFolding, foldGutter, foldKeymap, HighlightStyle, LanguageDescription, syntaxHighlighting } from '@codemirror/language';
import { languages } from '@codemirror/language-data';
import { highlightSelectionMatches, search, searchKeymap } from '@codemirror/search';
import { tags as t } from '@lezer/highlight';
import { getChunks, getOriginalDoc, goToNextChunk, goToPreviousChunk, unifiedMergeView } from '@codemirror/merge';
import { useEffect, useRef } from 'react';
import { useTranslation } from 'react-i18next';

// 颜色用 CSS 变量（styles.css 的 .cm-view），跟着系统的浅色 / 深色走
const v = (name) => `var(--cm-${name})`;
const style = HighlightStyle.define([
  { tag: [t.keyword, t.operatorKeyword, t.modifier, t.controlKeyword, t.definitionKeyword, t.moduleKeyword], color: v('kw') },
  { tag: [t.string, t.special(t.string), t.regexp, t.character], color: v('str') },
  { tag: [t.number, t.bool, t.null, t.atom, t.unit], color: v('num') },
  { tag: [t.comment, t.lineComment, t.blockComment, t.docComment], color: v('cmt'), fontStyle: 'italic' },
  { tag: [t.function(t.variableName), t.function(t.propertyName), t.macroName], color: v('fn') },
  { tag: [t.typeName, t.className, t.namespace, t.standard(t.typeName)], color: v('type') },
  { tag: [t.propertyName, t.attributeName, t.labelName], color: v('prop') },
  { tag: [t.tagName, t.heading, t.strong], color: v('tag'), fontWeight: '600' },
  { tag: [t.meta, t.annotation, t.processingInstruction, t.escape], color: v('meta') },
  { tag: [t.link, t.url], color: v('fn'), textDecoration: 'underline' },
  { tag: t.emphasis, fontStyle: 'italic' },
  { tag: [t.inserted], color: v('ins') },
  { tag: [t.deleted, t.invalid], color: v('del') },
]);

const focusLine = Decoration.line({ class: 'cm-focus' });
function focusDeco(doc, from, to) {
  const b = new RangeSetBuilder();
  if (from) for (let n = from; n <= Math.min(to, doc.lines); n += 1) b.add(doc.line(n).from, doc.line(n).from, focusLine);
  return b.finish();
}

/** 这个文件名对应的语法（没有就纯文字） */
export const languageFor = (name) => LanguageDescription.matchFilename(languages, name);

/** 对比的改动数：加了几行、删了几行、几块 */
function countChunks(state) {
  const r = getChunks(state);
  if (!r) return { add: 0, del: 0, n: 0 };
  const orig = getOriginalDoc(state);
  const lines = (doc, from, to) => (to > from ? doc.lineAt(Math.max(from, to - 1)).number - doc.lineAt(from).number + 1 : 0);
  let add = 0;
  let del = 0;
  for (const c of r.chunks) {
    add += lines(state.doc, c.fromB, Math.min(c.toB, state.doc.length));
    del += lines(orig, c.fromA, Math.min(c.toA, orig.length));
  }
  return { add, del, n: r.chunks.length };
}

function mergeExtensions(original, editable) {
  return original == null ? [] : unifiedMergeView({
    original: original.replace(/\r\n?/g, '\n'), mergeControls: editable, gutter: true,
    highlightChanges: true, syntaxHighlightDeletions: true, collapseUnchanged: { margin: 3, minSize: 8 },
  });
}

export default function CodeView({ text, name, wrap, focus, editable = false, onChange, onSave, onSelect, atEnd = false, original = null, onChunks, lineStart = 1, api, keepScroll }) {
  const { t: tr } = useTranslation();
  const host = useRef(null);
  const view = useRef(null);
  const parts = useRef(null);
  const from = focus?.from ?? 0;
  const to = focus?.to ?? from;
  const cb = useRef({});
  cb.current = { onChange, onSave, onSelect, onChunks };
  const textRef = useRef(text);
  textRef.current = text;
  // 跟随日志时新内容接在后面，不整个重建（几秒一次）
  const base = atEnd ? null : text;
  useEffect(() => {
    const text = textRef.current;
    const mergeC = new Compartment();
    const wrapC = new Compartment();
    const langC = new Compartment();
    parts.current = { wrapC, langC, mergeC, original };
    const doc = Text.of(text.split(/\r\n?|\n/));
    const state = EditorState.create({
      doc,
      extensions: [
        EditorState.readOnly.of(!editable),
        // 只读时能放光标、能选、能 Ctrl+F，打不进字
        EditorView.contentAttributes.of({ 'aria-label': name, 'aria-readonly': editable ? 'false' : 'true' }),
        ...(editable ? [history(), keymap.of([...historyKeymap, { key: 'Mod-s', preventDefault: true, run: () => (cb.current.onSave?.(), true) }])] : []),
        EditorView.updateListener.of((u) => {
          if (u.docChanged) cb.current.onChange?.(u.state.doc.toString());
          if (parts.current?.original != null && (u.docChanged || u.transactions.some((tr) => tr.effects.length))) cb.current.onChunks?.(countChunks(u.state));
          if (u.selectionSet || u.docChanged) {
            const r = u.state.selection.main;
            if (r.empty) cb.current.onSelect?.(null);
            else {
              const doc = u.state.doc;
              cb.current.onSelect?.({ from: doc.lineAt(r.from).number, to: doc.lineAt(r.to).number, text: doc.sliceString(r.from, r.to) });
            }
          }
        }),
        lineNumbers(lineStart > 1 ? { formatNumber: (n) => String(n + lineStart - 1) } : {}),
        mergeC.of(mergeExtensions(original, editable)),
        foldGutter(),
        codeFolding(),
        highlightSpecialChars(),
        drawSelection(),
        bracketMatching(),
        highlightSelectionMatches(),
        search({ top: true }),
        syntaxHighlighting(style, { fallback: true }),
        keymap.of([...searchKeymap, ...foldKeymap, ...defaultKeymap]),
        EditorView.decorations.of(focusDeco(doc, from, to)),
        EditorState.phrases.of({
          Find: tr('cm.find'), Replace: tr('cm.replace'), next: tr('cm.next'), previous: tr('cm.previous'), all: tr('cm.all'),
          'match case': tr('cm.case'), regexp: tr('cm.regexp'), 'by word': tr('cm.word'), close: tr('cm.close'),
          'Fold line': tr('cm.fold'), 'Unfold line': tr('cm.unfold'), 'folded code': tr('cm.folded'), unfold: tr('cm.unfold'),
        }),
        wrapC.of(wrap ? EditorView.lineWrapping : []),
        langC.of([]),
      ],
    });
    const ed = new EditorView({ state, parent: host.current });
    view.current = ed;
    if (original != null) {
      cb.current.onChunks?.(countChunks(ed.state));
      // 打开对比时先到第一处改动
      requestAnimationFrame(() => {
        const first = getChunks(ed.state)?.chunks[0];
        if (first && !from) ed.dispatch({ effects: EditorView.scrollIntoView(first.fromB, { y: 'start', yMargin: ed.scrollDOM.clientHeight / 4 }) });
      });
    }
    // 外面改了文件、自动重读时停在原来的位置（keepScroll.current 是重读前的 scrollTop，用一次）
    const keep = keepScroll?.current;
    if (keep != null) {
      keepScroll.current = null;
      requestAnimationFrame(() => {
        ed.scrollDOM.scrollTop = keep;
      });
    } else if (atEnd) requestAnimationFrame(() => ed.dispatch({ effects: EditorView.scrollIntoView(ed.state.doc.length, { y: 'end' }) }));
    else if (from) {
      const line = ed.state.doc.line(Math.min(from, ed.state.doc.lines));
      // 标出的几行放在上面三分之一，前面留几行看上下文
      requestAnimationFrame(() => ed.dispatch({ effects: EditorView.scrollIntoView(line.from, { y: 'start', yMargin: ed.scrollDOM.clientHeight / 4 }) }));
    }
    let alive = true;
    const lang = languageFor(name);
    // 太大的文件不上语法（解析慢、也没人从头读到尾）
    if (lang && text.length < 600_000) {
      lang.load().then((support) => alive && ed.dispatch({ effects: langC.reconfigure(support) })).catch(() => {});
    }
    return () => {
      alive = false;
      ed.destroy();
      view.current = null;
    };
  }, [base, name, from, to, editable, atEnd, lineStart]);
  // 对比磁盘版本只切换标注。用打开文件时的 text 重建编辑器会丢掉输入和撤销历史。
  useEffect(() => {
    const ed = view.current;
    const part = parts.current;
    if (!ed || !part || part.original === original) return;
    // 两份基准切换时先卸下旧的 StateField，让新基准重新计算差异。
    if (part.original != null && original != null) {
      part.original = null;
      ed.dispatch({ effects: part.mergeC.reconfigure([]) });
    }
    part.original = original;
    ed.dispatch({ effects: part.mergeC.reconfigure(mergeExtensions(original, editable)) });
    if (original == null || from) return;
    const frame = requestAnimationFrame(() => {
      if (ed !== view.current) return;
      const first = getChunks(ed.state)?.chunks[0];
      if (first) ed.dispatch({ effects: EditorView.scrollIntoView(first.fromB, { y: 'start', yMargin: ed.scrollDOM.clientHeight / 4 }) });
    });
    return () => cancelAnimationFrame(frame);
  }, [original, editable, from]);
  // 给外面按钮用的操作
  useEffect(() => {
    if (!api) return undefined;
    api.current = {
      gotoLine(n) {
        const ed = view.current;
        if (!ed) return;
        const line = ed.state.doc.line(Math.max(1, Math.min(n - lineStart + 1, ed.state.doc.lines)));
        ed.dispatch({ selection: { anchor: line.from }, effects: EditorView.scrollIntoView(line.from, { y: 'center' }) });
        ed.focus();
      },
      nextChunk: () => view.current && goToNextChunk(view.current),
      prevChunk: () => view.current && goToPreviousChunk(view.current),
      insert(textIn, { wrap: w } = {}) {
        const ed = view.current;
        if (!ed || ed.state.readOnly) return;
        const r = ed.state.selection.main;
        // 成对的符号：有选中时包起来
        const ins = w && !r.empty ? `${textIn}${ed.state.sliceDoc(r.from, r.to)}${w}` : textIn + (w ?? '');
        ed.dispatch({ changes: { from: r.from, to: r.to, insert: ins }, selection: { anchor: r.from + textIn.length + (w && !r.empty ? r.to - r.from : 0) } });
        ed.focus();
      },
      undo: () => view.current && (undo(view.current), view.current.focus()),
      redo: () => view.current && (redo(view.current), view.current.focus()),
      view: () => view.current,
    };
    return () => {
      api.current = null;
    };
  }, [api, lineStart]);
  useEffect(() => {
    const ed = view.current;
    if (!atEnd || !ed) return;
    const next = text.replace(/\r\n?/g, '\n');
    const cur = ed.state.doc.toString();
    if (next === cur) return;
    const s = ed.scrollDOM;
    const bottom = s.scrollHeight - s.scrollTop - s.clientHeight < 40;
    ed.dispatch({ changes: next.startsWith(cur) ? { from: cur.length, insert: next.slice(cur.length) } : { from: 0, to: cur.length, insert: next } });
    if (bottom) requestAnimationFrame(() => ed.dispatch({ effects: EditorView.scrollIntoView(ed.state.doc.length, { y: 'end' }) }));
  }, [text, atEnd]);
  useEffect(() => {
    const ed = view.current;
    if (ed && parts.current) ed.dispatch({ effects: parts.current.wrapC.reconfigure(wrap ? EditorView.lineWrapping : []) });
  }, [wrap]);
  return <div ref={host} className="cm-view" />;
}
