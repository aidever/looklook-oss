// 当前成员（docs/TEAM_TRANSFORM_DESIGN_2026-12-03.md §3、§4、§10）：`useMe()` 取“我是谁、什么角色、是不是 1 人团队”，
// `can(me, perm, x)` 判断能不能做（和后端 members::can 同一张表；后端才是真正把关的，这里只决定显不显示按钮）。
// 只有一个成员（solo）时一切和以前一样：唯一的成员是管理员，什么都显示，不出现“谁开的”、角色这些多人元素。
import { createContext, useCallback, useContext, useEffect, useState } from 'react';

import { api } from './api.js';

export const OWNER = 'owner';
// 拿不到 /api/me（旧版本的电脑、网络抖动）时：按单人管理员处理，界面和以前一样
const FALLBACK = { member: { id: OWNER, name: '', avatar: '', role: 'admin', owner: true }, role: 'admin', solo: true, login_required: false, members: [], project_owner_of: [], feishu: null };

const MeCtx = createContext({ me: FALLBACK, reload: () => {} });

/** 成员信息变了（改了角色、加了人）时让各处重新取：`window.dispatchEvent(new Event('ll-me'))` */
export function reloadMe() {
  window.dispatchEvent(new Event('ll-me'));
}

export function MeProvider({ children }) {
  const [me, setMe] = useState(null);
  const load = useCallback(() => {
    api
      .get('/me')
      .then((v) => setMe(v && typeof v === 'object' ? v : FALLBACK))
      .catch((e) => setMe(e?.code === 'MEMBER_LOGIN_REQUIRED' ? { ...FALLBACK, member: null, solo: false, login_required: true } : FALLBACK));
  }, []);
  useEffect(() => {
    load();
    window.addEventListener('ll-me', load);
    return () => window.removeEventListener('ll-me', load);
  }, [load]);
  return <MeCtx.Provider value={{ me: me ?? FALLBACK, ready: me !== null, verified: me !== null && me !== FALLBACK, reload: load }}>{children}</MeCtx.Provider>;
}

/** { member, role, solo, login_required, members: [{id,name,avatar,role}], project_owner_of: [路径], feishu } */
export function useMe() {
  return useContext(MeCtx).me;
}

export function useMeState() {
  return useContext(MeCtx);
}

/** 会话算谁的：没记下的是主人的 */
export function sessionOwner(inst) {
  return inst?.created_by || OWNER;
}

/**
 * 能不能做（§4）：
 * admin 设置/运维；terminal 开终端；ssh；write_files 直接改文件；new_chat 新开对话；
 * read_session / write_session / take_over（x = 会话）；project_owner / edit_docs（x = 项目路径；协作者一律不能改）
 */
export function can(me, perm, x, opts) {
  const role = me?.member?.role ?? me?.role;
  if (!role) return false;
  if (role === 'admin') return true;
  const id = me.member.id;
  const owns = (inst) => sessionOwner(inst) === id;
  switch (perm) {
    case 'admin':
      return false;
    case 'terminal':
    case 'ssh':
    case 'write_files':
      return role === 'member';
    case 'new_chat':
      // 协作者只能问、不能动手：不能开会话（后端同样拦）
      return role === 'member';
    case 'read_session':
      return !x?.private || owns(x);
    case 'write_session':
      return role === 'member' && owns(x);
    case 'take_over':
      return role === 'member' && (!x?.private || owns(x));
    case 'project_owner':
      return (me.project_owner_of ?? []).includes(x);
    case 'edit_docs':
      return role === 'member';
    default:
      return false;
  }
}

/** 某个成员的显示名（没名字的主人显示“我”由调用方决定） */
export function memberName(me, id) {
  const m = (me?.members ?? []).find((x) => x.id === id);
  return m?.name || '';
}
