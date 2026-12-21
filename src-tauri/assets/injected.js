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
  let dirty = false;
  // Latch until navigation. Canvas can remove the file picker or finish
  // sending the bytes before its final submission request completes.
  function protectUpload(body) {
    if (body instanceof Blob || body instanceof FormData) dirty = true;
  }
  const send = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.send = function (body) {
    protectUpload(body);
    return Reflect.apply(send, this, arguments);
  };
  window.fetch = async function (input, init) {
    const live = () => original(input, init);
    let req, body, reply;
    try {
      const isReq = input instanceof Request;
      protectUpload(init?.body);
      if (isReq && input.body && /^(multipart\/form-data|application\/octet-stream)/i.test(
        input.headers.get("content-type") || ""
      )) dirty = true;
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
  let smart = false,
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
  document.addEventListener("change", (e) => {
    if (e.target?.files?.length) dirty = true;
  }, true);
  for (const type of ["drop", "paste"]) {
    document.addEventListener(type, (e) => {
      if ((e.dataTransfer || e.clipboardData)?.files?.length) dirty = true;
    }, true);
  }
  const unsafe = () =>
    dirty ||
    Array.from(document.querySelectorAll('input[type="file"]')).some((el) => el.files?.length) ||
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
    if (!smart || unsafe() || diagnostics.protected()) return;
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
    ':host{all:initial!important;position:fixed!important;inset:auto max(12px,env(safe-area-inset-right)) max(14px,env(safe-area-inset-bottom)) auto!important;z-index:2147483646!important;display:grid!important;justify-items:end;gap:10px!important;pointer-events:none!important;font:14px/1.45 system-ui,sans-serif!important;color:#eef8ff!important}*{box-sizing:border-box}button,section{pointer-events:auto;font:inherit;color:inherit;border:0}button{cursor:pointer;border-radius:10px;min-height:44px;background:#1f405d;padding:9px 13px;font-weight:560}button:hover{background:#325571}button:focus-visible{outline:3px solid #69ebcc}section{border-radius:19px;background:#10283f;box-shadow:0 12px 50px #0012294a;padding:16px;display:grid;gap:6px;width:min(320px,calc(100vw - 30px));max-height:calc(100dvh - 110px);overflow:auto}header{display:flex;align-items:center;justify-content:space-between;font-size:16px;font-weight:bold}header button{background:none;font-size:20px}output{white-space:pre-line;font-size:13px;color:#c5d8ea;font-variant-numeric:tabular-nums;padding:0 3px 7px}#pill{border-radius:30px;box-shadow:0 4px 20px #081d3540;padding:10px 16px;background:#10283f;font-size:13px}#pill:before{content:"";background:#58e4b5;display:inline-block;width:8px;height:8px;border-radius:50%;margin-right:9px}#pill[data-alert]:before{background:#ffb967}#refresh{background:#61e4be;color:#09263e}#clear{color:#ffc6bf;background:transparent}[hidden]{display:none!important}';
  const el = (tag, parent, text, id) => {
    const n = document.createElement(tag);
    if (id) n.id = id;
    n.textContent = text;
    parent.append(n);
    return n;
  };
  root.append(style);
  style.textContent += `
    #navProgress{position:fixed;inset:0 0 auto;height:4px;background:#1385d5;
      pointer-events:none;overflow:hidden}
    #navProgress::after{content:"";display:block;height:100%;width:44%;background:#63ffe1;
      animation:slide 850ms ease-in-out infinite alternate}
    @keyframes slide{from{transform:translateX(-15%)}to{transform:translateX(144%)}}
    @media(prefers-reduced-motion:reduce){#navProgress::after{animation:none}}
  `;
  const progress = el("div", root, "", "navProgress");
  progress.hidden = true;
  progress.setAttribute("aria-hidden", "true");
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
    if (diagnostics.isOpen()) { close(); return; }
    if (updated && panel.hidden && !diagnostics.protected()) {
      reload();
      return;
    }
    panel.hidden = !panel.hidden;
    pill.setAttribute("aria-expanded", String(!panel.hidden));
    if (!panel.hidden) { await sync(); await diagnostics.refresh(); }
  });
  pill.setAttribute("aria-live", "polite");
  const close = () => {
    diagnostics.hide();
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
    pill.textContent = diagnostics.status() || (updated ? "Fresh API data · Tap to refresh" : text);
    pill.toggleAttribute("data-alert", alert || updated);
  };
  const size = (n) =>
    n < 1048576
      ? Math.round(n / 1024) + " KB"
      : (n / 1048576).toFixed(1) + " MB";
  // A database hit describes a single resource, not the screen. Measure the
  // document and the two mobile UI milestones independently, without URLs.
  const timings = new Map();
  // Track link timing without replaying a click. Only
  // keep the destination category and timestamp across the document boundary.
  const navKey = "ci:nav-start";
  function destination(url) {
    if (url.origin !== location.origin || url.username || url.password) return;
    if (/^\/courses\/\d+\/modules\/items\/\d+\/?$/.test(url.pathname) && !url.search) return "module";
    if (/^\/courses\/\d+\/pages\/[^/]+$/.test(url.pathname) &&
        /^\?module_item_id=\d+$/.test(url.search)) return "module";
    if (url.search) return;
    if (url.pathname === "/") return "dashboard";
    if (/^\/calendar\/?$/.test(url.pathname)) return "calendar";
    if (/^\/courses(?:\/\d+(?:\/(?:modules|assignments|grades|pages|files|syllabus)(?:\/[^/]+)?)?)?\/?$/.test(url.pathname)) return "course";
  }
  let tapOffset, release, navTimer, activeLink, pressed, moduleLookup;
  // Only these categories can enter sessionStorage and the diagnostic report.
  const lookupStates = new Set([
    "Prepared", "Ready", "Pending", "Unavailable", "NoIndex", "Expired", "SessionChanged",
    "Context", "MetadataPending", "MetadataDenied", "MetadataFailed", "InvalidMetadata",
    "ItemMissing", "Ambiguous", "ModuleState", "IncompleteModule", "MissingDetails",
    "Restricted", "Requirement", "NotReading", "LinkMismatch", "PageMismatch", "Busy", "NotArchived",
  ]);
  function preparePress(link, event) {
    const match = /^\/courses\/(\d+)\/modules\/items\/(\d+)\/?$/.exec(link.pathname);
    if (!match || link.hash || link.search || dirty ||
        !/^\/courses\/\d+(?:\/(?:modules|pages\/[^/]+))?\/?$/.test(location.pathname) ||
        location.pathname.split("/")[2] !== match[1]) return;
    const press = pressed = {
      link, gate: link.href, source: location.href, pointer: event.pointerId,
      start: performance.now(), status: "Pending",
    };
    // Resolve while the finger is down. Never wait for IPC in the click handler.
    invoke("resolve_reading", {gate: press.gate}).then((target) => {
      if (pressed !== press) return;
      const url = new URL(target);
      if (destination(url) !== "module" || url.hash ||
          !url.pathname.startsWith("/courses/" + match[1] + "/pages/") ||
          url.search !== "?module_item_id=" + match[2]) throw Error();
      press.target = url.href;
      press.status = "Ready";
    }).catch((error) => {
      press.status = lookupStates.has(error) ? error : "Unavailable";
    });
  }
  // Bring up the same-origin connection before the learner selects an
  // item. This hint carries no item URL and never issues a Canvas GET.
  function prepareCourseLinks() {
    if (!/^\/courses\/\d+(?:\/(?:modules|pages\/[^/]+))?\/?$/.test(location.pathname)) return;
    if (navigator.onLine && !document.hidden && !navigator.connection?.saveData) {
      const connection = document.createElement("link");
      connection.rel = "preconnect";
      connection.href = location.origin;
      document.head?.append(connection);
    }
    // Suppress the double-tap wait only on module links. Panning and
    // pinch zoom remain native. Never navigate on touch-down or scroll.
    const css = document.createElement("style");
    css.textContent = `
      a[href*="/modules/items/"],a[href*="?module_item_id="]{touch-action:manipulation}
      a[data-ci-opening]{background-color:#0b95c226!important;
        outline:2px solid #0b95c2!important;outline-offset:2px;border-radius:3px}
    `;
    document.head?.append(css);
  }
  function markLink(link) {
    if (activeLink && activeLink !== link) activeLink.removeAttribute("data-ci-opening");
    activeLink = link;
    link.setAttribute("data-ci-opening", "");
  }
  try {
    const saved = JSON.parse(sessionStorage.getItem(navKey));
    sessionStorage.removeItem(navKey);
    const elapsed = performance.timeOrigin - saved?.time;
    if (saved && saved.page === destination(location) && elapsed >= 0 && elapsed < 30000) {
      tapOffset = elapsed;
      if (saved.page === "module" && lookupStates.has(saved.lookup)) moduleLookup = saved.lookup;
      if (Number.isFinite(saved.click) && saved.click >= 0)
        timings.set("Release → click", saved.click);
      if (Number.isFinite(saved.feedback) && saved.feedback >= 0)
        timings.set("Tap → feedback frame", saved.feedback);
    }
  } catch { /* Storage may be disabled. */ }
  function navLink(event) {
    if (!event.isTrusted || event.button !== 0 || event.ctrlKey || event.shiftKey ||
        event.altKey || event.metaKey || event.defaultPrevented) return;
    const link = event.target?.closest?.("a[href]");
    if (!link || link.hasAttribute("download") || (link.target && link.target !== "_self")) return;
    const target = destination(link);
    if (!target || (target === "course" && !diagnostics.armed()) ||
        (link.hash && link.pathname === location.pathname)) return;
    return link;
  }
  function resetProgress() {
    pressed = null;
    clearTimeout(navTimer);
    progress.hidden = true;
    activeLink?.removeAttribute("data-ci-opening");
    activeLink = null;
    release = null;
  }
  window.addEventListener("pagehide", resetProgress);
  window.addEventListener("pointercancel", resetProgress, true);
  window.addEventListener("pointerdown", (event) => {
    resetProgress();
    if (event.isPrimary === false) return;
    const link = navLink(event);
    if (!link || destination(link) !== "module") return;
    markLink(link);
    preparePress(link, event);
    navTimer = setTimeout(resetProgress, 750);
  }, { capture: true, passive: true });
  window.addEventListener("pointerup", (event) => {
    const link = navLink(event);
    if (!link || event.isPrimary === false) { resetProgress(); return; }
    if (pressed?.link !== link || pressed.pointer !== event.pointerId) pressed = null;
    release = { link, time: event.timeStamp };
    const current = release;
    requestAnimationFrame(() => {
      if (current !== release || progress.hidden) return;
      current.feedback = performance.now() - current.time;
      if (current.save) current.save();
    });
    progress.hidden = false;
    clearTimeout(navTimer);
    navTimer = setTimeout(resetProgress, 600);
  }, true);
  window.addEventListener("click", (event) => {
    const link = navLink(event);
    if (!link) return;
    const current = release?.link === link ? release : null;
    const time = current?.time ?? event.timeStamp;
    if (destination(link) === "module") markLink(link);
    progress.hidden = false;
    clearTimeout(navTimer);
    navTimer = setTimeout(resetProgress, 12000);
    const page = destination(link);
    const press = current && pressed?.link === link && pressed.gate === link.href &&
      pressed.source === location.href && performance.now() - pressed.start < 750 ? pressed : null;
    pressed = null;
    const click = current ? performance.now() - time : null;
    function save() {
      try {
        sessionStorage.setItem(navKey, JSON.stringify({
          page, time: performance.timeOrigin + time, click, feedback: current?.feedback, lookup: press?.status,
        }));
      } catch { /* Measurement must not block navigation. */ }
    }
    if (current) current.save = save;
    save();
    // Preserve Canvas click handlers and default cancellation. Only change
    // this anchor for the browser's default action after a trusted release.
    if (press?.target && !dirty) {
      const switchReading = (clickEvent) => {
        if (clickEvent !== event || dirty || navLink(event) !== link ||
            link.href !== press.gate || location.href !== press.source) return;
        const old = link.getAttribute("href");
        link.href = press.target;
        press.status = "Prepared";
        save();
        setTimeout(() => {
          if (link.href === press.target) link.setAttribute("href", old);
        }, 0);
      };
      window.addEventListener("click", switchReading, {once:true});
      setTimeout(() => window.removeEventListener("click", switchReading), 0);
    }
    // Wait until Canvas has finished dispatching the click.
    setTimeout(() => {
      if (event.defaultPrevented && (!current || current === release)) {
        resetProgress();
        try { sessionStorage.removeItem(navKey); } catch {}
      }
    }, 0);
  }, true);
  // Only observe direct child frames from their parent. Never inject into an
  // external tool or read its content. Load is separate from widget readiness.
  const frameLoads = new WeakMap();
  document.addEventListener("load", (event) => {
    const frame = event.target;
    if (!(frame instanceof HTMLIFrameElement) || !frame.src || frame.src === "about:blank") return;
    frameLoads.set(frame, performance.now());
    const doc = frame.contentDocument;
    if (doc?.location.origin === location.origin && /^\/calendar\/?$/.test(doc.location.pathname))
      watchContent(doc.getElementById("calendar-list-holder"), "li", "Embedded calendar list", 0);
  }, true);
  function frameTimes() {
    let count = 0, pending = 0, last = 0;
    for (const frame of document.querySelectorAll("iframe[src]")) {
      if (!frame.src || frame.src === "about:blank" || frame.offsetWidth < 50 || frame.offsetHeight < 50) continue;
      count++;
      const time = frameLoads.get(frame);
      if (time) last = Math.max(last, time);
      else pending++;
    }
    if (!count) return "";
    return "\nFrame loads  ·  " + (count - pending) + "/" + count +
      (last ? "\nLast frame at  ·  " + Math.round(last) + " ms" : "");
  }
  function watchContent(container, selector, name, start) {
    if (!container) return;
    const observer = new MutationObserver(check);
    const timeout = setTimeout(() => observer.disconnect(), 30000);
    function check() {
      if (!container.querySelector(selector)) return;
      timings.set(name, performance.now() - start);
      clearTimeout(timeout);
      observer.disconnect();
    }
    observer.observe(container, { childList: true, subtree: true });
    check();
  }
  function monitorPage() {
    if (/^\/calendar\/?$/.test(location.pathname))
      watchContent(document.getElementById("calendar-list-holder"), "li", "Calendar list", 0);
    const menu = document.getElementById("mobileContextNavContainer");
    if (!menu || !course()) return;
    const changes = new MutationObserver(() => {
      if (menu.getAttribute("aria-expanded") === "true")
        watchContent(menu, "a[href]", "Course menu links", performance.now());
    });
    changes.observe(menu, { attributes: true, attributeFilter: ["aria-expanded"] });
  }
  function pageTimes() {
    const paint = performance.getEntriesByName("first-contentful-paint")[0];
    const nav = performance.getEntriesByType("navigation")[0];
    if (tapOffset !== undefined) {
      timings.set("Tap → navigation", tapOffset);
      if (nav?.responseStart) timings.set("Tap → first byte", tapOffset + nav.responseStart);
      if (paint) timings.set("Tap → first content", tapOffset + paint.startTime);
    }
    if (paint) timings.set("First content", paint.startTime);
    if (nav?.loadEventEnd) timings.set("Page load event", nav.loadEventEnd);
    return [...timings].map(([k, v]) => "\n" + k + "  ·  " + Math.round(v) + " ms").join("");
  }
  async function sync() {
    const s = await invoke("get_cache_stats");
    smart = s.smart;
    pending = !!s.pending;
    stats.textContent =
      "UI " +
      (s.active?.slice(0, 8) || "—") +
      "  ·  " +
      size(s.uiBytes) +
      "\nSaved pages  ·  " + (s.savedPages ?? 0) +
      "\nAPI  ·  " +
      size(s.apiBytes) +
      "\n" +
      s.hits +
      " hits   /   " +
      s.misses +
      " misses" +
      (s.hits
        ? "\nLast SQLite hit  ·  " + (s.lastHitUs / 1000).toFixed(2) + " ms"
        : "") + pageTimes() + frameTimes();
    mode.textContent = smart ? "✓ Smart Auto-Reload" : "✓ Tap Banner";
    check.textContent = pending ? "Update UI version" : "Check UI version";
    clearCourse.hidden = !course();
    if (!navigator.onLine) status("Offline", true);
    else if (pending) status("UI update available", true);
    else if (s.hits)
      status("SQLite · " + (s.lastHitUs / 1000).toFixed(2) + " ms");
    else status("Live");
  }
  const diagnostics = attachDiagnostics({
    root, panel, stats, pill, invoke, el, timings, pageTimes, frameLoads,
    tap: () => tapOffset, moduleLookup: () => moduleLookup, close, sync,
  });
  function mount() {
    document.body.append(host);
    prepareCourseLinks();
    monitorPage();
    diagnostics.start();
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
      else if (e.status === "session_stale") status("Check Canvas sign-in", true);
      else if (e.status === "archive-error") status("Couldn’t save update", true);
      else status("Refresh failed · Saved copy", true);
    });
    window.addEventListener("offline", () => status("Offline", true));
    window.addEventListener("online", () => status("Online"));
  }
  if (document.readyState === "loading")
    document.addEventListener("DOMContentLoaded", mount, { once: true });
  else mount();
})();
