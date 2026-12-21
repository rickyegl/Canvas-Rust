// Runs inside the same private closure as the Canvas overlay. Only typed
// categories and numbers cross IPC. Raw messages and URLs never enter a log.
function attachDiagnostics({
  root,
  panel,
  stats,
  pill,
  invoke,
  el,
  timings,
  pageTimes,
  frameLoads,
  tap,
  moduleLookup,
  close,
  sync,
}) {
  const ipc = (op, data = {}) =>
    invoke("diagnostics", { action: { op, ...data } });
  const route = location.pathname;
  const page =
    route === "/"
      ? "Dashboard"
      : /^\/calendar\/?$/.test(route)
        ? "Calendar"
        : /^\/courses\/?$/.test(route)
          ? "Courses"
          : /\/assignments(?:\/|$)/.test(route)
            ? "Assignments"
            : /^\/courses\/\d+/.test(route)
              ? "Course"
              : "Other";
  const sensitive =
    /\/(quizzes|quiz_submissions|submissions|login|logout|saml|oauth2?|sessions?|external_tools)(\/|$)/i.test(
      route,
    );
  let id,
    armed = false,
    recording = false,
    report,
    active = "Performance";
  let pending,
    ticker,
    saving,
    ready,
    cleared = false;
  const recent = [],
    slow = [],
    issues = [];
  const counts = {
    resources: 0,
    httpErrors: 0,
    errors: 0,
    rejected: 0,
    warnings: 0,
    loadErrors: 0,
  };
  const ms = (value) =>
    Math.min(4294967295, Math.max(0, Math.round(Number(value) || 0)));
  const fmt = (v) => (v == null ? "—" : v + " ms");
  const bounded = (rows, row) => {
    rows.unshift(row);
    if (rows.length > 100) rows.pop();
  };
  function category(entry) {
    const url = new URL(entry.name);
    if (
      url.protocol !== "https:" ||
      url.hostname === "tauri.localhost" ||
      url.hostname === "ipc.localhost"
    )
      return;
    if (entry.initiatorType === "iframe") return "Frame";
    if (url.origin === location.origin) {
      if (url.pathname === "/api/graphql") return "GraphQL";
      if (/^\/api\/v1\/courses\/\d+\/tabs$/.test(url.pathname)) return "Tabs";
      if (url.pathname === "/api/v1/calendar_events") return "Events";
      if (url.pathname.startsWith("/api/v1/")) return "REST";
    }
    if (entry.initiatorType === "script" || /\.m?js$/i.test(url.pathname))
      return "Script";
    if (/\.css$/i.test(url.pathname)) return "Style";
    if (/\.woff2?$/i.test(url.pathname)) return "Font";
    if (entry.initiatorType === "img") return "Image";
    return url.origin === location.origin ? "Canvas" : "External";
  }
  function issue(type, label) {
    counts[type]++;
    bounded(issues, { label, at: ms(performance.now()) });
    schedule();
  }
  if (!sensitive) {
    try {
      const observer = new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) {
          let kind;
          try {
            kind = category(entry);
          } catch {
            continue;
          }
          if (!kind) continue;
          const row = {
            kind,
            ms: ms(entry.duration),
            status: Math.min(599, ms(entry.responseStatus)),
            start: ms(entry.startTime),
          };
          counts.resources++;
          if (row.status >= 400) counts.httpErrors++;
          bounded(recent, row);
          if (slow.length < 5 || row.ms > slow[4].ms) {
            slow.push(row);
            slow.sort((a, b) => b.ms - a.ms);
            slow.length = Math.min(slow.length, 5);
          }
        }
        schedule();
      });
      observer.observe({ type: "resource", buffered: true });
    } catch {
      /* Resource Timing may be unavailable on older WebViews. */
    }
    window.addEventListener(
      "error",
      (event) => {
        if (event.target !== window)
          issue("loadErrors", "Resource load failed");
        else {
          const err = event.error;
          issue(
            "errors",
            err instanceof TypeError
              ? "TypeError"
              : err instanceof SyntaxError
                ? "SyntaxError"
                : err instanceof ReferenceError
                  ? "ReferenceError"
                  : "Script error",
          );
        }
      },
      true,
    );
    window.addEventListener("unhandledrejection", () =>
      issue("rejected", "Unhandled rejection"),
    );
    for (const level of ["warn", "error"]) {
      const original = console[level];
      try {
        console[level] = function (...args) {
          issue(level === "warn" ? "warnings" : "errors", "Console " + level);
          return Reflect.apply(original, console, args);
        };
      } catch {
        /* Some hosts freeze console methods. */
      }
    }
  }
  function sample() {
    pageTimes();
    const nav = performance.getEntriesByType("navigation")[0];
    const value = (key) => (timings.has(key) ? ms(timings.get(key)) : null);
    let frames = 0,
      last = 0;
    for (const frame of document.querySelectorAll("iframe[src]")) {
      const time = frameLoads.get(frame);
      if (time && frame.offsetWidth >= 50 && frame.offsetHeight >= 50) {
        frames++;
        last = Math.max(last, time);
      }
    }
    return {
      ...counts,
      tap: tap() == null ? null : ms(tap()),
      moduleLookup: moduleLookup(),
      releaseToClick: value("Release → click"),
      tapFeedback: value("Tap → feedback frame"),
      moduleItem: /^\/courses\/\d+\/modules\/items\/\d+\/?$/.test(route) ||
        /^\/courses\/\d+\/pages\//.test(route) && new URLSearchParams(location.search).has("module_item_id"),
      redirects: nav ? Math.min(65535, ms(nav.redirectCount)) : null,
      requestStart: nav?.requestStart ? ms(nav.requestStart) : null,
      responseEnd: nav?.responseEnd ? ms(nav.responseEnd) : null,
      transferBytes:
        typeof nav?.transferSize === "number" ? ms(nav.transferSize) : null,
      prefetched:
        typeof nav?.deliveryType === "string"
          ? nav.deliveryType === "navigational-prefetch"
          : null,
      firstByte: nav?.responseStart ? ms(nav.responseStart) : null,
      firstContent: value("First content"),
      loaded: value("Page load event"),
      calendar: value("Calendar list") ?? value("Embedded calendar list"),
      menu: value("Course menu links"),
      frames: Math.min(65535, frames),
      frameAt: last ? ms(last) : null,
      slow: Array.from({ length: 5 }, (_, i) => slow[i] || null),
    };
  }
  function schedule() {
    if (pending || !id || cleared) return;
    pending = setTimeout(() => {
      pending = null;
      save().catch(() => {});
    }, 750);
  }
  async function save() {
    if (id && !cleared) await ipc("update", { id, sample: sample() });
  }
  async function begin() {
    if (sensitive) return;
    const start = await ipc("begin", { page });
    if (!start?.id) return;
    id = start.id;
    recording = start.recording;
    if (recording) pill.textContent = "Navigation recorded · DevTools";
    schedule();
    setTimeout(schedule, 4000);
    window.addEventListener("load", schedule, { once: true });
    window.addEventListener("pagehide", () => save().catch(() => {}), {
      once: true,
    });
  }
  el(
    "style",
    root,
    `
    #tools {width:min(410px,calc(100vw - 30px));padding:14px;gap:10px;
      max-height:calc(100dvh - 100px);overscroll-behavior:contain}
    #tools header{gap:8px} #tools header strong{flex:1}
    #tools header button{font-size:14px;padding:6px}
    .actions{display:flex;gap:6px}.actions button{flex:1;padding:8px;font-size:13px}
    #tools-tabs{display:flex;gap:2px;background:#081e30;border-radius:12px;padding:3px}
    #tools-tabs button{flex:auto;min-width:0;font-size:clamp(11px,3.15vw,13px);padding:4px 2px;color:#b2cbdc;background:none}
    #tools-tabs button[aria-selected=true]{background:#24526a;color:white}
    #tools-body{display:flex;flex-direction:column;max-height:min(36dvh,330px);overflow:auto;min-height:100px}
    .metric{display:flex;justify-content:space-between;align-items:center;gap:8px;padding:9px 3px;border-bottom:1px solid #ffffff18;font-size:13px}
    .metric b{font-variant-numeric:tabular-nums;color:#79edcf;font-weight:600}
    .hint,#tools-caption,#tools-note,#diag-note{font-size:12px;line-height:1.4;color:#bbd0df}
    #tools-caption{display:flex;align-items:center;gap:6px}
    #tools-caption:before{content:"";background:#59e4be;border-radius:50%;width:7px;height:7px}
    #tools-note,#diag-note{color:#8cf5d9} #tools-note:empty,#diag-note:empty{display:none}
    #tools-copy,#copy-diagnostics{background:#67e8c6;color:#09263e}
    #tools-clear{color:#ffc7bd;background:none}
    #diag-actions{display:grid;gap:6px}
    .report{width:100%;min-height:100px;user-select:text;font:12px monospace;background:#081e30;color:white}
  `,
  );
  const make = (parent, label, key, fn) => {
    const b = el("button", parent, label, key);
    b.type = "button";
    b.onclick = async (event) => {
      if (!event.isTrusted) return;
      try {
        await fn();
      } catch {
        notice("Diagnostics unavailable. Try again.");
      }
    };
    return b;
  };
  const actions = el("div", panel, "", "diag-actions");
  panel.insertBefore(actions, stats);
  const quick = el("div", actions, "");
  quick.className = "actions";
  const view = el("section", root, "", "tools");
  view.hidden = true;
  root.insertBefore(view, pill);
  const title = el("header", view, "");
  make(title, "‹ Menu", "tools-back", () => {
    hide();
    panel.hidden = false;
    sync();
    open.focus();
  });
  el("strong", title, "DevTools");
  make(title, "×", "tools-close", () => {
    hide();
    close();
  }).setAttribute("aria-label", "Close DevTools");
  const caption = el("div", view, "", "tools-caption");
  const tabs = el("div", view, "", "tools-tabs");
  tabs.setAttribute("role", "tablist");
  const body = el("div", view, "", "tools-body");
  body.setAttribute("role", "tabpanel");
  const note = el("div", view, "", "tools-note"),
    quickNote = el("div", actions, "", "diag-note");
  for (const n of [note, quickNote]) n.setAttribute("role", "status");
  const notice = (text) => {
    note.textContent = quickNote.textContent = text;
  };
  const row = (name, value) => {
    const line = el("div", body, "");
    line.className = "metric";
    el("span", line, name);
    el("b", line, String(value));
  };
  const hint = (text) => {
    el("div", body, text).className = "hint";
  };
  for (const name of ["Network", "Console", "Cache", "Performance"]) {
    const b = make(tabs, name, "tab-" + name.toLowerCase(), () => {
      active = name;
      body.scrollTop = 0;
      render();
    });
    b.setAttribute("role", "tab");
  }
  const countsLabels = {
    hits: "Archive hits",
    misses: "Misses",
    policy: "Outside policy / frame",
    headers: "Request headers",
    noSession: "No eligible session",
    browser: "WebView handoffs",
    graphqlLive: "Live GraphQL after 403",
    cookieResponse: "Live cookie responses",
    pageCookie: "Cookie refresh · pages",
    apiCookie: "Cookie refresh · API",
    rejectedResponse: "Rejected response",
    offline: "Sync offline",
    sessionStale: "Sign-in warnings",
    refreshFailed: "Other refresh failures",
    archiveError: "Archive errors",
  };
  function render() {
    if (view.hidden) return;
    const scroll = body.scrollTop;
    body.replaceChildren();
    for (const b of tabs.children)
      b.setAttribute("aria-selected", String(b.textContent === active));
    caption.textContent =
      page +
      " · " +
      (sensitive
        ? "Collection paused"
        : recording
          ? "Recorded navigation"
          : "Live") +
      " · " +
      (report?.history?.length || 0) +
      "/100";
    if (active === "Network") {
      hint(
        counts.resources + " resources · " + counts.httpErrors + " HTTP errors",
      );
      if (!recent.length) hint("Waiting for resource timings");
      for (const r of recent)
        row(r.kind + " · " + (r.status || "—"), fmt(r.ms));
    } else if (active === "Console") {
      hint("Error categories only. Message text stays private.");
      if (!issues.length) row("Warnings and errors", 0);
      for (const i of issues) row(i.label, fmt(i.at));
    } else if (active === "Cache") {
      const issue = report?.history?.find((r) => r.id === id)?.lastRefreshIssue;
      if (issue) {
        row("Last refresh issue", issue.tier + " · " + issue.reason + (issue.http ? " · " + issue.http : ""));
      }
      hint("Native activity since launch or reset");
      for (const [k, label] of Object.entries(countsLabels))
        row(label, report?.total?.[k] ?? 0);
    } else {
      const s = sample();
      if (s.tapFeedback != null) row("Tap → feedback frame", fmt(s.tapFeedback));
      if (s.releaseToClick != null) row("Release → click", fmt(s.releaseToClick));
      if (s.tap != null) {
        row("Tap → navigation", fmt(s.tap));
        if (s.firstByte != null)
          row("Tap → first byte", fmt(s.tap + s.firstByte));
        if (s.firstContent != null)
          row("Tap → first content", fmt(s.tap + s.firstContent));
      }
      const doc = report?.history?.find((r) => r.id === id)?.document;
      if (doc) {
        row("Document", doc.source);
        row("Archive scope", doc.scope);
      }
      if (doc?.modulePrepared || (s.moduleLookup === "Prepared" && doc?.moduleCheckMs == null))
        row("Module route", "Verified reading");
      else if (s.moduleLookup) row("Module lookup", s.moduleLookup);
      if (doc?.moduleCheckMs != null) row("Live module check", fmt(doc.moduleCheckMs));
      if (s.tap != null && s.loaded != null) row("Tap → load event", fmt(s.tap+s.loaded));
      if (s.moduleItem) row("Module item", doc ? "Yes" : "No archive decision");
      if (s.redirects) row("Browser redirects", s.redirects);
      if (s.prefetched) row("Browser delivery", "Prefetch");
      if (s.requestStart != null && s.firstByte >= s.requestStart)
        row("Request → first byte", fmt(s.firstByte - s.requestStart));
      row("First byte", fmt(s.firstByte));
      row("Response end", fmt(s.responseEnd));
      row("First content", fmt(s.firstContent));
      row("Page load", fmt(s.loaded));
      if (s.calendar != null) row("Calendar list", fmt(s.calendar));
      if (s.menu != null) row("Menu links", fmt(s.menu));
      if (s.frames) row(s.frames + " frame loads · last at", fmt(s.frameAt));
      if (slow.length) hint("Slowest resources");
      for (const r of slow) row(r.kind, fmt(r.ms));
      if (report?.history?.length) hint("Recent pages · first content");
      for (const entry of (report?.history || []).slice(-10).reverse())
        row(
          (entry.id === report.pinned ? "● " : "") + entry.page,
          fmt(entry.sample.firstContent),
        );
    }
    body.scrollTop = scroll;
  }
  function hide() {
    clearInterval(ticker);
    view.hidden = true;
    for (const field of root.querySelectorAll(".report")) field.remove();
  }
  async function refresh() {
    if (saving) return saving;
    saving = (async () => {
      await ready;
      await save();
      report = await ipc("read");
      armed = !!report?.armed;
      for (const b of [record, quickRecord]) {
        b.textContent = armed ? "Cancel recording" : "Record Next Navigation";
        b.disabled = sensitive;
      }
      pinned.hidden = !report?.pinned;
      render();
    })();
    try {
      await saving;
    } finally {
      saving = null;
    }
  }
  async function show() {
    panel.hidden = true;
    view.hidden = false;
    pill.setAttribute("aria-expanded", "true");
    view.scrollTop = 0;
    render();
    clearInterval(ticker);
    ticker = setInterval(() => {
      if (!document.hidden) refresh().catch(() => {});
    }, 1000);
    await refresh();
    tabs.querySelector('[aria-selected="true"]')?.focus();
  }
  async function toggleRecord() {
    if (sensitive) return;
    await refresh();
    armed = await ipc(armed ? "cancel" : "arm");
    if (armed) {
      hide();
      close();
      pill.textContent = "Recording next navigation";
    } else {
      notice("Recording cancelled.");
      await sync();
    }
    await refresh();
  }
  async function copy(only) {
    await refresh();
    const history = report.history.map((entry) => {
      const { tap, firstByte, firstContent, loaded } = entry.sample;
      return {
        ...entry,
        tapToLoad: tap != null && loaded != null ? tap + loaded : null,
        tapToFirstByte:
          tap != null && firstByte != null ? tap + firstByte : null,
        tapToFirstContent:
          tap != null && firstContent != null ? tap + firstContent : null,
      };
    });
    const pinnedEntry = history.find((r) => r.id === report.pinned);
    if (only && !pinnedEntry) {
      notice("No recording available.");
      return;
    }
    const payload = {
      app: "Canvas Instant",
      version: report.version,
      platform: report.platform,
      units:
        "ms from navigation start, tap = delay before navigation, transferBytes in bytes",
      ...(only
        ? { recording: pinnedEntry }
        : {
            native: report.total,
            recordedId: report.pinned,
            history,
            console: issues,
            network: recent,
          }),
    };
    const text = JSON.stringify(payload);
    for (const field of root.querySelectorAll(".report")) field.remove();
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // Some WebViews deny the async Clipboard API. Leave a selectable copy.
      const box = el("textarea", view.hidden ? actions : view, "");
      box.className = "report";
      box.readOnly = true;
      box.value = text;
      box.setAttribute("aria-label", "Sanitized diagnostics");
      box.focus();
      box.select();
      try {
        if (!document.execCommand("copy")) throw Error();
        box.remove();
      } catch {
        notice("Select the report below and copy it manually.");
        return;
      }
    }
    notice(only ? "Recording copied." : "Diagnostics copied.");
  }
  const open = make(quick, "DevTools", "devtools", show);
  make(quick, "Copy Diagnostics", "copy-diagnostics", () => copy(false));
  const quickRecord = make(
    actions,
    "Record Next Navigation",
    "quick-record",
    toggleRecord,
  );
  actions.append(quickNote);
  const record = make(
    view,
    "Record Next Navigation",
    "tools-record",
    toggleRecord,
  );
  const controls = el("div", view, "");
  controls.className = "actions";
  make(controls, "Copy Diagnostics", "tools-copy", () => copy(false));
  const pinned = make(controls, "Copy Recording", "tools-pinned", () =>
    copy(true),
  );
  pinned.hidden = true;
  const footer = el("div", view, "");
  footer.className = "actions";
  make(footer, "Clear Diagnostics", "tools-clear", async () => {
    if (!confirm("Clear diagnostics and the saved recording?")) return;
    cleared = true;
    if (saving) await saving;
    await ipc("clear");
    id = null;
    armed = false;
    recording = false;
    recent.length = slow.length = issues.length = 0;
    for (const key of Object.keys(counts)) counts[key] = 0;
    for (const field of root.querySelectorAll(".report")) field.remove();
    notice("Diagnostics cleared.");
    await refresh();
  });
  el(
    "div",
    view,
    "In memory only. No URLs, message text or request bodies.",
  ).className = "hint";
  quickRecord.disabled = record.disabled = sensitive;
  return {
    start() {
      ready = begin().catch(() => {
        notice("History unavailable.");
      });
      return ready;
    },
    refresh,
    hide,
    isOpen: () => !view.hidden,
    protected: () => armed || recording || !view.hidden,
    armed: () => armed,
    status: () =>
      armed
        ? "Recording next navigation"
        : recording
          ? "Navigation recorded · DevTools"
          : null,
  };
}
