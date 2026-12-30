async function checkpoints() {
  const cwd = state.cwd;
  element(
    "p",
    "Tracked regular files only. Up to 8 snapshots and 128 MiB in memory until /web stops. No Git writes.",
  );
  const status = element("pre", "Loading…");
  status.setAttribute("role", "status");
  const list = element("div", "");
  async function request(op, id) {
    if (status.dataset.busy) return;
    status.dataset.busy = "true";
    status.textContent = "Working…";
    try {
      const response = await fetch("/api/checkpoints", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ action: op, id, cwd }),
      });
      if (!response.ok)
        throw new Error("Checkpoint request failed. Check your connection.");
      const result = await response.json();
      if (result.error) throw new Error(result.error);
      status.textContent = "";
      return result;
    } catch (err) {
      status.textContent = err.message;
    } finally {
      delete status.dataset.busy;
    }
  }
  async function load() {
    const data = await request("list");
    if (!data) return;
    list.replaceChildren();
    if (!data.ids.length) element("p", "No checkpoints yet.", list);
    for (const id of data.ids) {
      const label = new Date(Number(id)).toLocaleString();
      element("h3", label, list);
      const bar = element("div", "", list);
      bar.className = "desk-row";
      action(
        "Compare",
        async () => {
          const res = await request("compare", id);
          if (res) status.textContent = res.stat || "No differences.";
        },
        bar,
      );
      action(
        "Recover copy",
        async () => {
          if (
            !confirm(
              "Copy the tracked file contents into a new temporary directory on the Codey host? This leaves your workspace untouched.",
            )
          )
            return;
          const res = await request("recover", id);
          if (res) status.textContent = "Recovered to " + res.path;
        },
        bar,
      );
      action(
        "Discard",
        async () => {
          if (
            confirm("Discard the checkpoint from " + label + "?") &&
            (await request("discard", id))
          )
            load();
        },
        bar,
      );
    }
  }
  action("Save checkpoint", async () => {
    if (await request("save")) load();
  });
  await load();
}

function workflows() {
  const key = "codey.workflows.v1:" + state.cwd;
  let saved;
  try {
    saved = JSON.parse(localStorage.getItem(key) || "[]");
  } catch {
    return element("p", "Browser storage unavailable.");
  }
  const list = element("div", "");
  const name = element("input", "");
  name.placeholder = "Workflow name";
  const steps = element("textarea", "");
  steps.rows = 7;
  steps.placeholder = "One instruction per line";
  for (const field of [name, steps])
    field.setAttribute("aria-label", field.placeholder);
  const note = element(
    "p",
    "Saved in this browser for this folder. Review the draft before sending.",
  );
  const row = element("div", "");
  row.className = "desk-row";
  function fill(item) {
    name.value = item.name;
    steps.value = item.steps;
  }
  function render() {
    list.replaceChildren();
    for (const item of saved) action(item.name, () => fill(item), list);
  }
  function persist(items) {
    try {
      localStorage.setItem(key, JSON.stringify(items));
      saved = items;
      render();
      note.textContent = "Saved in this browser.";
      bumpEl(note, "desk-note-bump");
    } catch {
      note.textContent = "Unable to save. Check browser storage.";
      bumpEl(note, "desk-note-bump");
    }
  }
  function current() {
    const value = { name: name.value.trim(), steps: steps.value.trim() };
    if (value.name && value.steps) return value;
    note.textContent = "Enter a name and at least one step.";
  }
  const others = () => saved.filter((item) => item.name !== name.value.trim());
  action(
    "Save",
    () => {
      const value = current();
      if (
        value &&
        (others().length === saved.length || confirm("Replace this workflow?"))
      )
        persist([...others(), value]);
    },
    row,
  );
  action(
    "Delete",
    () => {
      if (others().length < saved.length && confirm("Delete this workflow?")) {
        persist(others());
        fill({ name: "", steps: "" });
      }
    },
    row,
  );
  action(
    "Draft prompt",
    () => {
      const value = current();
      if (!value) return;
      const tasks = value.steps
        .split("\n")
        .filter((x) => x.trim())
        .map((x, i) => i + 1 + ". " + x.trim());
      leaveDesk(() => {
        setPromptText(
          [getPromptText(), "Workflow: " + value.name, ...tasks]
            .filter(Boolean)
            .join("\n"),
          true,
        );
        resizeComposer();
        focusComposer();
      });
    },
    row,
  );
  fill(
    saved[0] || {
      name: "Preflight",
      steps:
        "Review changes for regressions\nRun relevant checks\nSummarize risks and failures",
    },
  );
  render();
}

function preview() {
  const source = element("input", "");
  source.placeholder = "http://localhost:5173";
  source.setAttribute("aria-label", "Development server URL");
  const hint = element(
    "p",
    "Use a browser-accessible development server on a different hostname to isolate pairing cookies. Some apps block embedding.",
  );
  const detected = new Set();
  for (const item of activeSession().items) {
    for (const call of item.calls || []) {
      for (const url of (call.output || "").match(
        /https?:\/\/(?:localhost|127\.0\.0\.1|0\.0\.0\.0):[0-9]{1,5}\b/g,
      ) || [])
        detected.add(url);
    }
  }
  for (const url of [...detected].reverse().slice(0, 3)) {
    action("Use " + url, () => {
      const target = new URL(url);
      if (
        target.hostname === location.hostname ||
        target.hostname === "0.0.0.0"
      ) {
        target.hostname =
          location.hostname === "localhost" ? "127.0.0.1" : "localhost";
      }
      source.value = target.href;
      source.focus();
    });
  }
  const row = element("div", "");
  row.className = "desk-row";
  const frame = element("iframe", "");
  frame.title = "Application preview";
  frame.hidden = true;
  frame.sandbox = "allow-scripts allow-forms";
  frame.referrerPolicy = "no-referrer";
  function load() {
    try {
      const url = new URL(source.value);
      if (
        !["http:", "https:"].includes(url.protocol) ||
        url.hostname === location.hostname ||
        url.username ||
        url.password
      )
        throw new Error();
      frame.hidden = false;
      frame.src = url.href;
      hint.textContent =
        "Sandboxed preview. Embedded apps may restrict storage or framing.";
    } catch {
      hint.textContent =
        "Use an HTTP(S) address on a different hostname from " +
        location.hostname +
        ".";
    }
  }
  action("Load", load, row);
  source.onkeydown = (e) => {
    if (e.key === "Enter") load();
  };
  const sizeBtns = [];
  for (const [label, width] of [
    ["Phone", "390px"],
    ["Tablet", "768px"],
    ["Full", "100%"],
  ]) {
    const btn = action(
      label,
      () => {
        frame.style.width = width;
        for (const b of sizeBtns) b.classList.toggle("preview-active", b === btn);
      },
      row,
    );
    if (label === "Full") btn.classList.add("preview-active");
    sizeBtns.push(btn);
  }
  source.focus();
}

// Preserve references across compaction without silently changing prompts.
const filePins = new Map();
function contextPins() {
  const id = activeSession().id;
  if (!id) return;
  if (!filePins.has(id)) filePins.set(id, new Set());
  const pins = filePins.get(id);
  element("h3", "Pinned references");
  element(
    "p",
    "Keep file paths in this tab across compaction. Add them to a draft when needed.",
  );
  const search = element("input", "");
  search.placeholder = "Search workspace files…";
  search.setAttribute("aria-label", search.placeholder);
  const results = element("div", "");
  const selected = element("div", "");
  function renderPins() {
    selected.replaceChildren();
    let i = 0;
    for (const path of pins) {
      const btn = action(
        "Unpin " + path,
        () => {
          pins.delete(path);
          renderPins();
        },
        selected,
      );
      btn.style.setProperty("--desk-i", String(i++));
      btn.classList.add("desk-item-in");
    }
    if (pins.size)
      action(
        "Add references to draft",
        () =>
          leaveDesk(() => {
            setPromptText(
              [
                getPromptText(),
                "Refer to these workspace files:",
                ...Array.from(pins, (p) => "- " + JSON.stringify(p)),
              ]
                .filter(Boolean)
                .join("\n"),
              true,
            );
            resizeComposer();
          }),
        selected,
      );
  }
  let timer;
  search.oninput = () => {
    clearTimeout(timer);
    const query = search.value.trim();
    results.replaceChildren();
    if (!query) return;
    timer = setTimeout(async () => {
      try {
        const response = await fetch(
          "/api/files?q=" + encodeURIComponent(query),
        );
        if (!response.ok) throw new Error();
        const paths = await response.json();
        if (search.value.trim() !== query) return;
        for (const path of paths.slice(0, 6))
          action(
            "Pin " + path,
            () => {
              pins.add(path);
              results.replaceChildren();
              search.value = "";
              renderPins();
            },
            results,
          );
        if (!paths.length) element("p", "No matching files.", results);
      } catch {
        element("p", "File search unavailable.", results);
      }
    }, 220);
  };
  renderPins();
}
