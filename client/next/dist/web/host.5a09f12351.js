const k = (e) => typeof e == "string" && /^[A-Za-z0-9_-]{1,128}$/.test(e);
function E(e) {
  if (typeof e != "string" || e.length > 4096 || !/^\/(?![\\/])/.test(e) || /[\\\u0000-\u001f\u007f]|\.\.|%/.test(e.split(/[?#]/)[0])) return "/";
  try {
    const t = new URL(e, "https://local.invalid/");
    if (t.origin !== "https://local.invalid") return "/";
    const s = t.pathname;
    if (!/^\/(?:[st]\/[a-z2-7]{8}|assistant|new|project|tasks|workbenches|browser|files|ssh|docs|settings|history|ai|system|space|account|membership|devices|members|plugin\/[a-z][a-z0-9-]{1,31}|o(?:\/[a-zA-Z0-9_-]+)*)?$/.test(s)) return "/";
    const n = new URLSearchParams(), i = t.searchParams.get("d");
    if (i && !k(i)) return "/";
    const o = t.searchParams.get("w");
    (s === "/project" || s === "/docs") && o && !/[\u0000-\u001f]/.test(o) && n.set("w", o);
    const r = t.searchParams.get("path");
    s === "/files" && r !== null && !/[\u0000-\u001f]/.test(r) && n.set("path", r), i && n.set("d", i);
    const c = t.searchParams.get("tab");
    s === "/project" && c && ["board", "sessions", "docs", "memory"].includes(c) && n.set("tab", c), s === "/space" && c && ["projects", "tasks", "artifacts", "nodes", "members", "assets"].includes(c) && n.set("tab", c);
    const h = s === "/settings" && /^#[a-zA-Z0-9_-]{1,48}$/.test(t.hash) ? t.hash : "";
    return s + (n.toString() ? "?" + n.toString() : "") + h;
  } catch {
    return "/";
  }
}
const O = "looklook.next/1", b = "/static/next/";
function T(e) {
  if (e.touches.length !== 1 || e.changedTouches.length !== 1) return;
  const { target: t, identifier: s } = e.changedTouches[0], n = (i) => {
    const o = Array.from(i.changedTouches).find((r) => r.identifier === s);
    o && (t.removeEventListener("touchend", n, { capture: !0 }), t.removeEventListener("touchcancel", n, { capture: !0 }), !(i.type !== "touchend" || !i.cancelable || i.defaultPrevented || i.touches.length) && (!t.isConnected || t.ownerDocument.elementFromPoint(o.clientX, o.clientY)?.tagName === "IFRAME") && i.preventDefault());
  };
  t.addEventListener("touchend", n, { capture: !0, passive: !1 }), t.addEventListener("touchcancel", n, { capture: !0, passive: !0 });
}
function A() {
  const e = document.documentElement;
  if (window !== window.top) {
    e.classList.add("next-embedded");
    return;
  }
  const t = window.visualViewport;
  if (!t) return;
  let s, n;
  const i = () => {
    s = void 0;
    const { height: c, offsetTop: h, scale: g } = t, u = e.clientHeight, f = Math.floor(c);
    if (!(g >= 0.99 && g <= 1.01 && f > 0 && f < u - 1 && Number.isFinite(h))) {
      e.classList.remove("next-clipped"), e.style.removeProperty("--next-top"), e.style.removeProperty("--next-height");
      return;
    }
    const y = Math.max(0, Math.min(u - f, Math.round(h)));
    e.style.setProperty("--next-top", y + "px"), e.style.setProperty("--next-height", f + "px"), e.classList.add("next-clipped");
  }, o = () => {
    s === void 0 && (s = requestAnimationFrame(i));
  }, r = () => {
    document.hidden || (o(), clearTimeout(n), n = setTimeout(o, 300));
  };
  i(), t.addEventListener("resize", o), t.addEventListener("scroll", o), window.addEventListener("resize", o), window.addEventListener("pageshow", r), window.addEventListener("orientationchange", r), document.addEventListener("visibilitychange", r);
}
function z(e, t, s) {
  if (!(!e.__LOOKLOOK_DESKTOP__ || e.top !== e || !t.isConnected))
    try {
      const n = t.contentWindow;
      if (!n || n.location.origin !== e.location.origin || !n.location.pathname.startsWith(b + "w/")) return;
      const i = s?.physical ? e.devicePixelRatio : 1, o = s?.x / i, r = s?.y / i, c = !t.inert && Number.isFinite(o) && Number.isFinite(r) && e.document.elementFromPoint(o, r) === t, h = t.getBoundingClientRect();
      n.dispatchEvent(new n.CustomEvent("ll-file-drag", {
        detail: c ? { x: o - h.left, y: r - h.top, paths: s.paths } : {}
      }));
    } catch {
    }
}
function C(e) {
  if (typeof document > "u" || typeof location > "u") return { call() {
    throw new Error("Browser unavailable");
  } };
  A(), document.getElementById("app").addEventListener("touchstart", T, { capture: !0, passive: !0 });
  const t = new URL(location.href), s = t.searchParams.getAll("d"), n = s.length === 1 && k(s[0]) ? s[0] : "";
  let i = E(t.searchParams.get("at"));
  const o = document.getElementById("classic-link"), r = document.getElementById("classic-exit"), c = document.getElementById("classic-close"), h = document.getElementById("classic-status");
  let g;
  function u() {
    clearTimeout(g), o.classList.remove("prompt"), r.classList.remove("prompt"), c.hidden = !0, h.textContent = "";
  }
  c.addEventListener("click", u), document.addEventListener("visibilitychange", u), window.addEventListener("pagehide", u), window.addEventListener("blur", () => {
    setTimeout(() => {
      document.hasFocus() || u();
    }, 0);
  }), document.addEventListener("pointerdown", (p) => {
    r.contains(p.target) || u();
  }, !0), r.addEventListener("keydown", (p) => {
    p.key === "Escape" && (u(), document.activeElement === o && o.blur());
  });
  const f = new URL(o.getAttribute("href"), location.origin).origin, y = () => f + i, v = (p, a = p) => {
    i = E(p), o.href = y();
    const m = new URL(b, location.origin), w = E(a);
    n && m.searchParams.set("d", n), w !== "/" && m.searchParams.set("at", w), location.href !== m.href && history.replaceState(history.state, "", m.href);
  };
  return v(i), e.registerComponent("looklook.workspace", (p) => {
    const a = document.createElement("iframe");
    a.title = "Looklook · 工作区", a.style.border = "none", a.allow = "clipboard-read; clipboard-write; autoplay; fullscreen", a.referrerPolicy = "no-referrer";
    const m = () => {
      try {
        const l = a.contentWindow;
        l?.location.origin === location.origin && l.addEventListener("pointerdown", u, !0);
      } catch {
      }
    };
    a.addEventListener("load", m);
    const w = (l) => z(window, a, l.detail);
    window.__LOOKLOOK_DESKTOP__ && window.addEventListener("ll-file-drag", w);
    const x = (l) => {
      if (l.source !== a.contentWindow || l.origin !== location.origin || typeof l.data != "string") return;
      let d;
      try {
        d = JSON.parse(l.data);
      } catch {
        return;
      }
      if (d?.protocol === O) {
        if (d.kind === "catalog" && d.payload && Array.isArray(d.payload.rows)) {
          v(d.payload.classic, d.payload.address);
          const P = d.payload.rows.find((_) => _.current)?.title;
          document.title = P ? P + " · Looklook Next" : "Looklook Next";
        }
        d.kind === "location" && v(d.payload), p.emit("packet", { data: l.data });
      }
    };
    window.addEventListener("message", x);
    const L = new URL(b + "w" + i, location.origin);
    return n && !L.searchParams.has("d") && L.searchParams.set("d", n), a.src = L.href, {
      element: a,
      setProp() {
      },
      command(l, d) {
        l === "modal" && (a.inert = d === "on"), l === "post" && typeof d == "string" && a.contentWindow?.postMessage(d, location.origin);
      },
      destroy() {
        a.removeEventListener("load", m), window.removeEventListener("ll-file-drag", w);
        try {
          a.contentWindow?.removeEventListener("pointerdown", u, !0);
        } catch {
        }
        window.removeEventListener("message", x);
      }
    };
  }), {
    call(p) {
      if (p === "ready")
        return document.documentElement.classList.add("next-ready"), !0;
      if (p === "classic") {
        u(), g = setTimeout(() => {
          document.hidden || (o.classList.add("prompt"), r.classList.add("prompt"), c.hidden = !1, h.textContent = navigator.language.startsWith("zh") ? "如果经典版没有打开，可使用“打开经典版”链接。" : "If Classic did not open, use the Open Classic link.");
        }, 450);
        try {
          window.open(y(), "_blank", "noopener,noreferrer");
        } catch {
        }
        return !0;
      }
      throw new Error("Unsupported host action");
    }
  };
}
export {
  C as createHost,
  T as watchShellTouch,
  z as workspaceDrag
};
