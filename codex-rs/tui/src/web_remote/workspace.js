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
    const inboxBtn = $("inboxButton");
    const countChanged = count > lastCount;
    inboxBtn.replaceChildren("Inbox");
    if (count > 0) {
      const badge = document.createElement("span");
      badge.className = "inbox-count";
      badge.textContent = String(count);
      inboxBtn.append(badge);
    }
    inboxBtn.classList.toggle("waiting", count > 0);
    if (countChanged) bumpEl(inboxBtn, "count-bump");
    if (desk.open && ["Activity", "Inbox", "Insights"].includes(view))
      drawLive();
  });
}
function openDesk(page) {
  closeAllPopovers();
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
// Use the current request's progress, never infer task completion from a shell exit.
function activitySummary(session) {
  const items = session.items.slice(
    Math.max(
      0,
      session.items.findLastIndex((i) => i.type === "user"),
    ),
  );
  const plan = items.findLast((i) => i.type === "turn_plan");
  const update = items.findLast(
    (i) => i.type === "assistant" && i.markdown?.trim(),
  );
  const report = update?.markdown || "";
  const done = [],
    current = [],
    next = [];
  for (const { status, step } of plan?.steps || []) {
    if (!step?.trim()) continue;
    if (status === "completed") done.push(step);
    else if (state.streaming && ["inProgress", "in_progress"].includes(status))
      current.push(step);
    else next.push(step);
  }

  // An assistant can provide a Markdown checklist without using the plan tool.
  if (!plan?.steps?.length) {
    const checklist = items.findLast(
      (i) =>
        ["assistant", "plan"].includes(i.type) &&
        /^\s*[-*] \[[ xX]\] /m.test(i.markdown),
    );
    for (const match of checklist?.markdown.matchAll(
      /^\s*[-*] \[([ xX])\] (.+)$/gm,
    ) || []) {
      (match[1] === " " ? next : done).push(match[2]);
    }
  }
  const concise = (text) => {
    const lead = text?.trim().split(/\n\s*\n/)[0] || "";
    if (lead.length <= 240) return lead;
    return lead.slice(0, 240).replace(/\s+\S*$/, "") + "…";
  };
  const goal = session.goal;
  const waiting = pendingItems().length
    ? "Waiting for your approval."
    : state.questions.size
      ? "Waiting for your answer."
      : "";
  const paused = goal && !["active", "complete"].includes(goal.status);
  const summary = concise(report);
  const stopped =
    session.turnStatus === "failed"
      ? "The last run failed."
      : session.turnStatus === "interrupted"
        ? "Work was interrupted."
        : "";
  if (!state.connected)
    current.unshift("Disconnected. Showing the last known progress.");
  else if (waiting) current.unshift(waiting);
  else if (!state.streaming) {
    if (stopped) current.push(stopped);
    else if (paused) current.push(goalStatusMeta(goal.status).label);
    else if (goal?.status === "complete") current.push("Goal complete.");
    else current.push("No work running.");
  } else if (!current.length) {
    const latest = summary && !/^[-*] \[[ xX]\]/m.test(summary) ? summary : "";
    current.push(
      latest ||
        concise(plan?.explanation) ||
        concise(goal?.objective) ||
        "Working on your request…",
    );
  }
  if (!done.length && !plan?.steps?.length && !next.length) {
    if (goal?.status === "complete" && goal.objective)
      done.push(concise(goal.objective));
    else if (
      !state.streaming &&
      !paused &&
      !waiting &&
      !stopped &&
      summary &&
      items.at(-1) === update
    )
      done.push(summary);
  }
  return [
    ["now", "Happening now", current, ""],
    ["done", "Done", done, "No completed steps reported."],
    [
      "next",
      "Still to do",
      next,
      done.length && plan?.steps?.length && !state.streaming && !stopped
        ? "All planned steps complete."
        : "No pending steps listed.",
    ],
  ];
}

function drawActivity(session) {
  for (const [key, heading, entries, empty] of activitySummary(session)) {
    let section = body.querySelector('[data-activity="' + key + '"]');
    if (!section) {
      section = element("section", "");
      section.dataset.activity = key;
      element("h3", heading, section).prepend(
        goalBarBadge.querySelector("svg").cloneNode(true),
      );
      element("div", "", section).className = "plan-markdown";
    }
    let icon = "idle";
    if (key === "done" && entries.length) icon = "complete";
    if (key === "now" && state.connected) {
      if (pendingItems().length || state.questions.size) icon = "paused";
      else if (state.streaming) icon = "active";
      else if (session.goal && session.goal.status !== "active")
        icon = goalStatusMeta(session.goal.status).cls;
    }
    section.firstElementChild.className = "goal-indicator " + icon;
    const content = section.lastElementChild;
    const signature = JSON.stringify([entries, empty]);
    if (content.activitySignature === signature) continue;
    const hadSignature = content.activitySignature !== undefined;
    content.activitySignature = signature;
    content.replaceChildren();
    if (hadSignature) bumpEl(content, "activity-swap");
    if (!entries.length) {
      element("p", empty, content).className = "activity-empty";
      continue;
    }
    const append = (lines, parent) => {
      const list = element("ul", "", parent);
      for (const text of lines)
        element("li", "", list).innerHTML = renderMarkdown(text);
    };
    if (entries.length === 1) content.innerHTML = renderMarkdown(entries[0]);
    else append(entries.slice(0, 3), content);
    if (entries.length > 3) {
      const details = element("details", "", content);
      element("summary", "Show " + (entries.length - 3) + " more", details);
      append(entries.slice(3), details);
    }
  }
}

function drawLive() {
  const s = activeSession();
  if (view === "Activity") return drawActivity(s);
  const calls = s.items.flatMap((i) => i.calls || []);
  const focus = [...body.querySelectorAll("button")].indexOf(
    document.activeElement,
  );
  const scroll = body.scrollTop;
  body.replaceChildren();
  if (view === "Inbox") {
    for (const item of pendingItems()) {
      action("Approval: " + (item.command || item.title || s.title), () =>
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
      action("Answer questions: " + s.title, () =>
        leaveDesk(() => webQuestions.scrollIntoView()),
      );
    for (const other of attention())
      action(
        (other.status === "error" ? "Error" : "Input needed") +
          ": " +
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
      element("p", label + ": " + (meter[key] ?? "—") + " tokens");
    }
    const runs = calls.filter((c) => c.verb === "Ran");
    element("h3", "Loaded history");
    element(
      "p",
      runs.length +
        " commands, " +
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
              " (" +
              other.meter.input +
              " in, " +
              other.meter.output +
              " out)",
          );
      }
    }
  }
  body.scrollTop = scroll;
  let deskIdx = 0;
  for (const child of body.children) {
    child.style.setProperty("--desk-i", String(deskIdx++));
    child.classList.add("desk-item-in");
  }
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
  let lastReplayIndex = null;
  range.oninput = () => {
    const n = Number(range.value);
    const item = events[n];
    prev.disabled = n === 0;
    next.disabled = n === events.length - 1;
    label.textContent =
      n + 1 + " / " + events.length + " — " + (item.verb || item.type);
    detail.textContent = [
      item.arg,
      item.text,
      item.markdown,
      item.title,
      item.command,
      item.steps?.map((st) => st.step).join("\n"),
      item.meta?.join(", "),
      item.output,
      item.diff?.map((l) => l.s).join("\n"),
    ]
      .filter(Boolean)
      .join("\n");
    if (lastReplayIndex !== null && lastReplayIndex !== n) {
      bumpEl(label, "desk-note-bump");
      bumpEl(detail, "replay-swap");
    }
    lastReplayIndex = n;
  };
  range.oninput();
}
function manageContext() {
  const m = activeSession().meter;
  element("h3", m.used + " / " + m.total + " tokens");
  const bar = element("progress", "");
  bar.max = 100;
  bar.value = 0;
  requestAnimationFrame(() => {
    bar.value = m.pct;
  });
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
  if (sessionReady && state.connected && (!document.hidden || notifyRequests))
    sendClientAction({ type: "list_sessions" });
}, 15000);
