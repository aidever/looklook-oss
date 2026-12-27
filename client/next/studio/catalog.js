import { focusState, hasFocusAlert } from '../../src-ui/shared/sessionFilters.js';
import { classicPath } from '../shell/model.ts';

// Never turn free-form input into a URL in the bridge. This is the complete set
// of destinations that can be opened from the shell without a live entity.
export const destinations = Object.freeze({
  home: '/', assistant: '/assistant', tasks: '/tasks', workbenches: '/workbenches',
  history: '/history', files: '/files', browser: '/browser', ssh: '/ssh',
  system: '/system', settings: '/settings', ai: '/ai', devices: '/devices',
  members: '/members', account: '/account', membership: '/membership', space: '/space',
  docs: '/docs', report: '/settings#about',
});
export function activePage(path) {
  if (/^\/[ts]\/[a-z2-7]{8}$/.test(path)) return 'session';
  if (/^\/o(\/|$)/.test(path)) return 'space';
  if (path === '/project') return 'project';
  if (path === '/new') return 'new';
  if (path.startsWith('/plugin/')) return 'plugin';
  return Object.keys(destinations).find(name => destinations[name] === path) ?? 'home';
}
export function displayText(value, max = 140) {
  return typeof value === 'string' ? value.replace(/[\u0000-\u001f\u007f]/g, ' ').slice(0, max) : '';
}

export function sessionRow(inst, { device, title, launch, project, current, readable, fresh, offline, at }) {
  if (!readable || inst.archived_at || !/^[a-z2-7]{8}$/.test(inst.id)) return null;
  const live = fresh && !offline;
  const phase = live ? focusState(inst) : offline ? 'offline' : 'cached';
  return {
    key: inst.id, device, title: displayText(title) || inst.id, launch: displayText(launch, 35),
    project: displayText(project, 80), current, phase, at, attention: live && hasFocusAlert(inst),
  };
}

// Include only the fields necessary to re-open a *view*. Never forward auth
// parameters, share tickets, arbitrary query strings or an instruction to run.
export function classicLocation({ path, search, hash }, device, folder) {
  const page = activePage(path);
  if (page === 'home' && path !== '/') return '/';
  const args = new URLSearchParams(search);
  if (page==='files' && folder && !args.has('path')) args.set('path',folder);
  // A project owns its device even if the global selection later changed.
  if (device && !(['project','docs','files'].includes(page) && args.has('d'))) args.set('d',device);
  return classicPath(path + '?' + args + (hash || ''));
}
