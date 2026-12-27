// 当前操作者身份（docs/CLOUD_TEAM_ARCHITECTURE_DESIGN.md）：
// - 优雅对接云端 /api/me（含组织/团队/共享云机单写锁信息），彻底去除对旧单机 /api/members 与 /__looklook/feishu/* 的强依赖；
// - 拿不到 /api/me（离线、未登录、个人单机模式）时静默按单人管理员处理，纯个人 0 打扰。
import { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react';

import { api } from './api.js';
import { consoleHost } from './consoleHost.js';

export const OWNER = 'owner';
const FALLBACK = {
  member: { id: OWNER, name: '', avatar: '', role: 'admin', owner: true },
  role: 'admin',
  solo: true,
  login_required: false,
  members: [],
  project_owner_of: [],
  org: null,
  team: null,
  feishu: null,
};

const MeCtx = createContext({ me: FALLBACK, ready: false, verified: false, reload: () => {} });

/** 成员或组织身份变化时通知刷新：`window.dispatchEvent(new Event('ll-me'))` */
export function reloadMe() {
  window.dispatchEvent(new Event('ll-me'));
}

function normalizeMe(raw) {
  if (consoleHost.actorFrom) raw = consoleHost.actorFrom(raw);
  if (!raw || typeof raw !== 'object') return FALLBACK;
  const actor = raw.actor ?? raw.member ?? null;
  const role = actor?.role ?? raw.role ?? 'admin';
  const solo = raw.solo !== undefined ? Boolean(raw.solo) : !raw.org && !(Array.isArray(raw.members) && raw.members.length > 1);
  return {
    ...FALLBACK,
    ...raw,
    member: actor ?? FALLBACK.member,
    role,
    solo,
    login_required: Boolean(raw.login_required),
    members: Array.isArray(raw.members) ? raw.members : [],
    project_owner_of: Array.isArray(raw.project_owner_of) ? raw.project_owner_of : [],
  };
}

export function MeProvider({ children }) {
  const [me, setMe] = useState(null);
  const sequence = useRef(0);
  const load = useCallback(async options => {
    const request=++sequence.current;
    const verify=options?.verify;
    let next;
    try {
      next=normalizeMe(await api.get('/me'));
    } catch (e) {
      if (e?.code === 'INVALID_ACTOR_CAP' || e?.code === 'UNAUTHENTICATED') {
        next={ ...FALLBACK, member: null, solo: false, login_required: true };
      } else if (verify) return false;
      else next=FALLBACK;
    }
    if (request!==sequence.current) return false;
    if (verify) verify(()=>setMe(next));
    else setMe(next);
    return true;
  }, []);
  useEffect(()=>consoleHost.access?.attachMember(load),[load]);
  useEffect(() => {
    load();
    window.addEventListener('ll-me', load);
    return () => {sequence.current++; window.removeEventListener('ll-me', load);};
  }, [load]);
  return (
    <MeCtx.Provider value={{ me: me ?? FALLBACK, ready: me !== null, verified: me !== null && me !== FALLBACK, reload: load }}>
      {children}
    </MeCtx.Provider>
  );
}

export function useMe() {
  return useContext(MeCtx).me;
}

export function useMeState() {
  return useContext(MeCtx);
}

/** 会话当前控制者（共享云机优先取单写锁 controller_user_id，其次 created_by）。 */
export function sessionOwner(inst) {
  return inst?.controller_user_id || inst?.created_by || OWNER;
}

/** 是否正处于共享云机/多人会话的「正在围观」状态（当前写入控制权在别人手里）。 */
export function isSpectating(me, inst) {
  if (!inst) return false;
  const controller = inst.controller_user_id || (me?.solo ? null : inst.created_by);
  if (!controller) return false;
  const selfId = me?.member?.id || me?.member?.user_id || OWNER;
  if (String(controller) === String(selfId)) return false;
  if (me?.solo && !inst.controller_user_id) return false;
  return true;
}

/** 按钮级权限判定（真正安全把关在云端 OrgAuth 与共享云机 ActorCap）。 */
export function can(me, perm, x) {
  const role = me?.member?.role ?? me?.role;
  if (!role) return false;
  if (role === 'admin' || role === 'owner') return true;
  const id = String(me.member?.id ?? me.member?.user_id ?? OWNER);
  const owns = (inst) => String(sessionOwner(inst)) === id;
  switch (perm) {
    case 'admin':
      return false;
    case 'terminal':
    case 'ssh':
    case 'write_files':
    case 'new_chat':
    case 'edit_docs':
      return role === 'member';
    case 'read_session':
      return !x?.private || owns(x);
    case 'write_session':
      return role === 'member' && owns(x);
    case 'take_over':
      return role === 'member' && (!x?.private || owns(x));
    case 'project_owner':
      return (me.project_owner_of ?? []).includes(x);
    default:
      return false;
  }
}

export function memberName(me, id) {
  if (!id) return '';
  const m = (me?.members ?? []).find((x) => String(x.id ?? x.user_id) === String(id));
  return m?.name || m?.nickname || '';
}
