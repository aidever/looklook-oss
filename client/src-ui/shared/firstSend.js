// 新会话的第一句话（草稿页 Draft.jsx 发出）：会话先建好、马上打开，不等 Claude Code / Codex 起来；
// 等对话空闲了，再走对话输入框的同一个接口发出去（图片也是那时才传到附件目录，上传要会话号）。
// 等的时候对话页先显示这句话和“正在启动…”（ChatView.jsx 的 FirstSend）；没起来时字留着，可以重试或回到草稿。
// 发送队列只属于当前页面。Next 还保留待核对副本，恢复副本不会再次发送。
import { useSyncExternalStore } from 'react';

import { api, localApi, terminalDevice, deviceApi } from './api.js';
import { formSnapshot, hasDraftContent } from './newSessionDraft.js';
import { verifySkills } from './composerSkills.js';
import { checkLocalFiles } from './localFiles.js';
import { composeMessage, newSubmitId } from './chat.js';
import { UploadStore } from './uploader.js';
import { attachment, attachmentPaths, attachmentState, enqueueAttachment, waitForUploads } from './chatUploads.js';

// 多久还没起来算失败（在等用户选择框时不算）
const WAIT_MS = 180000;
// 对话说已经不会起来了（已经退出、终端没在运行）：连着几次才算，刚建好时可能短暂这样
const GIVE_UP_POLLS = 3;
// 发出去以后对话记录里会有这条：再留一会儿，免得记录到之前空一下
const KEEP_SENT_MS = 15000;
const WAITING_REASONS = ['starting', 'adopting', 'switching'];

const items = new Map();
const subs = new Set();
const emit = () => subs.forEach((f) => f());
const set = (id, patch) => {
  const x = items.get(id);
  if (!x) return;
  items.set(id, { ...x, ...patch });
  emit();
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function subscribe(f) {
  subs.add(f);
  return () => subs.delete(f);
}

/** 这个会话等着发的第一句：{ text, files: [{ file, url }], state: 'waiting' | 'sending' | 'sent' | 'failed', fail }，没有时 null。 */
export function useFirstSend(id) {
  return useSyncExternalStore(subscribe, () => {
    const item = items.get(id);
    return item?.receipt && !item.receipt.current() ? null : item ?? null;
  });
}

/** 排上第一句（files 是 File 或本机路径引用），马上开始等会话起来。`set`：草稿页选的模型、思考强度（{ model, effort }），先设好再发 */
/** 图片给小图地址；agy 音视频和 PDF 也走原生附件，大文件只引用路径。 */
export function queueFirst(id, text, files = [], set = null, agent = null, quick = false, skills = [], original = text, bind = null, sourceKey = null) {
  const pending = files.map((file, index) => {
    const item = attachment(file, true, agent);
    return { ...item, index, url: item.image ? URL.createObjectURL(file) : null };
  });
  const clientId = newSubmitId();
  const receipt = bind?.(clientId, original, files, skills);
  items.set(id, { text, sourceKey, agent, quick, skills, original, clientId, receipt, files: pending, uploads: new UploadStore(id), set, state: 'waiting', fail: null });
  emit();
  deliver(id);
}

/** 不发了（回到草稿、放进输入框）：返回原来的字和图片。 */
export function dropFirst(id) {
  const x = items.get(id);
  items.delete(id);
  x?.receipt?.drop?.();
  emit();
  x?.uploads.cancelWhere((task) => task.state !== 'done');
  x?.files.forEach((f) => f.url && URL.revokeObjectURL(f.url));
  return x;
}

// 等会话启动时也能取消单个文件。只剩这一个附件时不发送空消息。
export function cancelFirstFile(id, index) {
  const x = items.get(id);
  const f = x?.files.find((item) => item.index === index);
  if (!f || x.state === 'sent' || x.uploads.find(f.key)?.state === 'done') return;
  const files = x.files.filter((item) => item !== f);
  if (!files.length && !x.text.trim()) {
    dropFirst(id);
    return;
  }
  set(id, { files });
  x.receipt?.updateFiles?.(files);
  if (f.key) x.uploads.cancel(f.key);
  if (f.url) URL.revokeObjectURL(f.url);
}

// 已发送的首句还会短暂停留在界面上。会话停止并不能证明它启动失败或未收到消息。
export const canRecoverFirst = x => x?.state === 'failed' && !x.receipt?.uncertain &&
  x.fail?.error?.code !== 'CHAT_RECEIPT_UNKNOWN' && (!x.receipt || x.receipt.current());

/** 重试：会话停了就先启动，再接着等。 */
export async function retryFirst(id, stopped = false) {
  const x = items.get(id);
  if (!canRecoverFirst(x)) return;
  set(id, { state: 'waiting', fail: null });
  if (stopped || x.fail?.kind !== 'send') {
    const inst = await api.get(`/instances/${id}`).catch(() => null);
    if (items.get(id)?.uploads !== x.uploads) return;
    if ((stopped && !inst) || (x.receipt && (!inst || !x.receipt.canWrite(inst)))) {
      set(id, {state:'failed', fail:{kind:'send', localError:'chat.local_changed'}});
      return;
    }
    if (inst && !inst.running) {
      try {
        await api.post(`/instances/${id}/start`);
      } catch (e) {
        set(id, { state: 'failed', fail: { kind: 'send', error: e } });
        return;
      }
    }
  }
  if (items.get(id)?.uploads === x.uploads) deliver(id);
}

async function deliver(id) {
  const start = items.get(id);
  const sameTarget = inst => {
    if (!start || items.get(id)?.uploads !== start.uploads) return false;
    if (!start.receipt || start.receipt.canWrite(inst)) return true;
    set(id, {state:'failed', fail:{kind:'send', localError:'chat.local_changed'}});
    return false;
  };
  const until = Date.now() + WAIT_MS;
  let gone = 0;
  let polls = 0;
  // 只暂停尚未尝试发送的首句。请求已发出时只核对回执，不进入这个循环。
  const paused = () => start?.receipt?.paused?.() && start.receipt.current();
  for (;;) {
    if (items.get(id)?.state !== 'waiting') return;
    if (paused()) {
      if (Date.now() > until) {
        set(id, { state: 'failed', fail: { kind: 'timeout' } });
        return;
      }
      await sleep(400);
      continue;
    }
    if (!sameTarget()) return;
    const [snap, inst] = await Promise.all([api.get(`/instances/${id}/chat`).catch(() => null), api.get(`/instances/${id}`).catch(() => null)]);
    if (paused()) continue;
    if (items.get(id)?.state !== 'waiting' || !sameTarget()) return;
    if (start.receipt && inst && !sameTarget(inst)) return;
    const st = snap?.status;
    if (st?.phase === 'idle' && inst?.running !== false && (!start.receipt || inst)) break;
    if (inst && !inst.running && inst.error) {
      set(id, { state: 'failed', fail: { kind: 'instance', code: inst.error } });
      return;
    }
    gone = st?.phase === 'detached' && !WAITING_REASONS.includes(st.reason ?? 'starting') ? gone + 1 : 0;
    if (gone >= GIVE_UP_POLLS) {
      set(id, { state: 'failed', fail: { kind: 'detached', reason: st.reason } });
      return;
    }
    // 在等用户选（信任这个文件夹等）：不算超时
    if (st?.phase !== 'tui' && st?.phase !== 'approval' && Date.now() > until) {
      set(id, { state: 'failed', fail: { kind: 'timeout' } });
      return;
    }
    await sleep(polls < 5 ? 200 : polls < 10 ? 400 : 1000);
    polls += 1;
  }
  const x = items.get(id);
  set(id, { state: 'sending' });
  // agy 的草稿设置必须成功交给客户端。保留首句和附件供重试。
  for (const kind of ['model', 'effort']) {
    if (!sameTarget()) return;
    const value = x.set?.[kind];
    if (!value) continue;
    try {
      await api.post(`/instances/${id}/chat/setting`, { kind, value });
    } catch (error) {
      if (x.set.agent === 'agy') {
        if (items.get(id)?.uploads === x.uploads) set(id, { state: 'failed', fail: { kind: 'send', error } });
        return;
      }
    }
  }
  const current = items.get(id);
  if (current?.uploads !== x.uploads || !sameTarget()) return;
  // 客户端已接管设置。用户在对话里更换模型后重试时，不再覆盖新的选择。
  if (x.set?.agent === 'agy') set(id, { set: null });
  if (!x.text.trim() && !current.files.length) {
    dropFirst(id);
    return;
  }
  try {
    const files = current.files.map((f) => {
      if (f.localPath) return f;
      if (!f.key) return { ...f, ...enqueueAttachment(x.uploads, f) };
      x.uploads.retry(f.key);
      return f;
    });
    set(id, { files });
    const tasks = await waitForUploads(x.uploads);
    const latest = items.get(id);
    if (latest?.uploads !== x.uploads || !sameTarget()) return;
    const ready = latest.files.map(f => attachmentState(f, tasks));
    const local = ready.some(f => f.localPath);
    if (local) {
      const reason = await checkLocalFiles(id, ready);
      if (items.get(id) !== latest || !sameTarget()) return;
      if (reason) return set(id, { state: 'failed', fail: { kind: 'send', localError: reason } });
    }
    if (x.skills.length) {
      const ok = await verifySkills(deviceApi(terminalDevice(id)), `/instances/${id}/chat/commands`, `/skills?instance=${encodeURIComponent(id)}`, x.agent, x.skills);
      if (items.get(id) !== latest || !sameTarget()) return;
      if (!ok) return set(id, { state: 'failed', fail: { kind: 'send', localError: 'chat.skill_changed' } });
    }
    const { images, docs } = attachmentPaths(ready, x.agent);
    if (!sameTarget()) return;
    x.receipt?.start?.();
    const r = await (local ? localApi : api).post(`/instances/${id}/chat/input`,
      { client_id: x.clientId, text: docs.length ? composeMessage(x.text, [], docs) : x.text, images },
      x.receipt ? { canSend: () => x.receipt.canWrite() && items.get(id)?.uploads === x.uploads } : undefined);
    x.receipt?.finish?.(r);
    if (r?.delivered === false) throw new Error('not_delivered');
    if (items.get(id)?.uploads !== x.uploads) return;
    set(id, { state: 'sent' });
    setTimeout(() => {
      const pending = items.get(id);
      if (pending?.state === 'sent' && pending.uploads === x.uploads) dropFirst(id);
    }, KEEP_SENT_MS);
  } catch (e) {
    if (x.receipt?.uncertain) x.receipt.fail(e);
    if (items.get(id)?.uploads !== x.uploads) return;
    set(id, { state: 'failed', fail: { kind: 'send', error: e } });
  }
}

// 回到草稿（没起来时“换个类型”）：带着原来的字、图片、项目，草稿页打开时取走
let back = null;

/** 草稿页打开时要放回去的（没有时 null）；用过后 clearDraftBack。分两步是因为严格模式下初始化会跑两次。 */
export const draftBack = () => back && (!back.current || back.current()) ? back.draft : null;
export function clearDraftBack(want, accepted) {
  if (!back || back.draft !== want) return;
  const { id, item } = back;
  back = null;
  if (accepted && items.get(id) === item) dropFirst(id);
}

/** 只取回输入。其他窗口可能正在使用这个会话，删除始终由用户显式操作。 */
export function backToDraft(id, inst) {
  const item = items.get(id);
  if (!canRecoverFirst(item) || (item.receipt && !item.receipt.canWrite(inst))) return false;
  // A different window may have written a new prompt while this one was
  // waiting to start. Keep the original in the failed session until it is
  // accepted by a draft for the same account, device, project and tool.
  if (item.sourceKey && hasDraftContent(formSnapshot(item.sourceKey))) return 'conflict';
  const x = item;
  const draft = {
    restoreKey: x.sourceKey,
    device: terminalDevice(id),
    quick: !!x?.quick,
    workdir: x?.quick || inst?.container ? '' : inst?.workdir ?? '',
    container: inst?.container ?? null,
    launch: inst?.launch,
    text: x?.original ?? x?.text ?? '',
    skills: x?.skills,
    files: x?.files.map((f) => f.file) ?? [],
  };
  back = { id, item, draft, current: x.receipt?.current };
  return true;
}
