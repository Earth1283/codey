// Keep the initial list short. Search always includes every command and session.
const recentCommands = [];
function palette() {
  const commands = [
    ["Activity", "Workspace"],
    ["Working diff", ALT_KEY + "D", () => leaveDesk(() => setDrawerOpen(true))],
    ["Context", "Session"],
    ["New session", ALT_KEY + "N", () => leaveDesk(createNewSession)],
    ["Inbox", "Workspace"],
    ["Replay", "Session"],
    ["Checkpoints", "Workspace"],
    ["Preview", "Workspace"],
    ["Workflows", "Workspace"],
    ["Insights", "Session"],
    [
      "Plan files",
      ALT_KEY + "P",
      () => leaveDesk(() => setPlansDrawerOpen(true)),
    ],
    [
      "Keyboard shortcuts",
      "Help",
      () => leaveDesk(() => setShortcutsOpen(true)),
    ],
  ].map(([label, hint, run]) => ({
    label,
    hint,
    run: run || (() => openDesk(label)),
  }));
  const sessions = sessionRows().map((s) => ({
    label: s.title,
    hint: "Session",
    run: () => navigateSession(s),
  }));
  const field = element("div", "");
  field.className = "palette-search";
  const ghost = element("div", "", field);
  ghost.setAttribute("aria-hidden", "true");
  const typed = element("span", "", ghost);
  const completion = element("span", "", ghost);
  const input = element("input", "", field);
  input.placeholder = "Type a command, or search";
  input.setAttribute("aria-label", "Find a command or session");
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-expanded", "true");
  input.setAttribute("aria-controls", "paletteResults");
  input.setAttribute("aria-autocomplete", "both");
  input.autocomplete = "off";
  input.spellcheck = false;
  const close = action("Esc", () => desk.close(), field);
  close.setAttribute("aria-label", "Close");
  const list = element("div", "");
  list.id = "paletteResults";
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Results");
  const footer = element("footer", "");
  const keycaps = new Map();
  for (const [key, verb] of [
    ["↵", "run"],
    ["Tab", "complete"],
    ["↑↓", "move"],
  ]) {
    const hint = element("span", "", footer);
    const kbd = element("kbd", key, hint);
    keycaps.set(key, kbd);
    hint.append(verb);
  }
  let expanded = false;
  let selected = -1;
  let rows = [];
  let highlight = null;
  function pulseKeycap(key) {
    const el = keycaps.get(key);
    if (!el) return;
    el.classList.remove("kbd-active");
    void el.offsetWidth;
    el.classList.add("kbd-active");
    clearTimeout(el._kTimer);
    el._kTimer = setTimeout(() => el.classList.remove("kbd-active"), 160);
  }
  const toggle = action(
    "All commands",
    () => {
      expanded = !expanded;
      input.value = "";
      render();
      input.focus();
    },
    footer,
  );

  function positionHighlight(instant) {
    if (!highlight || !rows.length || selected < 0) return;
    const option = rows[selected].option;
    const prev = highlight.style.transition;
    if (instant) highlight.style.transition = "none";
    highlight.style.setProperty("--hl-y", option.offsetTop + "px");
    highlight.style.setProperty("--hl-h", option.offsetHeight + "px");
    highlight.classList.add("ready");
    if (instant) {
      void highlight.offsetHeight;
      highlight.style.transition = prev;
    }
  }

  function choose(index, instant = false) {
    if (!rows.length) return;
    rows[selected]?.option.setAttribute("aria-selected", "false");
    selected = (index + rows.length) % rows.length;
    const { option, item } = rows[selected];
    option.setAttribute("aria-selected", "true");
    input.setAttribute("aria-activedescendant", option.id);
    typed.textContent = input.value;
    completion.textContent =
      input.value &&
      item.label.toLowerCase().startsWith(input.value.toLowerCase())
        ? item.label.slice(input.value.length)
        : "";
    ghost.scrollLeft = input.scrollLeft;
    positionHighlight(instant);
  }

  function addGroup(name, items) {
    if (!items.length) return;
    const heading = element("div", name, list);
    heading.className = "palette-group";
    heading.setAttribute("role", "presentation");
    for (const item of items) {
      const index = rows.length;
      const option = action(
        "",
        () => {
          if (commands.includes(item)) {
            const old = recentCommands.indexOf(item.label);
            if (old >= 0) recentCommands.splice(old, 1);
            recentCommands.unshift(item.label);
            recentCommands.length = Math.min(3, recentCommands.length);
          }
          item.run();
        },
        list,
      );
      option.id = "palette-option-" + index;
      option.className = "palette-row-in";
      option.style.setProperty("--row-i", String(index));
      option.tabIndex = -1;
      option.setAttribute("role", "option");
      option.setAttribute("aria-selected", "false");
      option.onpointermove = (e) => {
        if (e.pointerType === "mouse" && selected !== index) choose(index);
      };
      element("span", item.label, option);
      element("small", item.hint, option);
      rows.push({ option, item });
    }
  }

  function render() {
    const query = input.value.trim().toLowerCase();
    list.replaceChildren();
    highlight = element("div", "", list);
    highlight.className = "palette-highlight";
    highlight.setAttribute("aria-hidden", "true");
    list.scrollTop = 0;
    rows = [];
    selected = -1;
    completion.textContent = "";
    input.removeAttribute("aria-activedescendant");
    toggle.hidden = Boolean(query);
    toggle.textContent = expanded ? "Suggestions" : "All commands";
    if (query) {
      const matching = (items) =>
        items
          .filter((item) => item.label.toLowerCase().includes(query))
          .sort(
            (a, b) =>
              a.label.toLowerCase().indexOf(query) -
              b.label.toLowerCase().indexOf(query),
          );
      addGroup("Commands", matching(commands));
      addGroup("Sessions", matching(sessions));
    } else if (expanded) {
      addGroup("Commands", commands);
      addGroup("Sessions", sessions);
    } else {
      addGroup(
        "Recent",
        recentCommands.map((label) => commands.find((c) => c.label === label)),
      );
      const suggestions = commands.filter(
        (c) => !recentCommands.includes(c.label),
      );
      if (pendingItems().length || attention().length || state.questions.size) {
        suggestions.sort(
          (a, b) => Number(b.label === "Inbox") - Number(a.label === "Inbox"),
        );
      }
      addGroup("Suggested", suggestions.slice(0, 4 - rows.length));
    }
    if (!rows.length) element("p", "No matching commands or sessions", list);
    choose(0, true);
    requestAnimationFrame(() => positionHighlight(true));
  }
  input.oninput = render;
  input.onscroll = () => {
    ghost.scrollLeft = input.scrollLeft;
  };
  input.onkeydown = (e) => {
    if (e.isComposing || !rows.length) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      pulseKeycap("↑↓");
      choose(selected + (e.key === "ArrowDown" ? 1 : -1));
      rows[selected].option.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter") {
      e.preventDefault();
      pulseKeycap("↵");
      rows[selected].option.click();
    } else if (
      e.key === "Tab" &&
      !e.shiftKey &&
      input.value !== rows[selected].item.label
    ) {
      e.preventDefault();
      pulseKeycap("Tab");
      input.value = rows[selected].item.label;
      render();
    }
  };
  render();
  input.focus();
}
