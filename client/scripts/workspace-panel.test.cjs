const { JSDOM } = require(process.env.LOOKLOOK_TEST_JSDOM || "jsdom");
const dom = new JSDOM('<div id="root"></div>', { url: "http://localhost/" });
global.window = dom.window;
global.document = window.document;
global.navigator = window.navigator;
global.localStorage = window.localStorage;
global.IS_REACT_ACT_ENVIRONMENT = true;
const React = require("react"),
  { act } = React;
const { createRoot } = require("react-dom/client");
const Widget = require(
  process.env.LOOKLOOK_TEST_WIDGET || "../widget.cjs",
).default;
const assert = require("node:assert/strict");

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function flush() {
  for (let i = 0; i < 8; i++) {
    await Promise.resolve();
  }
}

const intervals = new Map();
let nextTimer = 1;
global.setInterval = (fn, ms) => { const id = nextTimer++; intervals.set(id, {fn, ms}); return id; };
global.clearInterval = (id) => intervals.delete(id);
const calls = [];
let limits;
let listUnavailable=false;
let spaces = [
  {
    power: {state:"active"},
    ws: "A",
    epoch: 1,
    origin: "https://example.org",
    owner: "human",
    has_agent: false,
  },
  {
    ws: "B",
    epoch: 1,
    origin: "https://second.example",
    owner: "human",
    has_agent: false,
  },
];

let nextViewHandlers = {};
function setViewHandler(ws, fn) {
  nextViewHandlers[ws] = fn;
}

const client = {
  post: async (url, body) => {
    assert.equal(url, "/browser/profiles/%40s1/workspace");
    calls.push({ ...body });
    if (body.op === "list") {
      if(listUnavailable)throw Error("temporary list failure");
      return { capabilities:["media_audio"], limits, spaces: spaces.map((s) => ({ ...s })) };
    }
    if (body.op === "power") {
      const s=spaces.find(row=>row.ws===body.ws);
      assert.equal(body.epoch,s.epoch);
      if (body.mode==="keep" || body.mode==="auto") s.power.state=body.mode==="keep"?"pinned":"active";
      return s;
    }
    if (body.op === "observe") {
      assert.equal(
        "image" in body,
        false,
        "observe must not request image",
      );
      return {
        title: body.ws === "A" ? "Fixture A" : "Fixture B",
        url:
          body.ws === "A"
            ? "https://example.org/app"
            : "https://second.example/page",
        tabs: [
          {id:"older",document:"314",title:"Background",active:false},
          {
            id: `tab-${body.ws}`,
            title: body.ws === "A" ? "Home" : "Docs",
            active: true,
          },
        ],
        png: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
        nodes: [{ role: "button", ref: "e0", name: "Save" },
          {role:"file", ref:"e1", name:"Attach"}],
        download:{name:"proof.bin",id:"download-1",size:3},
        rev: "revision",
      };
    }
    if (body.op === "media_audio") return {audio:body.enabled, renew:"media-1"};
    if (body.op === "upload_begin") {
      assert.equal(body.ref,"e1");
      assert.equal(body.rev,"revision");
      return {transfer:"upload-1"};
    }
    if (body.op === "upload_chunk") {
      assert.equal(body.id,"upload-1");
      return {offset:body.offset+atob(body.data).length};
    }
    if (body.op === "upload_commit") return {execution:"applied"};
    if (body.op === "download_read") return {data:"YWJj"};
    if (body.op === "view") {
      const handler = nextViewHandlers[body.ws];
      assert(handler, `unexpected view op for ${body.ws}`);
      return await handler(body);
    }
    if (body.op === "view_touch") return {active:true};
    if (body.op === "view_close") {
      return { ok: true };
    }
    if (body.op === "grant") {
      const target = spaces.find((s) => s.ws === body.ws);
      assert(target, "grant target missing");
      assert.equal(body.origin, target.origin);
      assert.equal(body.epoch, target.epoch);
      return { ticket: "ABCD" };
    }
    if (body.op === "takeover") {
      spaces = spaces.map((s) =>
        s.ws === body.ws
          ? { ...s, epoch: s.epoch + 1, owner: "human" }
          : s,
      );
      return spaces.find((s) => s.ws === body.ws);
    }
    if (body.op === "resume") {
      spaces = spaces.map((s) =>
        s.ws === body.ws
          ? { ...s, epoch: s.epoch + 1, owner: "agent" }
          : s,
      );
      return spaces.find((s) => s.ws === body.ws);
    }
    if (body.op === "revoke") {
      spaces = spaces.map((s) =>
        s.ws === body.ws
          ? { ...s, epoch: s.epoch + 1, owner: "human", has_agent: false }
          : s,
      );
      return spaces.find((s) => s.ws === body.ws);
    }
    if (body.op === "close") {
      spaces = spaces.filter((s) => s.ws !== body.ws);
      return { ok: true };
    }
    throw new Error(`unexpected op: ${body.op}`);
  },
};

window.confirm = () => true;

const click = async (text) => {
  const btn = [...document.querySelectorAll("button")].find((b) =>
    b.textContent.includes(text),
  );
  assert(btn && !btn.disabled, `missing or disabled button: ${text}`);
  await act(async () => {
    btn.click();
    await flush();
  });
};

(async () => {
  const root = createRoot(document.querySelector("#root"));
  await act(async () => {
    root.render(
      React.createElement(Widget, {
        client,
        profiles: [],
        servers: [{ id: "s1", name: "local" }],
      }),
    );
    await flush();
  });

  // 1. UI guidance explains continuous realtime viewing, shared login, non-takeover viewing, and resources.
  const intro = document.body.textContent;
  assert(intro.includes("实时"), "should explain realtime viewing");
  assert(intro.includes("共享网站登录状态"), "should explain shared login");
  assert(intro.includes("不会接管"), "should explain viewing does not take control");
  assert(intro.includes("资源"), "should explain bridge/render resources");
  assert(!intro.includes("按需截图"), "must not describe on-demand screenshots");

  // 2. Selecting workspace A starts op=view with ws+epoch, mounts realtime iframe, renders no img/png or semantic forms.
  setViewHandler("A", (body) => {
    assert.equal(body.ws, "A");
    assert.equal(body.epoch, 1);
    return {
      web_base: "/api/browser/profiles/%40s1/workspace-view/sess-a-1/web/",
      ws_path: "/api/browser/profiles/%40s1/workspace-view/sess-a-1/web/ws",
      session_id: "sess-a-1",
    };
  });
  await click("example.org");

  const frameA = document.querySelector("iframe");
  assert(frameA, "expected realtime iframe for workspace A");
  assert.equal(frameA.getAttribute("src"), "/api/browser/profiles/%40s1/workspace-view/sess-a-1/web/");
  assert(frameA.getAttribute("allow").includes("fullscreen"));
  const heartbeat = [...intervals.values()].find(t => t.ms === 30000);
  assert(heartbeat, "active viewer must keep its bridge alive without capture polling");
  await act(async () => { heartbeat.fn(); await flush(); });
  assert(calls.some(c => c.op === "view_touch" && c.session_id === "sess-a-1"));
  listUnavailable=true;
  await act(async () => {await heartbeat.fn();await flush();});
  assert.equal(document.querySelector("iframe"),frameA);
  assert(document.body.textContent.includes("temporary list failure"));
  listUnavailable=false;
  await act(async () => {await heartbeat.fn();await flush();});
  assert(!document.body.textContent.includes("temporary list failure"));
  assert.equal(document.querySelectorAll("img").length, 0, "must never render img");
  assert(!document.body.innerHTML.includes("data:image/png"), "must never render png");
  assert(document.body.textContent.includes("Fixture A"));
  assert(document.body.textContent.includes("Home"));

  const buttonTexts = [...document.querySelectorAll("button")].map(
    (b) => b.textContent,
  );
  assert(!buttonTexts.includes("Save"), "semantic node buttons must be removed");
  assert(!buttonTexts.includes("上滚"), "semantic scroll controls must be removed");
  assert(!buttonTexts.includes("前往"), "semantic navigate controls must be removed");

  await click("保持运行");
  await click("恢复自动休眠");
  window.confirm=()=>true;
  await click("允许回收");
  assert(calls.some(c=>c.op==="power" && c.mode==="allow_reclaim" && c.document==="314" && c.tab==="older"));
  assert.equal(document.querySelector("iframe"),frameA);
  await click("开启媒体声音");
  assert(document.body.textContent.includes("关闭媒体声音"));
  await click("关闭媒体声音");
  assert(calls.some(c => c.op==="media_audio" && !c.enabled && c.renew==="media-1"));
  const fileInput = document.querySelector('input[type="file"]');
  assert(fileInput);
  const file = new Blob([new Uint8Array(32771)]);
  Object.defineProperty(file, "name", {value:"test.bin"});
  Object.defineProperty(fileInput, "files", {value:[file]});
  await act(async () => {
    fileInput.dispatchEvent(new window.Event("change", {bubbles:true}));
    await new Promise(resolve => setTimeout(resolve,50));
    await flush();
  });
  assert.deepEqual(calls.filter(c => c.op==="upload_chunk").map(c=>c.offset),[0,32768]);
  assert(calls.some(c => c.op==="upload_commit" && c.id==="upload-1"));
  let saved;
  window.HTMLAnchorElement.prototype.click = function () { saved=this.download; };
  const timeout = global.setTimeout;
  global.setTimeout = (fn,ms,...args) => ms===30000 ? fn() : timeout(fn,ms,...args);
  await click("保存到本机");
  global.setTimeout = timeout;
  assert.equal(saved,"proof.bin");
  assert.equal(document.querySelector("iframe"),frameA);

  // 3. Adapted grant / refresh / takeover / resume / revoke flow keeps the exact same iframe across epoch updates.
  const viewCountBeforeControlOps = calls.filter((c) => c.op === "view").length;
  const closeCountBeforeControlOps = calls.filter(
    (c) => c.op === "view_close",
  ).length;
  assert.equal(viewCountBeforeControlOps, 1);
  assert.equal(closeCountBeforeControlOps, 0);

  const grantBtn = [...document.querySelectorAll("button")].find((b) =>
    b.textContent.includes("授权 AI"),
  );
  assert(grantBtn && !grantBtn.disabled);
  await act(async () => {
    grantBtn.click();
    grantBtn.click();
    await flush();
  });
  assert.equal(
    calls.filter((c) => c.op === "grant").length,
    1,
    "double click on grant must deduplicate",
  );
  assert(document.body.textContent.includes("ABCD"));
  assert.equal(document.querySelector("iframe"), frameA);

  spaces = spaces.map((s) =>
    s.ws === "A" ? { ...s, epoch: 2, owner: "agent", has_agent: true } : s,
  );
  await click("刷新");
  assert(!document.body.textContent.includes("ABCD"));
  assert.equal(document.querySelector('input[type="file"]'),null);
  assert.equal(
    document.querySelector("iframe"),
    frameA,
    "iframe must remain mounted across epoch refresh",
  );

  await click("接管");
  assert.equal(
    document.querySelector("iframe"),
    frameA,
    "iframe must remain mounted across takeover",
  );

  await click("交还 AI");
  assert.equal(
    document.querySelector("iframe"),
    frameA,
    "iframe must remain mounted across resume",
  );

  await click("撤销");
  assert.equal(
    document.querySelector("iframe"),
    frameA,
    "iframe must remain mounted across revoke",
  );
  assert.equal(
    calls.filter((c) => c.op === "view").length,
    viewCountBeforeControlOps,
    "epoch/control updates must not re-start op=view",
  );
  assert.equal(
    calls.filter((c) => c.op === "view_close").length,
    closeCountBeforeControlOps,
    "epoch/control updates must not call view_close",
  );

  // 4. Switching to workspace B closes A's bridge and opens B using workspace-scoped URL even when web_base is absent.
  setViewHandler("B", (body) => {
    assert.equal(body.ws, "B");
    assert.equal(body.epoch, 1);
    return {
      ws_path: "/api/browser/profiles/%40s1/web/ws",
      session_id: "sess-b-1",
    };
  });
  await click("second.example");

  const closeAIdx = calls.findIndex(
    (c) => c.op === "view_close" && c.ws === "A" && c.session_id === "sess-a-1",
  );
  const viewBIdx = calls.findIndex((c) => c.op === "view" && c.ws === "B");
  assert(closeAIdx !== -1, "switching away from A must call view_close");
  assert(viewBIdx > closeAIdx, "view_close for A must precede new view for B");
  const frameB = document.querySelector("iframe");
  assert(frameB);
  assert.equal(
    frameB.getAttribute("src"),
    "/api/browser/profiles/%40s1/workspace-view/sess-b-1/web/",
    "iframe must remain scoped to its returned viewer lease",
  );

  // 5. Stale async op=view resolution after switching workspaces must not overwrite iframe and must close leaked bridge.
  const staleViewA = deferred();
  setViewHandler("A", () => staleViewA.promise);
  await click("example.org");
  assert.equal(
    document.querySelector("iframe"),
    null,
    "should show connecting state while op=view is pending",
  );
  assert.equal(calls.filter((c) => c.op === "view" && c.ws === "A").length, 2);

  setViewHandler("B", () => ({
    web_base: "/api/browser/profiles/%40s1/workspace-view/sess-b-2/web/",
    ws_path: "/api/browser/profiles/%40s1/workspace-view/sess-b-2/web/ws",
    session_id: "sess-b-2",
  }));
  await click("second.example");
  assert.equal(
    document.querySelector("iframe")?.getAttribute("src"),
    "/api/browser/profiles/%40s1/workspace-view/sess-b-2/web/",
  );

  await act(async () => {
    staleViewA.resolve({
      web_base: "/api/browser/profiles/%40s1/workspace-view/sess-a-stale/web/",
      ws_path: "/api/browser/profiles/%40s1/workspace-view/sess-a-stale/web/ws",
      session_id: "sess-a-stale",
    });
    await flush();
  });
  assert.equal(
    document.querySelector("iframe")?.getAttribute("src"),
    "/api/browser/profiles/%40s1/workspace-view/sess-b-2/web/",
    "stale op=view response must not overwrite active workspace iframe",
  );
  assert(
    calls.some(
      (c) =>
        c.op === "view_close" &&
        c.ws === "A" &&
        c.session_id === "sess-a-stale",
    ),
    "late op=view response must immediately trigger view_close to prevent leaks",
  );

  // 6. Stale async op=view rejection after switching workspaces must not clobber active workspace UI.
  const staleRejectA = deferred();
  setViewHandler("A", () => staleRejectA.promise);
  await click("example.org");
  setViewHandler("B", () => ({
    web_base: "/api/browser/profiles/%40s1/workspace-view/sess-b-3/web/",
    ws_path: "/api/browser/profiles/%40s1/workspace-view/sess-b-3/web/ws",
    session_id: "sess-b-3",
  }));
  await click("second.example");
  await act(async () => {
    staleRejectA.reject(
      Object.assign(new Error("BRIDGE_UNAVAILABLE"), {
        code: "BRIDGE_UNAVAILABLE",
      }),
    );
    await flush();
  });
  assert.equal(
    document.querySelector("iframe")?.getAttribute("src"),
    "/api/browser/profiles/%40s1/workspace-view/sess-b-3/web/",
  );
  assert.equal(
    document.querySelector('[role="alert"]'),
    null,
    "stale rejection must not surface bridge error on active workspace",
  );

  // 7. Bridge error surfacing & explicit reconnect.
  setViewHandler("A", () =>
    Promise.reject(
      Object.assign(new Error("BRIDGE_UNAVAILABLE"), {
        code: "BRIDGE_UNAVAILABLE",
      }),
    ),
  );
  await click("example.org");
  assert.equal(document.querySelector("iframe"), null);
  const bridgeAlert = document.querySelector('[role="alert"]');
  assert(bridgeAlert, "bridge error must be surfaced in alert");
  assert(bridgeAlert.textContent.includes("facet-web-bridge"));

  const reconnectBtn = bridgeAlert.querySelector("button");
  assert(reconnectBtn && !reconnectBtn.disabled, "expected explicit reconnect button");
  setViewHandler("A", (body) => {
    assert.equal(body.ws, "A");
    assert.equal(body.epoch, 5);
    return {
      web_base: "/api/browser/profiles/%40s1/workspace-view/sess-a-recovered/web/",
      ws_path: "/api/browser/profiles/%40s1/workspace-view/sess-a-recovered/web/ws",
      session_id: "sess-a-recovered",
    };
  });
  await act(async () => {
    reconnectBtn.click();
    await flush();
  });
  assert.equal(document.querySelector('[role="alert"]'), null);
  assert.equal(
    document.querySelector("iframe")?.getAttribute("src"),
    "/api/browser/profiles/%40s1/workspace-view/sess-a-recovered/web/",
  );

  // A recovered window gets a fresh control epoch and viewer.
  limits = {pressure:2,spaces:0,tabs:0};
  spaces = spaces.map(s => s.ws === "A" ? {...s, ws:"R", restored_from:"A", epoch:1, owner:"human",has_agent:false} : s);
  setViewHandler("R", (body) => {
    assert.equal(body.epoch,1);
    return {session_id:"restored-window"};
  });
  const recoveryHeartbeat = [...intervals.values()].find(t => t.ms === 30000);
  await act(async () => { await recoveryHeartbeat.fn(); await flush(); });
  assert(document.body.textContent.includes("内存紧张"));
  assert(document.body.textContent.includes("重新配对"));
  assert(document.querySelector("iframe")?.src.includes("restored-window"));
  assert(calls.some(c => c.op==="view_close" && c.session_id==="sess-a-recovered"));

  // 8. Closing workspace cleans up active bridge via view_close.
  await click("关闭空间");
  assert(calls.some((c) => c.op === "close" && c.ws === "R"));
  assert(
    calls.some(
      (c) =>
        c.op === "view_close" &&
        c.ws === "R" &&
        c.session_id === "restored-window",
    ),
    "closing workspace must close its active bridge",
  );
  assert.equal(document.querySelector("iframe"), null);

  // 9. Unmount closes active bridge.
  setViewHandler("B", () => ({
    web_base: "/api/browser/profiles/%40s1/workspace-view/sess-b-4/web/",
    ws_path: "/api/browser/profiles/%40s1/workspace-view/sess-b-4/web/ws",
    session_id: "sess-b-4",
  }));
  await click("second.example");
  assert.equal(
    document.querySelector("iframe")?.getAttribute("src"),
    "/api/browser/profiles/%40s1/workspace-view/sess-b-4/web/",
  );
  await act(async () => {
    root.unmount();
    await flush();
  });
  assert(
    calls.some(
      (c) => c.op === "view_close" && c.ws === "B" && c.session_id === "sess-b-4",
    ),
    "unmount must call view_close for active bridge",
  );

  // 10. Unmount while op=view is still pending closes late response bridge to prevent leaks.
  const unmountPending = deferred();
  setViewHandler("B", () => unmountPending.promise);
  const root2 = createRoot(document.querySelector("#root"));
  await act(async () => {
    root2.render(
      React.createElement(Widget, {
        client,
        profiles: [],
        servers: [{ id: "s1", name: "local" }],
      }),
    );
    await flush();
  });
  await click("second.example");
  await act(async () => {
    root2.unmount();
    await flush();
  });
  await act(async () => {
    unmountPending.resolve({
      web_base: "/api/browser/profiles/%40s1/workspace-view/sess-after-unmount/web/",
      ws_path: "/api/browser/profiles/%40s1/workspace-view/sess-after-unmount/web/ws",
      session_id: "sess-after-unmount",
    });
    await flush();
  });
  assert(
    calls.some(
      (c) =>
        c.op === "view_close" &&
        c.ws === "B" &&
        c.session_id === "sess-after-unmount",
    ),
    "late view response after unmount must immediately call view_close",
  );

  // Global invariants across the entire run.
  assert.equal(
    calls.filter((c) => c.op === "act").length,
    0,
    "panel must not dispatch semantic human act requests",
  );
  assert.equal(document.querySelectorAll("img").length, 0);
  assert.equal(intervals.size, 0, "unmount must clear viewer heartbeat");
  console.log("PASS", calls.map((c) => c.op).join(","));
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
