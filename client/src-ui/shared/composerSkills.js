import { COMMANDS, TERMINAL_ONLY, commandMatches } from './chat.js';

const reserved = new Set([...COMMANDS.map(([name]) => name), ...TERMINAL_ONLY]);
const bare = name => name.slice(1);
export const skillToken = (agent, name) => (agent === 'codex' ? '$' : '/') + name;
export const isSkill = c => c.name.startsWith('$') || c.source?.endsWith('_skill');

export function pinnedSkillSelection(sk, selected) {
  const ref = { name: sk.name, source: sk.source + '_skill', identity: JSON.stringify([sk.path, sk.mtime]) };
  return [...selected.filter(x => x.identity !== ref.identity), ref];
}

export function directorySkills(data, agent) {
  return (data.items ?? []).filter(x => x.tools?.includes(agent) && !x.plugin).map(x => ({
    name: skillToken(agent, x.name), description: x.description,
    source: x.source + '_skill', path: x.path, mtime: x.mtime,
    pinned: data.project_pins?.some(k => k === x.id || k === x.name),
  }));
}

// Only a single unambiguous native invocation can be represented by a name.
// Antigravity's live command table omits type information. Require directory evidence.
export function skillChoices(commands, directory, agent) {
  if (!commands || !directory) return [];
  const out = [];
  const unique = items => {
    const byName = new Map();
    for (const item of items) byName.set(item.name, byName.has(item.name) ? null : item);
    return byName;
  };
  const installed = unique(directory);
  const native = unique(commands);
  for (const c of commands) {
    if (!/^[$/][\p{L}\p{N}_.:-]+$/u.test(c.name) || reserved.has(c.name.toLowerCase())) continue;
    const entry = installed.get(c.name);
    if (entry === null || !native.get(c.name)) continue;
    if (entry && c.source === 'codex_repo' && entry.source !== 'project_skill') continue;
    if (entry && c.source === 'codex_user' && entry.source !== 'user_skill') continue;
    if (!isSkill(c) && !(agent === 'agy' && !c.source && entry)) continue;
    const source = entry?.source ?? c.source;
    // A runtime-only skill cannot be carried to a different tool by name.
    const identity = entry?.path
      ? JSON.stringify([entry.path, entry.mtime])
      : JSON.stringify([agent, source, c.name, c.description]);
    out.push({ ...c, source, identity, pinned: entry?.pinned, description: c.description || entry?.description });
  }
  return out.sort((a,b) => Number(!!b.pinned) - Number(!!a.pinned));
}

export function matchSkills(choices, agent, q) {
  return commandMatches(choices, skillToken(agent, q));
}

export function skillSelection(choice) {
  return { name: bare(choice.name), source: choice.source, identity: choice.identity };
}

export function validSelections(value) {
  return Array.isArray(value) ? value.filter(x => typeof x?.name === 'string' && typeof x.identity === 'string' && typeof x.source === 'string') : [];
}

export function sameSkill(ref, choice) {
  return ref.name === bare(choice.name) && ref.identity === choice.identity;
}

export function skillIssue(selected, choices, agent, text) {
  if (!selected.length) return null;
  if (agent !== 'codex' && selected.length > 1) return 'skill_limit';
  if (/^[!/]/.test(text.trimStart())) return 'skill_conflict';
  if (selected.some(ref => !choices.some(c => sameSkill(ref, c)))) return 'skill_changed';
  return null;
}

export function withSkills(text, selected, agent) {
  return [...selected.map(x => skillToken(agent, x.name)), text].filter(Boolean).join(' ');
}

export async function verifySkills(client, commandsPath, directoryPath, agent, selected) {
  if (!selected.length) return true;
  const [commands, data] = await Promise.all([
    commandsPath === directoryPath ? null : client.get(commandsPath), client.get(directoryPath),
  ]);
  const directory = directorySkills(data, agent);
  return !skillIssue(selected, skillChoices(commands ? commands.items : directory, directory, agent), agent, '');
}
