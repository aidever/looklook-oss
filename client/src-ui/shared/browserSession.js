// A Facet launch can replace the live browser. Opening a viewer and starting a
// stopped profile are separate operations, including on older gateways.
export function profileServer(profile) {
  // A legacy gateway derives the destination for an unbound profile from
  // its sole server, but incorrectly reports it as stopped even if live.
  // Only the updated state endpoint resolves that binding before detection.
  return profile?.server || '';
}

export function profileState(profile, state) {
  if (!profile) return 'unknown';
  const server = profileServer(profile);
  if (!server || !state?.servers?.some(s => s.id === server && s.online === true)) return 'unknown';
  return ['running', 'starting', 'stopped'].includes(profile?.status) ? profile.status : 'unknown';
}

export function profileLabel(profile, state) {
  return { running: '运行中', starting: '启动中', stopped: '已停止', unknown: '状态未知' }[profileState(profile, state)];
}

function verifiedTarget(snapshot, id, server) {
  const profiles = snapshot?.profiles?.filter(p => p.id === id);
  if (!server || profiles?.length !== 1 || profileServer(profiles[0]) !== server) {
    throw new Error('浏览器配置已变更，请重新选择浏览器。');
  }
  const status = profileState(profiles[0], snapshot);
  if (status === 'unknown') throw new Error('无法核对浏览器状态，请检查服务器连接并刷新。');
  return { status, generation: profiles[0].generation, caps: snapshot.capabilities || {} };
}

// New viewers fit a portrait phone. The bridge keeps the existing display
// size when another window already has this profile open.
export function viewerResolution(width, height) {
  if (width > 0 && width <= 660 && height > width) {
    const rows = Math.round(720 * (height - 96) / width / 16);
    return { width: 720, height: Math.max(800, Math.min(1280, rows * 16)) };
  }
  return { width: 1280, height: 800 };
}

export async function operateProfile({ state, profile, action, read, post, valid, viewerRoot, resolution }) {
  const id = profile.id;
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(id)) throw new Error('无效的指纹配置。');
  const server = profileServer(profile);
  if (!server) throw new Error('无法核对浏览器所在服务器，请更新目标电脑上的看看并刷新。');
  const initial = profileState(profile, state);
  const path = '/browser/profiles/' + id;
  const fresh = await read();
  if (!fresh || !valid()) return;
  const { status, generation, caps } = verifiedTarget(fresh, id, server);
  const stopped = status === 'stopped';
  const target = { expected_server: server };
  if (Number.isSafeInteger(generation)) target.expected_generation = generation;
  if (action === 'stop' || action === 'restart') {
    if (stopped || initial !== 'running' || (profile.generation != null && profile.generation !== generation)) {
      throw new Error('浏览器状态已变更，请核对后再操作。');
    }
    await post(path + '/' + action, target);
    return { message: action === 'stop' ? '浏览器已停止' : '浏览器已重启', close: true };
  }
  if (stopped && initial !== 'stopped') {
    throw new Error('浏览器已停止。如需重新启动，请点击「启动」。');
  }
  if (action === 'start') {
    if (!stopped) return { message: '浏览器已在运行' };
    await post(path + '/start', target);
    return { message: '浏览器已启动' };
  }
  if (action !== 'view') throw new Error('无法识别浏览器操作。');
  const native = !!caps.native_window;
  if (!native && !caps.web_view) throw new Error('宿主机的网页画面未就绪，请检查桥接组件。');
  // Older Windows gateways call launch unconditionally, even if auto_start
  // is explicitly false. Avoid replacing a running window.
  if (native && !stopped && !caps.attach_running) {
    throw new Error('浏览器已运行。请切到已有的 Facet 窗口，或更新这台 Windows 电脑上的看看后再连接。');
  }
  const webBase = native ? null : viewerRoot(caps) + '/profiles/' + id + '/web/';
  let autoStart = stopped;
  if (stopped && !native && !caps.attach_running) {
    // Legacy web-session ignores launch failures. Start once, check the
    // actual state again and only attach. Never retry a failed write.
    await post(path + '/start', target);
    if (!valid()) return;
    const result = await read();
    if (!result || !valid()) return;
    const started = verifiedTarget(result, id, server);
    if (started.status === 'stopped' || started.caps.native_window || !started.caps.web_view) {
      throw new Error('尚未确认启动成功，请刷新核对后再连接。');
    }
    autoStart = false;
  }
  const res = await post(path + '/web-session', {
    ...target, ...(resolution || viewerResolution()), readonly: false, auto_start: autoStart,
  });
  if (!valid()) return;
  if (native && res?.native) return { message: '请在目标电脑的 Facet 窗口中查看' };
  // Derive the path from the checked profile. A server response must never
  // choose a different iframe origin, profile, or device.
  if (native || res?.native || !res?.session_id || res.web_base && res.web_base !== '/api' + path + '/web/') {
    throw new Error('画面与所选浏览器不匹配，请刷新重试。');
  }
  return { session: { profileId: id, server, webBase, sessionId: res.session_id } };
}
