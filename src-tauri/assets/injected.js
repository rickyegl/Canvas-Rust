(() => {
  "use strict";
  if (
    location.origin !== "https://experiencia21.tec.mx" ||
    window.top !== window ||
    window.__canvasInstant
  )
    return;
  Object.defineProperty(window, "__canvasInstant", { value: true });
  const invoke = (name, args = {}) =>
    window.__TAURI_INTERNALS__.invoke(name, args);
  const original = window.fetch.bind(window);
  window.fetch = async function (input, init) {
    const live = () => original(input, init);
    let req, body, reply;
    try {
      const isReq = input instanceof Request;
      const url = new URL(isReq ? input.url : input, location.href);
      if (
        url.origin !== location.origin ||
        url.pathname !== "/api/graphql" ||
        url.search ||
        (init?.method ?? (isReq ? input.method : "GET")).toUpperCase() !==
          "POST"
      )
        return live();
      if (init?.body != null && typeof init.body !== "string") return live();
      req = new Request(isReq ? input.clone() : input, init);
      if (
        req.credentials === "omit" ||
        req.headers.has("authorization") ||
        req.cache === "no-store" ||
        req.signal.aborted
      )
        return live();
      body = await req.text();
      if (body.length > 262144) return live();
      const query = JSON.parse(body)?.query;
      if (
        typeof query !== "string" ||
        /\b(mutation|subscription)\b/i.test(query)
      )
        return live();
      reply = await invoke("graphql_swr_lookup", {
        body,
        csrfToken: req.headers.get("x-csrf-token") || "",
      });
      if (req.signal.aborted) return live();
      if (reply?.text !== undefined)
        return new Response(reply.text, {
          status: 200,
          headers: reply.headers,
        });
    } catch {
      return live();
    }
    // A rejected native fetch must propagate once, never retry a POST in catch.
    const res = await live();
    if (
      reply?.ticket &&
      res.status === 200 &&
      !res.redirected &&
      res.headers.get("content-type")?.includes("json")
    ) {
      try {
        const headers = {};
        for (const name of [
          "content-type",
          "link",
          "x-request-context-id",
          "cache-control",
        ]) {
          const value = res.headers.get(name);
          if (value) headers[name] = value;
        }
        res
          .clone()
          .text()
          .then((text) =>
            invoke("graphql_cache_store", {
              ticket: reply.ticket,
              body,
              text,
              headers,
            }),
          )
          .catch(() => {});
      } catch {}
    }
    return res;
  };
  const course = () => location.pathname.match(/\/courses\/(\d+)(?:\/|$)/)?.[1];
  let dirty = false,
    smart = false,
    updated = false,
    pending = false,
    timer;
  document.addEventListener(
    "input",
    (e) => {
      if (e.isTrusted) dirty = true;
    },
    true,
  );
  const unsafe = () =>
    dirty ||
    document.hidden ||
    !navigator.onLine ||
    /\/(quizzes|submissions|edit|new|gradebook|conversations|external_tools)(\/|$)/i.test(
      location.pathname,
    ) ||
    !!document.activeElement?.matches(
      "input,textarea,select,iframe,[contenteditable]:not([contenteditable=false])",
    ) ||
    document.activeElement?.isContentEditable ||
    !!document.querySelector(
      'dialog[open],[role="dialog"]:not([aria-hidden="true"]),[aria-modal="true"],iframe.tox-edit-area__iframe,iframe[id$="_ifr"]',
    );
  function autoRefresh() {
    if (!smart || unsafe()) return;
    try {
      const key = "ci:refresh:" + location.pathname;
      const now = Date.now();
      if (now - Number(sessionStorage.getItem(key) || 0) < 20000) return;
      sessionStorage.setItem(key, String(now));
      location.reload();
    } catch {
      /* fail closed if storage is unavailable */
    }
  }
  const host = document.createElement("div");
  const root = host.attachShadow({ mode: "closed" });
  const style = document.createElement("style");
  style.textContent =
    ':host{all:initial!important;position:fixed!important;inset:auto max(12px,env(safe-area-inset-right)) max(14px,env(safe-area-inset-bottom)) auto!important;z-index:2147483646!important;display:grid!important;justify-items:end;gap:10px;pointer-events:none!important;font:14px/1.45 system-ui,sans-serif!important;color:#eef8ff!important}*{box-sizing:border-box}button,section{pointer-events:auto;font:inherit;color:inherit;border:0}button{cursor:pointer;border-radius:10px;min-height:44px;background:#1f405d;padding:9px 13px;font-weight:560}button:hover{background:#325571}button:focus-visible{outline:3px solid #69ebcc}section{border-radius:19px;background:#10283f;box-shadow:0 12px 50px #0012294a;padding:16px;display:grid;gap:6px;width:min(320px,calc(100vw - 30px));max-height:calc(100dvh - 110px);overflow:auto}header{display:flex;align-items:center;justify-content:space-between;font-size:16px;font-weight:bold}header button{background:none;font-size:20px}output{white-space:pre-line;font-size:13px;color:#c5d8ea;font-variant-numeric:tabular-nums;padding:0 3px 7px}#pill{border-radius:30px;box-shadow:0 4px 20px #081d3540;padding:10px 16px;background:#10283f;font-size:13px}#pill:before{content:"";background:#58e4b5;display:inline-block;width:8px;height:8px;border-radius:50%;margin-right:9px}#pill[data-alert]:before{background:#ffb967}#refresh{background:#61e4be;color:#09263e}#clear{color:#ffc6bf;background:transparent}[hidden]{display:none!important}';
  const el = (tag, parent, text, id) => {
    const n = document.createElement(tag);
    if (id) n.id = id;
    n.textContent = text;
    parent.append(n);
    return n;
  };
  root.append(style);
  const panel = el("section", root, "");
  panel.hidden = true;
  const header = el("header", panel, "Canvas Instant");
  const stats = el("output", panel, "");
  const button = (parent, name, id, fn) => {
    const b = el("button", parent, name, id);
    b.onclick = async () => {
      try {
        await fn();
      } catch (e) {
        stats.textContent = String(e);
      }
    };
    return b;
  };
  const reload = () => {
    if (!unsafe() || confirm("Reload Canvas? Unsaved work may be lost."))
      location.reload();
  };
  const fresh = button(panel, "Refresh page", "refresh", reload);
  const mode = button(panel, "Tap Banner", "mode", async () => {
    await invoke("update_settings", { smart: !smart });
    await sync();
  });
  const check = button(panel, "Check UI version", "check", async () => {
    if (
      pending &&
      !confirm("Replace cached UI and reload Canvas? Save your work first.")
    )
      return;
    const result = await invoke("trigger_ui_update", { apply: pending });
    if (result === "applied") location.reload();
    else {
      await sync();
      if (result === "checked")
        stats.textContent += "\nCheck complete. No update detected.";
    }
  });
  const clearCourse = button(
    panel,
    "Clear current course",
    "course",
    async () => {
      if (course()) {
        await invoke("clear_cache", { scope: "course", courseId: course() });
        await sync();
      }
    },
  );
  button(panel, "Manage accounts", "accounts", () => {
    if (!unsafe() || confirm("Leave Canvas and open accounts?"))
      return invoke("open_accounts");
  });
  button(panel, "Clear all cache", "clear", async () => {
    if (confirm("Clear archived pages and data? Saved accounts will remain.")) {
      await invoke("clear_cache", { scope: "all" });
      updated = false;
      await sync();
      status("Archive cleared");
    }
  });
  const pill = button(root, "Canvas Instant", "pill", async () => {
    if (updated && panel.hidden) {
      reload();
      return;
    }
    panel.hidden = !panel.hidden;
    pill.setAttribute("aria-expanded", String(!panel.hidden));
    if (!panel.hidden) await sync();
  });
  pill.setAttribute("aria-live", "polite");
  const close = () => {
    panel.hidden = true;
    pill.setAttribute("aria-expanded", "false");
    pill.focus();
  };
  button(header, "×", "close", close).setAttribute(
    "aria-label",
    "Close archive menu",
  );
  root.addEventListener("keydown", (e) => {
    if (e.key === "Escape") close();
  });
  const status = (text, alert = false) => {
    pill.textContent = updated ? "Fresh API data · Tap to refresh" : text;
    pill.toggleAttribute("data-alert", alert || updated);
  };
  const size = (n) =>
    n < 1048576
      ? Math.round(n / 1024) + " KB"
      : (n / 1048576).toFixed(1) + " MB";
  async function sync() {
    const s = await invoke("get_cache_stats");
    smart = s.smart;
    pending = !!s.pending;
    stats.textContent =
      "UI " +
      (s.active?.slice(0, 8) || "—") +
      "  ·  " +
      size(s.uiBytes) +
      "\nAPI  ·  " +
      size(s.apiBytes) +
      "\n" +
      s.hits +
      " hits   /   " +
      s.misses +
      " misses" +
      (s.hits
        ? "\nLast SQLite hit  ·  " + (s.lastHitUs / 1000).toFixed(2) + " ms"
        : "");
    mode.textContent = smart ? "✓ Smart Auto-Reload" : "✓ Tap Banner";
    check.textContent = pending ? "Update UI version" : "Check UI version";
    clearCourse.hidden = !course();
    if (!navigator.onLine) status("Offline", true);
    else if (pending) status("UI update available", true);
    else if (s.hits)
      status("Archive · " + (s.lastHitUs / 1000).toFixed(2) + " ms");
    else status("Live");
  }
  function mount() {
    document.body.append(host);
    sync().catch(() => status("Live"));
    const listen = (event, fn) =>
      invoke("plugin:event|listen", {
        event,
        target: { kind: "Any" },
        handler: window.__TAURI_INTERNALS__.transformCallback((e) =>
          fn(e.payload),
        ),
      }).catch(() => {});
    listen("swr:data-updated", (e) => {
      if (e.courseId && course() && e.courseId !== course()) return;
      updated = true;
      status("");
      clearTimeout(timer);
      timer = setTimeout(autoRefresh, 700);
    });
    listen("swr:status", (e) => {
      if (e.status === "ui-pending") {
        pending = true;
        status("UI update available", true);
      } else if (e.status === "synced") status("Synced");
      else if (e.status === "offline") status("Offline", true);
      else status("Sync paused · Check sign-in", true);
    });
    window.addEventListener("offline", () => status("Offline", true));
    window.addEventListener("online", () => status("Online"));
  }
  if (document.readyState === "loading")
    document.addEventListener("DOMContentLoaded", mount, { once: true });
  else mount();
})();
