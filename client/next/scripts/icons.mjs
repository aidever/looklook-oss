import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as lucide from 'lucide-react';
import { mkdir, copyFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

const dir = fileURLToPath(new URL('../shell/generated/', import.meta.url));
await mkdir(dir, { recursive: true });
await copyFile(new URL('../../../assets/icon-client/icon-512.png', import.meta.url), dir + 'icon.png');
await copyFile(new URL('../../node_modules/lucide-react/LICENSE', import.meta.url), dir + 'LICENSE');
const icons = {
  plus: 'Plus', search: 'Search', back: 'ArrowLeft', down: 'ChevronDown',
  menu: 'PanelLeft', folder: 'Folder', projects: 'Folders', more: 'Ellipsis',
  session: 'MessageSquare', home: 'MessagesSquare', assistant: 'Sparkles',
  tasks: 'ListTodo', files: 'FolderOpen', history: 'History', downloads: 'Download',
  workbenches: 'PanelsTopLeft', browser: 'Globe', devices: 'Monitor',
  ssh: 'SquareTerminal', system: 'Activity', settings: 'Settings',
  ai: 'Bot', account: 'CircleUserRound', report: 'LifeBuoy',
  members: 'Users', membership: 'BadgeCheck', space: 'Cloud', docs: 'NotebookText',
  classic: 'ArrowUpRight', tools: 'LayoutGrid', alert: 'CircleDot', close: 'X',
  refresh: 'RefreshCw', check: 'Check', right: 'ChevronRight', read: 'BookOpen',
  plugin: 'Puzzle', full: 'PanelsLeftBottom', pin: 'Pin', copy: 'Copy',
  code: 'FileCode2', diff: 'FileDiff', edit: 'PencilLine', online: 'Wifi',
  offline: 'WifiOff', addFolder: 'FolderPlus', terminal: 'Terminal', next: 'ArrowDown',
};
for (const [id, component] of Object.entries(icons)) {
  const source = renderToStaticMarkup(createElement(lucide[component], { color:'#172621', strokeWidth:1.8 }));
  await writeFile(dir + id + '.svg', source);
}
const ids = Object.keys(icons);
await writeFile(dir + 'icons.ts', ids.map(k => `import ${k} from './${k}.svg';`).join('\n') +
  '\nexport const icons = {' + ids.join(',') + '};\n');
