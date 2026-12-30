// Run with playwright-core on NODE_PATH and a matching Chromium browser.
// Set CHROMIUM_PATH to use a local Chromium binary.
const path = require("node:path");
const { chromium } = require("playwright-core");
const fs = require("node:fs");
const assert = require("node:assert/strict");
(async () => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_PATH,
  });
  try {
    const p = await browser.newPage({ viewport: { width: 1200, height: 760 } });
    p.setDefaultTimeout(5000);
    const errors = [];
    p.on("pageerror", (e) => {
      errors.push(e);
      console.log(e);
    });
    const asset = (name) =>
      fs.readFileSync(
        path.join(__dirname, "../codex-rs/tui/src/web_remote", name),
        "utf8",
      );
    const html = asset("ui.html").replace(
      /\/\* (workspace[\w.]+) \*\//g,
      (_, name) => asset(name),
    );
    await p.route("**/*", (route) =>
      route.fulfill(
        route.request().url() === "http://localhost:9000/"
          ? { body: html, contentType: "text/html" }
          : {
              json: route.request().url().includes("/api/files")
                ? ["lib.rs"]
                : { ids: [] },
            },
      ),
    );
    await p.route("**/api/previews/*", (route) =>
      route.request().url().endsWith("/test.png")
        ? route.fulfill({
            contentType: "image/png",
            body: Buffer.from(
              "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
              "base64",
            ),
          })
        : route.fulfill({ status: 404 }),
    );
    let updateGoal, sendEvent;
    await p.routeWebSocket("**/ws", (ws) => {
      sendEvent = (event) => ws.send(JSON.stringify(event));
      updateGoal = (status) =>
        ws.send(
          JSON.stringify({
            type: "goal_updated",
            goal: { status, objective: "Build dashboard" },
          }),
        );
      ws.send(
        JSON.stringify({
          type: "snapshot",
          snapshot: {
            threadId: "12345678-abcd-abcd-abcd-123456789012",
            title: "Build dashboard",
            cwd: "/home/example",
            items: [
              {
                type: "assistant",
                markdown: [
                  '![Example "badge"](sandbox:/tmp/test.png)',
                  "![Gone](sandbox:/tmp/missing.png)",
                  "![Escape](sandbox:/tmp/../test.png)",
                  "`![Code](sandbox:/tmp/test.png)`",
                ].join("\n"),
              },
              {
                type: "tools",
                calls: [
                  { id: "1", verb: "Ran", arg: "cargo test", meta: ["exit 0"] },
                  { id: "2", verb: "Edited", arg: "lib.rs" },
                ],
              },
            ],
          },
        }),
      );
      ws.send(
        JSON.stringify({
          type: "session_list",
          sessions: [
            {
              id: "22345678-abcd-abcd-abcd-123456789012",
              title: "Other work",
              status: "approval",
            },
          ],
        }),
      );
    });
    await p.goto("http://localhost:9000/");
    await p.locator("#inboxButton", { hasText: /Inbox\s*1/ }).waitFor();

    await p.getByText("Gone (preview unavailable)").waitFor();
    await p.waitForFunction(
      () => document.querySelector(".remote-preview")?.naturalWidth === 1,
    );
    const image = p.locator(".remote-preview");
    assert.equal(await image.count(), 1);
    assert.equal(await image.getAttribute("alt"), 'Example "badge"');
    assert.equal(
      await image.locator("..").getAttribute("href"),
      "/api/previews/test.png",
    );
    updateGoal("complete");
    const badge = p.locator("#goalBarBadge");
    await badge.locator(".goal-check").waitFor();
    assert.equal(await p.locator("#goalBarLabel").innerText(), "Complete");
    assert.equal(await p.locator("#goalBarDot").count(), 0);
    for (const [status, icon] of [
      ["paused", "pause"],
      ["blocked", "alert"],
      ["usageLimited", "clock"],
      ["budgetLimited", "clock"],
      ["active", "spinner"],
    ]) {
      updateGoal(status);
      await badge.locator(".goal-" + icon).waitFor();
      assert.equal(await badge.locator("path:visible").count(), 1);
    }
    const badgeAnimation = () =>
      badge.locator("svg").evaluate((el) => getComputedStyle(el).animationName);
    assert.equal(await badgeAnimation(), "spin-once");
    assert.equal(await p.locator("header #connectionPill").count(), 0);
    assert(await p.locator(".sidebar-footer #connectionPill").isVisible());
    const dialog = p.locator("#workspaceDialog");
    const animation = () =>
      dialog.evaluate((el) => getComputedStyle(el).animationName);
    await p.locator("#activityButton").click();
    assert.equal(await animation(), "desk-in");
    const section = (name) => p.locator('[data-activity="' + name + '"]');
    sendEvent({ type: "turn_started" });
    sendEvent({
      type: "turn_plan_updated",
      plan: {
        type: "turn_plan",
        key: "turn-plan",
        steps: [
          { status: "completed", step: "Updated the **goal badges**" },
          { status: "inProgress", step: "Checking `Activity` on mobile" },
          { status: "pending", step: "Rebuild the CLI" },
        ],
      },
    });
    await section("now").locator("code").waitFor();
    assert(await section("now").locator(".goal-spinner").isVisible());
    assert(await section("done").locator(".goal-check").isVisible());
    assert.equal(
      await section("done").locator("strong").innerText(),
      "goal badges",
    );
    assert.match(await section("next").innerText(), /Rebuild the CLI/);
    sendEvent({ type: "turn_completed", status: "interrupted" });
    await section("now").getByText("Work was interrupted.").waitFor();
    assert.match(await section("next").innerText(), /Checking/);
    sendEvent({ type: "user_message", id: "new", text: "New task" });
    sendEvent({ type: "turn_started" });
    sendEvent({
      type: "assistant_done",
      id: "progress",
      markdown: "Reviewing **layout**.",
    });
    await section("now").locator("strong").waitFor();
    assert.doesNotMatch(await dialog.innerText(), /Rebuild the CLI/);
    sendEvent({
      type: "assistant_done",
      id: "checklist",
      markdown: "- [x] **Reviewed** the layout\n- [ ] Try `/web`",
    });
    await section("done").getByText("Reviewed").waitFor();
    assert.equal(await section("next").locator("code").innerText(), "/web");
    await p.keyboard.press("Escape");
    await p.emulateMedia({ reducedMotion: "reduce" });
    assert.equal(await badgeAnimation(), "none");
    await p.locator("#inboxButton").click();
    assert.equal(await animation(), "none");
    await p.keyboard.press("Escape");
    await p.keyboard.press("Alt+k");
    const search = p.getByRole("combobox");
    assert.equal(await p.getByRole("option").count(), 4);
    await p.keyboard.press("ArrowDown");
    assert(await search.evaluate((el) => document.activeElement === el));
    assert.equal(
      await search.getAttribute("aria-activedescendant"),
      "palette-option-1",
    );
    await p.getByText("All commands", { exact: true }).click();
    assert.equal(await p.getByRole("option").count(), 13);
    await search.fill("Other");
    assert.equal(await p.getByRole("option").count(), 1);
    await p.keyboard.press("Tab");
    assert.equal(await search.inputValue(), "Other work");
    await p.keyboard.press("Escape");
    for (const page of [
      "Activity",
      "Inbox",
      "Replay",
      "Context",
      "Checkpoints",
      "Preview",
      "Insights",
      "Workflows",
    ]) {
      await p.keyboard.press("Alt+k");
      await p.getByRole("combobox").fill(page);
      await p
        .locator("#paletteResults button", { hasText: page })
        .first()
        .click();
      await p.locator("#workspaceTitle").filter({ hasText: page }).waitFor();

      if (page === "Activity") {
        assert.doesNotMatch(
          await p.locator("#workspaceBody").innerText(),
          /Verification|Working diff|cargo test|Other sessions/,
        );
      }
      if (page === "Inbox")
        assert.match(
          await p.locator("#workspaceBody").innerText(),
          /Other work/,
        );
      if (page === "Replay")
        await p.getByRole("button", { name: "Previous", exact: true }).click();
      if (page === "Preview") {
        await p
          .getByPlaceholder("http://localhost:5173")
          .fill("http://localhost:3000");
        await p.getByRole("button", { name: "Load", exact: true }).click();
        assert(await p.locator("#workspaceBody iframe").isHidden());
        await p
          .getByPlaceholder("http://localhost:5173")
          .fill("http://127.0.0.1:3000");
        await p.getByRole("button", { name: "Load", exact: true }).click();
        assert(await p.locator("#workspaceBody iframe").isVisible());
      }
      if (page === "Context") {
        await p.getByPlaceholder("Search workspace files…").fill("lib");
        await p.getByRole("button", { name: "Pin lib.rs" }).click();
        assert(
          await p.getByRole("button", { name: "Unpin lib.rs" }).isVisible(),
        );
      }
      if (page === "Workflows") {
        await p.getByRole("button", { name: "Save", exact: true }).click();
        assert(await p.getByRole("button", { name: "Preflight" }).isVisible());
        await p.getByRole("button", { name: "Draft prompt" }).click();
        break;
      }
      await p.keyboard.press("Escape");
    }
    assert.match(await p.locator("#composerInput").inputValue(), /Preflight/);
    await p.setViewportSize({ width: 390, height: 800 });
    await p.keyboard.press("Alt+k");
    await p.getByPlaceholder("Type a command, or search").waitFor();

    assert.match(await p.locator("#composerInput").inputValue(), /Preflight/);
    assert(
      await dialog.evaluate(
        (el) =>
          el.getBoundingClientRect().right <= window.innerWidth &&
          el.scrollWidth <= el.clientWidth,
      ),
    );
    await p.getByPlaceholder("Type a command, or search").fill("insig");
    await p.keyboard.press("Enter");
    assert.equal(await p.locator("#workspaceTitle").innerText(), "Insights");

    const paired = await browser.newPage();
    paired.setDefaultTimeout(5000);
    paired.on("pageerror", (e) => errors.push(e));
    let authorized = false;
    let trusted = false;
    let pairRequest;
    await paired.route("**/*", (route) => {
      const { pathname } = new URL(route.request().url());
      if (pathname === "/")
        return route.fulfill({ body: html, contentType: "text/html" });
      if (pathname === "/api/auth")
        return route.fulfill({ status: authorized ? 204 : 401 });
      if (pathname === "/api/pair/restore") {
        authorized = trusted;
        return route.fulfill({ status: trusted ? 204 : 401 });
      }
      if (pathname === "/api/pair") {
        pairRequest = route.request().postDataJSON();
        authorized = trusted = true;
        return route.fulfill({ status: 204 });
      }
      return route.fulfill({ json: {} });
    });
    await paired.routeWebSocket("**/ws", (ws) =>
      ws.send(
        JSON.stringify({
          type: "snapshot",
          snapshot: {
            threadId: "32345678-abcd-abcd-abcd-123456789012",
            title: "Interrupted work",
            cwd: "/home/example",
            turnStatus: "interrupted",
            items: [
              { key: "user-1", type: "user", text: "Fix it" },
              { key: "asst-1", type: "assistant", markdown: "Half finished" },
            ],
          },
        }),
      ),
    );
    await paired.goto("http://localhost:9000/");
    const pairing = paired.locator("#pairingDialog");
    await pairing.waitFor();
    assert.equal(await paired.locator("#pairingTrust").isChecked(), false);
    await paired.locator("#pairingCode").fill("12345678");
    await paired.getByLabel("Trust this browser for 30 days").check();
    await paired.locator("#pairingSubmit").click();
    await pairing.waitFor({ state: "hidden" });
    assert.deepEqual(pairRequest, { code: "12345678", trust: true });

    authorized = false;
    await paired.reload();
    await paired.getByText("Half finished").waitFor();
    assert(await pairing.isHidden());
    await paired.locator("#activityButton").click();
    await paired
      .locator('[data-activity="now"]')
      .getByText("Work was interrupted.")
      .waitFor();
    assert.doesNotMatch(
      await paired.locator('[data-activity="done"]').innerText(),
      /Half finished/,
    );
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
})();
