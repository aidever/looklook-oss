import { readFileSync, readdirSync } from 'node:fs';
import { parse } from '@babel/parser';
import babel from '@babel/traverse';
import postcss from 'postcss';

const dialogs = new Set(['alert', 'prompt', 'confirm']);
for (const path of readdirSync('src-ui', { recursive: true })) {
  if (!/\.(css|jsx?)$/.test(path)) continue;
  const file = 'src-ui/' + path.replaceAll('\\', '/');
  const code = readFileSync(file, 'utf8');
  const report = (line, message) => {
    console.error(file + ':' + line, message);
    process.exitCode = 1;
  };
  if (file.endsWith('.css')) {
    postcss.parse(code, { from: file }).walkDecls('outline', decl => {
      if (!decl.parent.selector?.includes(':focus-visible')) return;
      if (/^(none|0(?:px)?)$|var\(--brand\)/.test(decl.value)) {
        report(decl.source.start.line, '键盘焦点使用 var(--focus-ring)，彩色背景可用 currentColor');
      }
    });
    continue;
  }
  if (!/<select\b|\b(?:alert|prompt|confirm)\b/.test(code)) continue;
  babel.default(parse(code, { sourceType: 'module', plugins: ['jsx'] }), {
    JSXOpeningElement({ node }) {
      if (node.name.name !== 'select') return;
      if (file === 'src-ui/shared/Select.jsx' && node.attributes.some(a => a.name?.name === 'hidden' && !a.value)) return;
      report(node.loc.start.line, '请使用 shared/Select.jsx');
    },
    'CallExpression|OptionalCallExpression'({ node, scope }) {
      const fn = node.callee;
      const global = ['window', 'globalThis', 'self'].includes(fn.object?.name);
      const name = global ? (fn.computed ? fn.property.value : fn.property.name) : fn.name;
      if (dialogs.has(name) && (global || !scope.getBinding(name))) {
        report(node.loc.start.line, '请使用 useConfirm 或 showManualCopy');
      }
    },
  });
}
