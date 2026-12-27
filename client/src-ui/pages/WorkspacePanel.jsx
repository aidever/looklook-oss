import { saveExport } from '../shared/DownloadManager.jsx';
import { browserViewerRoot, browserViewerSource } from '../shared/api.js';
import Select from '../shared/Select.jsx';
import { useEffect, useRef, useState } from "react";
import { Button, Card, useConfirm } from "../shared/ui.jsx";
import "./WorkspacePanel.css";

const messages = {
  WORKSPACES_DISABLED:
    "此服务器没有启用工作空间。请使用包含工作空间脚本的 Facet，并以 --workspaces 启动。",
  STALE_VIEW: "工作空间状态已变化，请刷新后重试。",
  CONTROL_LOST: "控制权已经变化，请刷新。",
  RESOURCE_BUSY: "工作空间正忙或已达到并发与资源上限，请稍后重试。",
  BROWSER_STARTING: "页面还在加载，请稍后重试。",
  SCOPE_BLOCKED: "当前页面超出了授权范围。",
  RESULT_UNKNOWN: "无法确定操作结果。请核实页面状态，不要重复提交。",
  PAGE_PROTECTED: "此页面仍在使用或可能有未保存的内容，已保留页面。",
  PROFILE_CHANGED: "浏览器配置已变更，请重新选择浏览器。",
  ROLE_FORBIDDEN: "当前会话无权执行此操作。",
  UNSUPPORTED_ACTION: "当前后端暂不支持此工作空间操作。",
  BRIDGE_UNAVAILABLE:
    "宿主机未启用网页画面桥接（facet-web-bridge），无法建立实时画面。请检查桥接服务或改用原生 Facet 客户端。",
  BRIDGE_DEPS_MISSING:
    "宿主机缺少实时画面桥接依赖（Xvfb / facet-client / selkies），请安装后点击重新连接。",
  STREAM_UNAVAILABLE: "浏览器尚未提供工作区实时画面，请确认已安装配套版本的 Facet 浏览器。",
  WEB_SESSION_INACTIVE: "实时画面会话已断开，请点击重新连接。",
  UPSTREAM_NETWORK: "实时画面桥接网络不可达，请稍后重新连接。",
  MEDIA_UNAVAILABLE: "请先在当前页面播放未静音的同源音视频，再开启工作区声音。",
  PROFILE_NOT_FOUND: "未找到对应的浏览器配置。",
  LANE_REVOKED: "受管浏览器通道已撤销，所有输入和实时画面已切断。",
  MISSING_AUTHORITY: "缺少有效的拥有者授权票据，已拒绝启动。",
  PRIOR_ENROLLMENT_EXISTS: "检测到未核验的历史注册记录，请先人工核验后再启动。",
  LEASE_UNAVAILABLE: "无法获取工作空间独占锁，可能有其他实例正在运行。",
  WRITER_FREEZE_UNVERIFIED: "无法确认旧写入者已停止，已拒绝启动。",
  STOP_BARRIER_TRIPPED: "停止屏障已触发，当前通道拒绝启动。",
  FACET_SERVER_MISSING: "未检测到可用的 facet-server 可执行文件。",
  FACET_BROWSER_MISSING: "未检测到可用的 Facet 浏览器可执行文件。",
  INVALID_WORKSPACE_KEY: "工作空间标识不合法（仅允许字母、数字、下划线和连字符，1-64 位）。",
  TOMBSTONE_REMOVE_FAILED: "无法清除锁定标记文件，请检查目录权限。",
  WITNESS_PROBE_FAILED: "无法读取注册账本状态，已按安全策略拒绝启动。",
};

const SKIP = Symbol("skip");

function formatError(e, fallback) {
  if (e?.code && messages[e.code]) return messages[e.code];
  if (e?.message && e.message !== e?.code) return e.message;
  if (e?.code) return `${fallback}（${e.code}）`;
  return fallback;
}

function resolveWebBase(res, profileId, root) {
  const lease = res?.session_id;
  if (typeof lease !== "string" || !/^[A-Za-z0-9_-]{1,64}$/.test(lease))
    throw new Error("实时画面没有返回有效的工作空间连接标识");
  return `${root}/profiles/${encodeURIComponent(profileId)}/workspace-view/${encodeURIComponent(lease)}/web/`;
}

export default function WorkspacePanel({ client, device, capabilities, servers, profiles, defaultId }) {
  const targets = [
    ...servers.map((s) => ({
      id: "@" + s.id,
      name: (s.name || s.address) + " · 默认浏览器",
    })),
    ...profiles
      .filter((p) => p.status === "running")
      .map((p) => ({ id: p.id, name: p.name || p.id })),
  ];
  const [choice, setChoice] = useState(() =>
    defaultId ?? (targets.length === 1 ? targets[0].id : ""),
  );
  const target = targets.find((t) => t.id === choice);
  return (
    <div className="facet-workspace">
      <div className="fw-row">
        <strong>AI 工作空间</strong>
        <Select
          value={target?.id || ""}
          onChange={(e) => setChoice(e.target.value)}
          aria-label="工作空间浏览器"
        >
          <option value="">选择已启用 --workspaces 的浏览器</option>
          {targets.map((t) => (
            <option key={t.id} value={t.id}>
              {t.name}
            </option>
          ))}
        </Select>
      </div>
      <p className="fw-note">
        打开空间后会建立持续实时浏览器画面，可直接使用画面内的浏览器地址栏与标签页。同一浏览器内的空间共享网站登录状态；观看或切换空间不会接管
        AI 控制权，需要亲自操作时请点击「接管」。实时画面会占用桥接与渲染资源，切换空间或关闭面板后会自动关闭连接以释放资源。
      </p>
      {target && (
        <Workspace key={target.id} client={client} profileId={target.id} device={device} capabilities={capabilities} />
      )}
    </div>
  );
}

function Workspace({ client, profileId, device, capabilities }) {
  const [limits, setLimits] = useState(null);
  const [resources, setResources] = useState(null);
  const [spaces, setSpaces] = useState([]);
  const [selected, setSelected] = useState("");
  const [meta, setMeta] = useState(null);
  const [viewSession, setViewSession] = useState(null);
  const [healthWarning,setHealthWarning] = useState("");
  const [viewStatus, setViewStatus] = useState("idle");
  const [viewError, setViewError] = useState("");
  const [viewAttempt, setViewAttempt] = useState(0);
  const [url, setUrl] = useState("");
  const [error, setError] = useState("");
  const [ticket, setTicket] = useState("");
  const [busy, setBusy] = useState(false);

  const pending = useRef(false);
  const generation = useRef(0);
  const spacesRef = useRef(spaces);
  spacesRef.current = spaces;
  const viewGenRef = useRef(0);
  const activeViewRef = useRef(null);
  const closePromiseRef = useRef(Promise.resolve());
  const frameWrapRef = useRef(null);

  const active = spaces.find((s) => s.ws === selected);
  const human = active?.owner === "human";
  const activeMeta = meta && active && meta.ws === active.ws ? meta : null;
  const endpoint =
    "/browser/profiles/" + encodeURIComponent(profileId) + "/workspace";
  const post = (body) => client.post(endpoint, body);

  useEffect(() => {
    if (!ticket) return;
    const timer = setTimeout(() => setTicket(""), 120000);
    return () => clearTimeout(timer);
  }, [ticket]);

  useEffect(() => {
    setHealthWarning("");
    if (!selected) {
      setViewSession(null);
      setViewStatus("idle");
      setViewError("");
      return;
    }

    let cancelled = false;
    const seq = ++viewGenRef.current;
    const row = spacesRef.current.find((s) => s.ws === selected);
    const reqWs = selected;
    const reqEpoch = row?.epoch;
    let viewerRoot;

    const closeBridge = (ws, sessionId) => {
      const payload = { op: "view_close", ws };
      if (sessionId) payload.session_id = sessionId;
      try {
        return Promise.resolve(client.post(endpoint, payload)).catch(() => {});
      } catch {
        return Promise.resolve();
      }
    };

    setViewSession(null);
    setViewStatus("connecting");
    setViewError("");

    Promise.resolve(closePromiseRef.current)
      .catch(() => {})
      .then(() => {
        if (cancelled || seq !== viewGenRef.current) return SKIP;
        viewerRoot = browserViewerRoot(device, capabilities);
        return client.post(endpoint, {
          op: "view",
          ws: reqWs,
          epoch: reqEpoch,
        });
      })
      .then((res) => {
        if (res === SKIP) return;
        const sessionId = typeof res?.session_id === "string" ? res.session_id : "";
        if (cancelled || seq !== viewGenRef.current) {
          closeBridge(reqWs, sessionId);
          return;
        }
        const webBase = resolveWebBase(res, profileId, viewerRoot);
        const wsPath = typeof res?.ws_path === "string" ? res.ws_path : "";
        activeViewRef.current = { ws: reqWs, sessionId };
        setViewSession({
          ws: reqWs,
          webBase,
          wsPath,
          sessionId,
        });
        setViewStatus("connected");
        setViewError("");
      })
      .catch((e) => {
        if (cancelled || seq !== viewGenRef.current) return;
        setViewSession(null);
        setViewStatus("error");
        setViewError(formatError(e, "无法建立实时画面连接"));
      });

    return () => {
      cancelled = true;
      viewGenRef.current++;
      const live = activeViewRef.current;
      if (live && live.ws === reqWs) {
        activeViewRef.current = null;
        closePromiseRef.current = closeBridge(live.ws, live.sessionId);
      }
    };
  }, [client, profileId, endpoint, selected, viewAttempt, device, capabilities?.viewer_rtc]);

  useEffect(() => {
    if (!viewSession) return;
    let live = true;
    let checking = false;
    const timer = setInterval(async () => {
      if (checking) return;
      checking = true;
      try {
        const {ws,sessionId} = viewSession;
        let expired = false;
        try {
          await client.post(endpoint, {op:"view_touch", session_id:sessionId});
        } catch (e) {
          if (e?.code !== "WEB_SESSION_INACTIVE") throw e;
          expired = true;
        }
        if (!live || pending.current) return;
        // A bridge can outlive Gecko. Check window identity without taking a screenshot.
        const status = await client.post(endpoint, {op:"list"});
        if (!live || pending.current || activeViewRef.current?.sessionId !== sessionId) return;
        if (!Array.isArray(status?.spaces)) throw Error("工作区列表暂时不可用");
        setHealthWarning("");
        const rows = status.spaces;
        const current = rows.find(row => row.ws === ws);
        const previous = spacesRef.current.find(row => row.ws === ws);
        setLimits(status?.limits || null);
        setResources(status.resources || null);
        if (current) setSpaces(rows);
        if (current && !expired) {
          setViewStatus("connected");
          setViewError("");
        }
        if (!current) {
          const matches = rows.filter(row => row.restored_from === ws);
          if (matches.length === 1 && matches[0].owner === "human" && !matches[0].has_agent)
            await request("list", {}, ws, status);
          else {
            setViewStatus("error");
            setViewError("原窗口暂时不可用，正在等待浏览器恢复。也可以刷新后选择窗口。");
          }
        } else if (expired) {
          setViewAttempt(n => n+1);
        } else if (current.epoch !== previous?.epoch || current.origin !== previous?.origin ||
                   current.download_id !== previous?.download_id) {
          await request("list", {}, ws, status);
        }
      } catch (e) {
        if (!live) return;
        // A control-channel error does not invalidate a live video connection.
        setHealthWarning(formatError(e, "连接状态暂时无法确认，稍后会自动重试。"));
      } finally {
        checking = false;
      }
    }, 30000);
    return () => { live = false; clearInterval(timer); };
  }, [client, endpoint, viewSession]);

  async function request(op, extra = {}, pick = selected, knownList = null) {
    if (pending.current) return;
    const seq = ++generation.current;
    pending.current = true;
    setBusy(true);
    setError("");
    setTicket("");
    try {
      if (op !== "list") {
        const body =
          op === "create"
            ? { op, ...extra }
            : { op, ws: active?.ws, epoch: active?.epoch, ...extra };
        const result = await post(body);
        if (seq !== generation.current) return;
        if (op === "grant") {
          setTicket(result.ticket);
          return;
        }
        if (op === "create") {
          pick = result.ws;
          setUrl("");
        }
        if (op === "close") {
          pick = "";
          setSelected("");
          setMeta(null);
        }
      }
      const listRes = knownList || await post({ op: "list" });
      if (seq !== generation.current) return;
      const next = Array.isArray(listRes?.spaces) ? listRes.spaces : [];
      setSpaces(next);
      setLimits(listRes?.limits || null);
      setResources(listRes?.resources || null);
      setCanListen(listRes?.capabilities?.includes("media_audio") === true);
      const restored = pick ? next.filter((s) => s.restored_from === pick) : [];
      const row = next.find((s) => s.ws === pick) ||
        (restored.length === 1 && restored[0].owner === "human" && !restored[0].has_agent
          ? restored[0] : null);
      const nextWs = row?.ws || "";
      if (nextWs !== selected) setMeta(null);
      setSelected(nextWs);
      if (row) {
        try {
          const info = await post({
            op: "observe",
            ws: row.ws,
            epoch: row.epoch,
          });
          if (seq === generation.current && info) {
            setMeta({
              ws: row.ws,
              uploadOrigin: info.url ? new URL(info.url).origin : row.origin,
              title: info.title || "",
              rev: info.rev,
              files: Array.isArray(info.nodes) ? info.nodes.filter(n => n.role === "file") : [],
              download: info.download,
              url: info.url || "",
              tabs: Array.isArray(info.tabs) ? info.tabs : [],
            });
          }
        } catch {
          // Semantic metadata is best-effort; keep realtime iframe unaffected.
        }
      } else {
        setMeta(null);
      }
    } catch (e) {
      if (seq === generation.current) {
        setError(formatError(e, "工作空间操作失败"));
      }
    } finally {
      if (seq === generation.current) {
        pending.current = false;
        setBusy(false);
      }
    }
  }

  useEffect(() => {
    request("list");
    return () => {
      generation.current++;
      pending.current = false;
    };
  }, [client, profileId]);

  const [audioLease, setAudioLease] = useState(null);
  const [audioBusy, setAudioBusy] = useState(false);
  const [canListen, setCanListen] = useState(false);

  useEffect(() => {
    if (!audioLease) return;
    const { ws, epoch, renew } = audioLease;
    if (ws !== selected || epoch !== active?.epoch || !human || !viewSession) {
      setAudioLease(null);
      return;
    }
    let stopped = false;
    const timer = setInterval(async () => {
      try {
        const result = await client.post(endpoint, {
          op:"media_audio", ws, epoch, renew, enabled:true,
        });
        if (!stopped && !result.audio) setAudioLease(null);
      } catch {
        if (!stopped) setAudioLease(null);
      }
    }, 30000);
    return () => {
      stopped = true;
      clearInterval(timer);
      client.post(endpoint, {op:"media_audio",ws,epoch,renew,enabled:false}).catch(() => {});
    };
  }, [audioLease, client, endpoint, selected, active?.epoch, human, viewSession]);

  async function toggleAudio() {
    if (!human || !viewSession || audioBusy) return;
    if (audioLease) {
      setAudioLease(null);
      return;
    }
    const scope = {ws:active.ws, epoch:active.epoch};
    const sessionId = viewSession.sessionId;
    setAudioBusy(true);
    setError("");
    try {
      const result = await post({op:"media_audio", ...scope, enabled:true});
      if (!result.audio || !result.renew) throw Error("媒体声音不可用。");
      if (activeViewRef.current?.sessionId !== sessionId) {
        await post({op:"media_audio", ...scope, enabled:false, renew:result.renew});
        return;
      }
      setAudioLease({...scope, renew:result.renew});
    } catch (e) {
      setError(formatError(e, "开启媒体声音失败"));
    } finally {
      setAudioBusy(false);
    }
  }

  async function transferFile(node, file) {
    if (!human || !activeMeta || pending.current) return;
    const scope = { ws: active.ws, epoch: active.epoch };
    const seq = ++generation.current;
    const current = () => generation.current === seq;
    const chunk = 32768;
    const limit = 8 * 1024 * 1024;
    let id;
    pending.current = true;
    setBusy(true);
    setError("");
    let done = false;
    try {
      if (file) {
        if (file.size > limit) throw Error("单个文件不能超过 8 MiB。");
        const start = await post({ ...scope, op: "upload_begin", name: file.name,
          size: file.size, rev: activeMeta.rev, ref: node.ref });
        id = start.transfer;
        for (let offset = 0; offset < file.size; offset += chunk) {
          const bytes = new Uint8Array(await file.slice(offset, offset + chunk).arrayBuffer());
          if (!current()) return;
          const result = await post({ ...scope, op: "upload_chunk", id, offset,
            data: btoa(String.fromCharCode(...bytes)) });
          if (result.offset !== offset + bytes.length) throw Error("文件分块未确认，请重新选择文件。");
        }
        if (!current()) return;
        await post({ ...scope, op: "upload_commit", id });
        id = null;
      } else {
        const d = activeMeta.download;
        if (!Number.isInteger(d.size) || d.size < 0 || d.size > limit) throw Error("下载大小超出限制。");
        const parts = [];
        for (let offset = 0; offset < d.size; offset += chunk) {
          const result = await post({ ...scope, op: "download_read", id:d.id, offset });
          if (!current()) return;
          const bytes = Uint8Array.from(atob(result.data), c => c.charCodeAt(0));
          if (bytes.length !== Math.min(chunk,d.size-offset)) throw Error("接收到的文件不完整。");
          parts.push(bytes);
        }
        saveExport(new Blob(parts, { type: "application/octet-stream" }), d.name);
      }
      done = true;
    } catch (e) {
      if (current()) setError(formatError(e,"文件传输失败，请刷新页面状态"));
    } finally {
      if (id) post({...scope, op:"upload_cancel", id}).catch(() => {});
      if (current()) {
        pending.current = false;
        setBusy(false);
        if (done && file) request("list");
      }
    }
  }

  const confirm = useConfirm();
  async function confirmAction(title, body) {
    const seq = generation.current;
    return await confirm({ title, body, danger: true }) && seq === generation.current;
  }

  async function grant() {
    if (
      await confirmAction("允许 AI 操作此页面？",
        "允许持有配对码的本人 AI 会话读取和操作 " +
          active.origin +
          "，包括使用当前登录身份。授权最长 15 分钟。请勿用于敏感页面。",
      )
    ) {
      request("grant", { origin: active.origin });
    }
  }

  async function closeSpace() {
    if (
      await confirmAction("关闭此空间及其中的页面？", "未保存的修改可能丢失。")
    ) {
      request("close");
    }
  }

  function reconnectView() {
    if (!selected) return;
    setViewAttempt((n) => n + 1);
  }

  function enterFullscreen() {
    const el = frameWrapRef.current;
    if (el?.requestFullscreen) el.requestFullscreen().catch(() => {});
  }

  return (
    <>
      <form
        className="fw-row"
        onSubmit={(e) => {
          e.preventDefault();
          try {
            const u = new URL(url.trim());
            if (
              !["http:", "https:"].includes(u.protocol) ||
              u.username ||
              u.password
            ) {
              throw Error();
            }
            request("create", { url: u.href });
          } catch {
            setError("请输入有效的 HTTP 或 HTTPS 网址。");
          }
        }}
      >
        <input
          type="url"
          required
          placeholder="https://example.org"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
          aria-label="新空间网址"
        />
        <Button type="submit" disabled={busy} variant="primary">
          新建空间
        </Button>
        <Button
          type="button"
          disabled={busy}
          variant="ghost"
          onClick={() => request("list")}
        >
          刷新
        </Button>
      </form>

      <div className="fw-row">
        {spaces.map((s, i) => (
          <Button
            key={s.ws}
            disabled={busy}
            variant={s.ws === selected ? "primary" : "ghost"}
            onClick={() => request("list", {}, s.ws)}
          >
            {i + 1} · {s.origin || "加载中"} ·{" "}
            {s.owner === "agent" ? "AI" : "人工"}
            {s.power?.state === "sleeping" ? " · 休眠中" : s.power?.state === "pinned" ? " · 保持运行" : ""}
          </Button>
        ))}
      </div>

      {Number.isFinite(resources?.pss_bytes) && (
        <details className="fw-note">
          <summary>浏览器服务{resources.pss_complete ? " PSS" : " 估算内存"} {Math.round(resources.pss_bytes / 1048576)} MiB</summary>
          服务预算 {Math.round(resources.budget_bytes / 1048576)} MiB，已预留 {Math.round(resources.reserved_bytes / 1048576)} MiB，可分配 {Math.floor(resources.available_bytes / 1048576)} MiB。统计包括服务端和浏览器子进程，网页观看端单独占用内存。
        </details>
      )}
      {limits?.pressure > 0 && (
        <p role="status">
          {limits.pressure === 2
            ? "内存紧张，暂缓新建工作空间和标签页。已有页面可继续操作。"
            : `内存占用较高，暂时限制为 ${limits.spaces} 个工作空间，每个空间 ${limits.tabs} 个标签页。`}
        </p>
      )}
      {active?.restored_from && active.owner === "human" && !active.has_agent && (
        <p role="status">已恢复浏览器窗口。请核对页面进度，需要 AI 继续时请重新配对。</p>
      )}
      {healthWarning && <p role="status">{healthWarning}</p>}
      {error && <p role="alert">{error}</p>}
      {busy && <p role="status">正在更新工作空间…</p>}

      {!active && !busy && (
        <p className="fw-empty">
          {spaces.length === 0
            ? "暂无工作空间。输入 HTTP/HTTPS 网址后点击「新建空间」开始使用。"
            : "点击上方工作空间即可打开实时浏览器画面（仅观看，不会接管 AI）。"}
        </p>
      )}

      {active && (
        <Card className="fw-viewer-card">
          <div className="fw-row fw-head">
            <div className="fw-title-group">
              <strong>{activeMeta?.title || active.origin || "工作空间"}</strong>
              <span
                className={
                  human
                    ? "fw-badge fw-badge-human"
                    : "fw-badge fw-badge-agent"
                }
              >
                {human ? "人工控制" : "AI 控制 · 仅观看"}
              </span>
            </div>
            <div className="fw-actions">
              {active.power && human && (
                <Button disabled={busy} variant="ghost"
                  onClick={() => request("power", { mode: active.power.state === "pinned" ? "auto" : "keep" })}>
                  {active.power.state === "pinned" ? "恢复自动休眠" : "保持运行"}
                </Button>
              )}
              {!human && (
                <Button
                  disabled={busy}
                  variant="primary"
                  onClick={() => request("takeover")}
                >
                  接管
                </Button>
              )}
              {canListen && human && viewSession && (
                <Button disabled={busy || audioBusy} variant="ghost" onClick={toggleAudio}>
                  {audioLease ? "关闭媒体声音" : "开启媒体声音"}
                </Button>
              )}
              {human && active.has_agent && (
                <Button
                  disabled={busy}
                  variant="secondary"
                  onClick={() => request("resume")}
                >
                  交还 AI
                </Button>
              )}
              {human && !active.has_agent && (
                <Button
                  disabled={busy || !active.origin}
                  variant="secondary"
                  onClick={grant}
                >
                  授权 AI
                </Button>
              )}
              {(active.has_agent || human) && (
                <Button
                  disabled={busy}
                  variant="ghost"
                  onClick={() => request("revoke", { revoke_viewers: true })}
                >
                  撤销并切断画面
                </Button>
              )}
              <Button
                disabled={viewStatus === "connecting"}
                variant="ghost"
                onClick={reconnectView}
              >
                重新连接画面
              </Button>
              {viewSession && (
                <Button variant="ghost" onClick={enterFullscreen}>
                  全屏
                </Button>
              )}
              <Button disabled={busy} variant="danger" onClick={closeSpace}>
                关闭空间
              </Button>
            </div>
          </div>

          {human && activeMeta && (activeMeta.files.length > 0 || activeMeta.download) && (
            <div className="fw-row">
              {activeMeta.files.map((node, index) => (
                <label key={node.ref}>
                  上传至 {activeMeta.uploadOrigin} · {node.name || `文件框 ${index+1}`}（≤ 8 MiB）
                  <input type="file" disabled={busy} onChange={(event) => {
                    const file = event.target.files?.[0];
                    event.target.value = "";
                    if (file) transferFile(node, file);
                  }} />
                </label>
              ))}
              {activeMeta.download && (
                <Button disabled={busy} variant="secondary" onClick={() => transferFile()}>
                  保存到本机 · {activeMeta.download.name}
                </Button>
              )}
            </div>
          )}

          <p className="fw-status-bar">
            {human
              ? "人工控制中：请直接在下方实时浏览器画面内使用地址栏、标签页与页面交互。"
              : "AI 控制中：当前为只读实时观看，浏览画面不会接管 AI；点击「接管」后服务端会即时更新输入权限，无需重建画面。"}
          </p>

          {(activeMeta?.url || (activeMeta?.tabs?.length ?? 0) > 0) && (
            <div className="fw-meta">
              {activeMeta.url && (
                <span className="fw-meta-url" title={activeMeta.url}>
                  {activeMeta.url}
                </span>
              )}
              {activeMeta.tabs.length > 0 && (
                <ul className="fw-tabs" aria-label="工作空间标签页">
                  {activeMeta.tabs.map((t) => (
                    <li
                      key={t.id}
                      className={t.active ? "fw-tab fw-tab-active" : "fw-tab"}
                    >
                      <span title={t.title}>{t.title || "标签页"}{t.dormant ? " · 已卸载" : ""}</span>
                      {active.power && human && !active.has_agent && !t.active && !t.dormant && t.document && (
                        <Button disabled={busy || active.power.state === "pinned"} variant="ghost"
                          aria-label={(t.reclaimable ? "保留后台页 " : "允许回收后台页 ") + (t.title || t.id)}
                          onClick={async () => {
                            if (!t.reclaimable && !(await confirmAction("内存紧张时允许卸载这个后台页？", "重新打开时会刷新，页面临时状态可能丢失。"))) return;
                            request("power", {mode:t.reclaimable ? "protect" : "allow_reclaim", tab:t.id, document:t.document});
                          }}>
                          {t.reclaimable ? "取消回收" : "允许回收"}
                        </Button>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}

          {ticket && (
            <div className="fw-ticket">
              仅将一次性配对码发给信任的本人 LookLook 会话，使用 browser_attach
              连接。两分钟内有效。
              <code>{ticket}</code>
              <Button variant="ghost" onClick={() => setTicket("")}>
                隐藏
              </Button>
            </div>
          )}

          <div className="fw-stage" ref={frameWrapRef}>
            {viewStatus === "error" ? (
              <div className="fw-stage-state" role="alert">
                <strong>实时画面连接失败</strong>
                <p>{viewError}</p>
                <Button variant="primary" onClick={reconnectView}>
                  重新连接画面
                </Button>
              </div>
            ) : viewSession ? (
              <iframe
                key={viewSession.sessionId || viewSession.webBase}
                className="fw-frame"
                src={browserViewerSource(viewSession.webBase)}
                title={`工作空间实时画面 · ${active.origin || active.ws}`}
                allow="clipboard-read; clipboard-write; autoplay; fullscreen"
                onError={() => {
                  setViewStatus("error");
                  setViewError("实时画面加载失败，请点击重新连接画面。");
                }}
              />
            ) : (
              <div className="fw-stage-state" role="status">
                <strong>正在建立实时画面连接…</strong>
                <p>
                  连接就绪后将直接显示实时浏览器画面；切换空间或关闭面板时会自动释放桥接资源。
                </p>
              </div>
            )}
          </div>
        </Card>
      )}
    </>
  );
}
