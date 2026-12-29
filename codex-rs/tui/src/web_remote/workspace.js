// Workspace tools share the live session and existing navigation controls.
const desk = $("workspaceDialog");
const body = $("workspaceBody");
let view = "";
let refreshTimer = 0;
let notifyRequests = false;
let lastCount = 0;
const usageBySession = new Map();
function element(tag, text, parent = body) {
  const el = document.createElement(tag);
  el.textContent = text;
  parent.append(el);
  return el;
}
function action(label, fn, parent = body) {
  const button = element("button", label, parent);
  button.type = "button";
  button.onclick = fn;
  return button;
}
function leaveDesk(fn) {
  desk.close();
  appShell.classList.remove("mobile-sidebar-open");
  fn();
}
function sessionRows() {
  return state.recentSessions.filter((x) => x.id !== activeSession().id);
}
function pendingItems() {
  return activeSession().items.filter(
    (x) => x.type === "approval" && x.state === "pending",
  );
}
function attention() {
  return sessionRows().filter((x) => ["approval", "error"].includes(x.status));
}
function refreshDesk() {
  if (refreshTimer) return;
  refreshTimer = setTimeout(() => {
    refreshTimer = 0;
    const count =
      pendingItems().length + state.questions.size + attention().length;
    if (
      notifyRequests &&
      count > lastCount &&
      document.hidden &&
      Notification.permission === "granted"
    ) {
      try {
        const notice = new Notification("Codey needs input", {
          body: count + " pending requests",
          tag: "codey-inbox",
        });
        notice.onclick = () => {
          window.focus();
          openDesk("Inbox");
        };
      } catch {
        notifyRequests = false;
      }
    }
    lastCount = count;
    const current = activeSession();
    if (sessionReady && current.id) {
      usageBySession.set(current.id, {
        title: current.title,
        meter: current.meter,
      });
      if (usageBySession.size > 25)
        usageBySession.delete(usageBySession.keys().next().value);
    }
    $("inboxButton").textContent = count ? "Inbox · " + count : "Inbox";
    $("inboxButton").classList.toggle("waiting", count > 0);
    if (desk.open && ["Activity", "Inbox", "Insights"].includes(view))
      drawLive();
  });
}
function openDesk(page) {
  closeAllPopovers();
  if (page === "Activity") fetchLiveDiff();
  view = page;
  desk.dataset.view = page;
  $("workspaceTitle").textContent = page;
  $("workspaceBack").hidden = page === "Commands";
  body.replaceChildren();
  if (!desk.open) desk.showModal();
  body.scrollTop = 0;
  if (page === "Commands") palette();
  else if (page === "Replay") replay();
  else if (page === "Checkpoints") checkpoints();
  else if (page === "Workflows") workflows();
  else if (page === "Preview") preview();
  else if (page === "Context") manageContext();
  else drawLive();
}
function navigateSession(s) {
  leaveDesk(() => {
    location.hash = sessionRoute(s.id);
  });
}
function drawLive() {
  const s = activeSession();
  const calls = s.items.flatMap((i) => i.calls || []);
  const focus = [...body.querySelectorAll("button")].indexOf(
    document.activeElement,
  );
  const scroll = body.scrollTop;
  body.replaceChildren();
  if (view === "Inbox") {
    for (const item of pendingItems()) {
      action("Approval · " + (item.command || item.title || s.title), () =>
        leaveDesk(() => {
          const card = [
            ...transcriptEl.querySelectorAll("[data-approval-id]"),
          ].find((c) => c.dataset.approvalId === item.id);
          card?.scrollIntoView({ block: "center" });
          card?.querySelector("button")?.focus({ preventScroll: true });
        }),
      );
    }
    if (state.questions.size)
      action("Answer questions · " + s.title, () =>
        leaveDesk(() => webQuestions.scrollIntoView()),
      );
    for (const other of attention())
      action(
        (other.status === "error" ? "Error" : "Input needed") +
          " · " +
          other.title,
        () => navigateSession(other),
      );
    if (!body.childElementCount)
      element("p", "No outstanding requests in these sessions.");
    if ("Notification" in window && window.isSecureContext) {
      action(
        notifyRequests
          ? "Mute browser notifications"
          : "Notify me while this tab is hidden",
        async () => {
          if (notifyRequests) notifyRequests = false;
          else {
            try {
              notifyRequests =
                (await Notification.requestPermission()) === "granted";
            } catch {
              notifyRequests = false;
            }
            if (!notifyRequests) showToast("Notifications unavailable");
          }
          refreshDesk();
        },
      );
    }
  } else if (view === "Insights") {
    const meter = s.meter;
    element("h3", s.title);
    for (const [label, key] of [
      ["Input", "input"],
      ["Cached input", "cached"],
      ["Output", "output"],
      ["Context remaining", "remaining"],
    ]) {
      element("p", label + " · " + (meter[key] ?? "—") + " tokens");
    }
    const runs = calls.filter((c) => c.verb === "Ran");
    element("h3", "Loaded history");
    element(
      "p",
      runs.length +
        " commands · " +
        runs.filter((c) => c.meta?.some((m) => /^exit (?!0$)/.test(m))).length +
        " nonzero exits",
    );
    const counts = new Map();
    for (const c of runs) counts.set(c.arg, (counts.get(c.arg) || 0) + 1);
    for (const [cmd, n] of [...counts]
      .sort((a, b) => b[1] - a[1])
      .slice(0, 6)) {
      if (n > 1) element("pre", n + "×  " + cmd);
    }
    if (usageBySession.size > 1) {
      element("h3", "Other sessions viewed in this tab");
      for (const [id, other] of usageBySession) {
        if (id !== s.id)
          element(
            "p",
            other.title +
              " · " +
              other.meter.input +
              " in · " +
              other.meter.output +
              " out",
          );
      }
    }
  } else {
    element("h3", s.title + " · " + (state.connected ? s.status : "offline"));
    const plan = s.items.findLast((i) => i.type === "turn_plan");
    for (const st of plan?.steps || [])
      element("p", st.status + " · " + st.step);
    for (const c of calls.filter((c) => c.startedAt)) {
      const row = element("pre", "");
      element("span", elapsedTime(c.startedAt), row).dataset.since =
        c.startedAt;
      row.append("  " + c.arg);
    }
    action(
      "Working diff   +" + state.diffTotalAdd + "  −" + state.diffTotalDel,
      () => leaveDesk(() => setDrawerOpen(true)),
    );
    element("h3", "Verification · detected commands");
    const checks = new Map();
    for (const c of calls) {
      if (["Editing", "Edited"].includes(c.verb))
        for (const v of checks.values()) v.stale = true;
      if (
        !["Ran", "Running"].includes(c.verb) ||
        !/\b(test|check|build|lint|pytest|vitest|jest|tsc|typecheck|clippy)\b/.test(
          c.arg,
        )
      )
        continue;
      const exit = c.meta?.find((m) => m.startsWith("exit "));
      checks.set(c.arg, {
        result: c.startedAt ? "Running" : exit || "Unknown",
        stale: false,
      });
    }
    if (!checks.size) element("p", "No check commands detected.");
    for (const [cmd, v] of checks)
      element(
        "pre",
        (v.stale ? "Edited since · " : "") + v.result + "  " + cmd,
      );
    element(
      "p",
      "Based on recorded file edits and command exits. External changes may be missing.",
    );
    element("h3", "Other sessions");
    for (const other of sessionRows())
      action((other.status || "recent") + " · " + other.title, () =>
        navigateSession(other),
      );
    if (!sessionRows().length) element("p", "No other recent sessions here.");
  }
  body.scrollTop = scroll;
  if (focus >= 0)
    body.querySelectorAll("button")[focus]?.focus({ preventScroll: true });
}
function replay() {
  const events = activeSession()
    .items.flatMap((i) => i.calls || [i])
    .filter((i) => i.type !== "working");
  if (!events.length) return element("p", "No recorded events yet.");
  const range = element("input", "");
  range.type = "range";
  range.min = 0;
  range.max = events.length - 1;
  range.value = range.max;
  range.setAttribute("aria-label", "Event");
  const bar = element("div", "");
  bar.className = "desk-row";
  const step = (delta) => {
    range.value = Number(range.value) + delta;
    range.oninput();
  };
  const prev = action("Previous", () => step(-1), bar);
  const next = action("Next", () => step(1), bar);
  const label = element("h3", "");
  const detail = element("pre", "");
  range.oninput = () => {
    const n = Number(range.value);
    const item = events[n];
    prev.disabled = n === 0;
    next.disabled = n === events.length - 1;
    label.textContent =
      n + 1 + " / " + events.length + " · " + (item.verb || item.type);
    detail.textContent = [
      item.arg,
      item.text,
      item.markdown,
      item.title,
      item.command,
      item.steps?.map((st) => st.step).join("\n"),
      item.meta?.join(" · "),
      item.output,
      item.diff?.map((l) => l.s).join("\n"),
    ]
      .filter(Boolean)
      .join("\n");
  };
  range.oninput();
}
function manageContext() {
  const m = activeSession().meter;
  element("h3", m.used + " / " + m.total + " tokens");
  const bar = element("progress", "");
  bar.max = 100;
  bar.value = m.pct;
  action("Inspect context by source", () => {
    if (sendClientAction({ type: "send_message", text: "/context" })) {
      contextRequested = true;
      desk.close();
    } else showToast("Connect to inspect context");
  });
  contextPins();
  element(
    "p",
    "Compaction replaces older chat history with a summary. Fork first to keep a separate conversation.",
  );
  for (const [label, cmd] of [
    ["Fork conversation", "/fork"],
    ["Compact context", "/compact"],
  ]) {
    action(label, () => {
      if (
        confirm(label + "?") &&
        sendClientAction({ type: "send_message", text: cmd })
      )
        desk.close();
    }).disabled = state.streaming || !state.connected;
  }
}
$("commandsButton").onclick = () => openDesk("Commands");
$("activityButton").onclick = () => openDesk("Activity");
$("inboxButton").onclick = () => openDesk("Inbox");
$("workspaceBack").onclick = () => openDesk("Commands");
$("workspaceClose").onclick = () => desk.close();
desk.addEventListener("close", () => {
  if (desk.open) return;
  body.replaceChildren();
});
setInterval(() => {
  if (!sessionReady || !state.connected || document.hidden) return;
  if (desk.open && view === "Activity") {
    for (const timer of body.querySelectorAll("[data-since]"))
      timer.textContent = elapsedTime(Number(timer.dataset.since));
  }
}, 1000);
setInterval(() => {
  if (sessionReady && state.connected && (!document.hidden || notifyRequests))
    sendClientAction({ type: "list_sessions" });
}, 15000);
