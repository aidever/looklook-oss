import { ClipboardPaste, Copy, ExternalLink, Link2, Scissors, TextSelect } from 'lucide-react';
import { isDesktopApp } from './layers.js';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { ContextMenu, menuPosition, selectedText } from './ContextMenu.jsx';
import { copyText, showManualCopy } from './chatCopy.js';
import { useToast } from './ui.jsx';

async function copy(text) {
  if (!(await copyText(text))) showManualCopy(text);
}

function actions(target, t, toast) {
  const field = target.closest('textarea, input');
  const editor = field || (target.isContentEditable && target.closest('[contenteditable]'));
  const link = target.closest('a[href]');
  const items = [];
  if (editor && !editor.disabled && (!field || /^(textarea|text|url|tel|email|password|search|number)$/.test(field.type))) {
    const secret = field?.type === 'password';
    const selection = field && field.selectionStart != null
      ? field.value.slice(field.selectionStart, field.selectionEnd) : selectedText(editor);
    const writable = !editor.readOnly;
    const focus = () => editor.focus({ preventScroll: true });
    if (!secret) {
      if (writable) items.push({
        icon: Scissors, label: t('contextMenu.cut'), disabled: !selection,
        onClick: () => {
          focus();
          if (document.activeElement !== editor || !document.execCommand('cut')) toast(t('contextMenu.cutFailed'), 'error');
        },
      });
      items.push({ icon: Copy, label: t('action.copy'), disabled: !selection, onClick: () => copy(selection) });
    }
    if (writable) items.push({
      icon: ClipboardPaste, label: t('contextMenu.paste'),
      onClick: async () => {
        focus();
        const before = field?.value;
        const start = field?.selectionStart;
        const end = field?.selectionEnd;
        try {
          const text = await navigator.clipboard.readText();
          if (!text || document.activeElement !== editor || field?.value !== before ||
              field?.selectionStart !== start || field?.selectionEnd !== end) return;
          // 让 CodeMirror 等编辑器先处理粘贴；普通输入框通过浏览器编辑命令保留撤销历史。
          if (!field && typeof DataTransfer !== 'undefined') {
            const data = new DataTransfer();
            data.setData('text/plain', text);
            if (!editor.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))) return;
          }
          if (document.execCommand('insertText', false, text)) return;
        } catch { /* 剪贴板权限受限 */ }
        toast(t('contextMenu.pasteFailed'), 'error');
      },
    });
    items.push({
      icon: TextSelect, label: t('contextMenu.all'),
      onClick: () => {
        focus();
        if (field) field.select();
        else document.execCommand('selectAll');
      },
    });
  } else {
    const text = selectedText(target);
    if (text) items.push({ icon: Copy, label: t('action.copy'), onClick: () => copy(text) });
  }
  if (link && /^https?:$/.test(link.protocol)) {
    const url = link.href;
    items.push(
      { icon: ExternalLink, label: t('action.open'), onClick: () => link.click() },
      { icon: Link2, label: t('contextMenu.link'), onClick: () => copy(url) },
    );
  }
  return items;
}

export function GlobalContextMenu() {
  const { t } = useTranslation();
  const toast = useToast();
  const [menu, setMenu] = useState(null);
  useEffect(() => {
    if (!isDesktopApp) return;
    // 冒泡时专用菜单已先处理；空白处也不显示浏览器的刷新、检查等命令。
    const open = (e) => {
      if (e.defaultPrevented || e.pointerType === 'touch') return;
      e.preventDefault();
      if (!(e.target instanceof Element)) return;
      const items = actions(e.target, t, toast);
      setMenu(items.length ? { ...menuPosition(e), items } : null);
    };
    document.addEventListener('contextmenu', open);
    return () => document.removeEventListener('contextmenu', open);
  }, [t, toast]);
  return menu && <ContextMenu {...menu} onClose={() => setMenu(null)} />;
}
