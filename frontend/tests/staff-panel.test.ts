import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Interactive JSDOM tests covering StaffPanel and useAdminActions end-to-end
// (state refreshes, RBAC guards, queues, error paths, busy guard, and 401 logout).
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find((asset) => asset.type === "chunk" && asset.isEntry)!.code;

type FetchHandler = (
  url: string,
  init: RequestInit | undefined,
  method: string,
) => Response | Promise<Response> | undefined;

async function until(check: () => boolean, message = "Expected UI update did not arrive") {
  for (let i = 0; i < 300; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail(message);
}

function setInputValue(window: Window, el: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(
    el,
    value,
  );
  el.dispatchEvent(new window.Event("input", { bubbles: true }));
}

function setSelectValue(window: Window, el: HTMLSelectElement, value: string) {
  Object.getOwnPropertyDescriptor(window.HTMLSelectElement.prototype, "value")!.set!.call(
    el,
    value,
  );
  el.dispatchEvent(new window.Event("change", { bubbles: true }));
}

function buttonByText(doc: Document, label: string, scope: ParentNode = doc) {
  return [...scope.querySelectorAll("button")].find(
    (b) => b.textContent?.trim() === label,
  );
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function staffSection(doc: Document): HTMLElement {
  const section = [...doc.querySelectorAll("section.card")].find((el) =>
    /Owner Control Panel|Staff Admin Panel/.test(el.textContent ?? ""),
  ) as HTMLElement | undefined;
  assert.ok(section, "StaffPanel section should be rendered");
  return section;
}

function app(t: test.TestContext, handler: FetchHandler) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/",
    runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  window.Headers = Headers;
  window.localStorage.setItem("osu_aio_token", "mock-token");
  window.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input.toString();
    const method = (init?.method ?? "GET").toUpperCase();
    const custom = handler(url, init, method);
    if (custom !== undefined) return custom;
    if (url.startsWith("/api/users/me/friends")) return Response.json([]);
    if (url.startsWith("/api/leaderboard")) return Response.json([]);
    if (url.startsWith("/api/scores/recent")) return Response.json([]);
    if (url === "/api/beatmaps") return Response.json([]);
    if (url === "/api/health") return Response.json({ status: "ok", server_name: "Test" });
    if (url === "/api/stats") return Response.json({ live_announcement: null });
    if (url === "/api/admin/invites") return Response.json({ invites: [] });
    if (url === "/api/admin/rank-requests") return Response.json({ requests: [] });
    if (url === "/api/admin/flags") return Response.json({ flags: [] });
    if (url.startsWith("/api/admin/audit")) return Response.json([]);
    return Response.json([]);
  }) as typeof window.fetch;
  window.eval(code);
  return { doc, window };
}

function makeUsers() {
  return [
    { id: 1, username: "BanchoBot", country: "JP", privileges: 64, role: "owner", restricted: false },
    { id: 2, username: "OwnerUser", country: "TH", privileges: 64, role: "owner", restricted: false },
    { id: 3, username: "TargetPlayer", country: "TH", privileges: 1, role: "player", restricted: false },
  ];
}

test("restrict and unrestrict round-trip refreshes badges, buttons, and audit log", async (t) => {
  const users = makeUsers();
  const audit: Array<Record<string, unknown>> = [];
  const calls: Array<{ url: string; method: string; auth: string | null; body: unknown }> = [];

  const { doc } = app(t, (url, init, method) => {
    if (url === "/api/auth/me") return Response.json({ user: users[1] });
    if (url === "/api/admin/users") return Response.json(users);
    if (url.startsWith("/api/admin/audit")) return Response.json(audit);
    if (url === "/api/admin/users/3/restrict" && method === "PATCH") {
      const parsed = JSON.parse(String(init?.body ?? "{}"));
      calls.push({
        url,
        method,
        auth: new Headers(init?.headers).get("Authorization"),
        body: parsed,
      });
      users[2] = { ...users[2], restricted: Boolean(parsed.restricted) };
      audit.unshift({
        id: audit.length + 1,
        actor_id: 2,
        actor_username: "OwnerUser",
        action: parsed.restricted ? "restrict_user" : "unrestrict_user",
        target_type: "user",
        target_id: "3",
        details: "round-trip",
        created_at: "2026-12-23 11:00:00",
      });
      return Response.json({ user: users[2] });
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("TargetPlayer"));
  const panel = staffSection(doc);

  const restrictBtn = buttonByText(doc, "Restrict", panel);
  assert.ok(restrictBtn, "Restrict button should render for TargetPlayer");
  restrictBtn.click();

  await until(() => (panel.textContent ?? "").includes("TargetPlayer is now restricted"));
  await until(() => (panel.textContent ?? "").includes("restrict_user"));
  assert.equal(calls.length, 1);
  assert.equal(calls[0].auth, "Bearer mock-token");
  assert.deepEqual(calls[0].body, { restricted: true });
  assert.ok(buttonByText(doc, "Unrestrict", panel), "Button should toggle to Unrestrict");
  assert.match(panel.textContent ?? "", /Restricted/);
  assert.equal(panel.querySelector('[role="status"]')?.className, "msg ok");

  buttonByText(doc, "Unrestrict", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("TargetPlayer is now unrestricted"));
  await until(() => (panel.textContent ?? "").includes("unrestrict_user"));
  assert.equal(calls.length, 2);
  assert.deepEqual(calls[1].body, { restricted: false });
  assert.ok(buttonByText(doc, "Restrict", panel), "Button should toggle back to Restrict");
  assert.doesNotMatch(panel.textContent ?? "", /\bRestricted\b/);
});

test("owner role change refreshes staff data and admin hides role selects and privileged resets", async (t) => {
  await t.test("owner changes role", async (sub) => {
    const users = makeUsers();
    let meCalls = 0;
    let patchBody: unknown = null;
    const { doc, window } = app(sub, (url, init, method) => {
      if (url === "/api/auth/me") {
        meCalls++;
        return Response.json({ user: users[1] });
      }
      if (url === "/api/admin/users") return Response.json(users);
      if (url === "/api/admin/users/3/role" && method === "PATCH") {
        patchBody = JSON.parse(String(init?.body ?? "{}"));
        users[2] = { ...users[2], role: "mod", privileges: 16 };
        return Response.json({ user: users[2] });
      }
      return undefined;
    });

    await until(() => !!doc.querySelector('[aria-label="Role for TargetPlayer"]'));
    const beforeMe = meCalls;
    const select = doc.querySelector('[aria-label="Role for TargetPlayer"]') as HTMLSelectElement;
    setSelectValue(window as never, select, "mod");

    await until(() => (doc.body.textContent ?? "").includes("Updated TargetPlayer to MOD"));
    await until(() => meCalls > beforeMe);
    assert.deepEqual(patchBody, { role: "mod" });
    assert.equal(
      (doc.querySelector('[aria-label="Role for TargetPlayer"]') as HTMLSelectElement).value,
      "mod",
    );
  });

  await t.test("admin sees Staff Admin Panel with no role dropdowns and player-only reset buttons", async (sub) => {
    const adminUsers = [
      { id: 1, username: "BanchoBot", country: "JP", privileges: 64, role: "owner", restricted: false },
      { id: 2, username: "OwnerUser", country: "TH", privileges: 64, role: "owner", restricted: false },
      { id: 4, username: "AdminUser", country: "TH", privileges: 32, role: "admin", restricted: false },
      { id: 5, username: "RegularUser", country: "US", privileges: 1, role: "player", restricted: false },
    ];
    const { doc } = app(sub, (url) => {
      if (url === "/api/auth/me") return Response.json({ user: adminUsers[2] });
      if (url === "/api/admin/users") return Response.json(adminUsers);
      return undefined;
    });

    await until(() => (doc.body.textContent ?? "").includes("RegularUser"));
    const panel = staffSection(doc);
    assert.match(panel.textContent ?? "", /Staff Admin Panel/);
    assert.doesNotMatch(panel.textContent ?? "", /Owner Control Panel/);
    assert.equal(
      panel.querySelectorAll('select[aria-label^="Role for "]').length,
      0,
      "Admins must not see role dropdowns",
    );
    const resetButtons = [...panel.querySelectorAll("button")].filter(
      (b) => b.textContent?.trim() === "Reset PW",
    );
    assert.equal(resetButtons.length, 1, "Only RegularUser should show Reset PW for admin");
  });
});

test("invite code lifecycle supports create, copy, and revoke", async (t) => {
  const invites: Array<Record<string, unknown>> = [];
  const copied: string[] = [];
  let deletedPath = "";

  const { doc, window } = app(t, (url, _init, method) => {
    if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
    if (url === "/api/admin/users") return Response.json(makeUsers());
    if (url === "/api/admin/invites" && method === "GET") return Response.json({ invites });
    if (url === "/api/admin/invites" && method === "POST") {
      invites.push({
        code: "INV-TEST-1",
        uses: 0,
        max_uses: 1,
        expires_at: null,
        revoked: false,
      });
      return Response.json({ code: "INV-TEST-1" }, { status: 201 });
    }
    if (url === "/api/admin/invites/INV-TEST-1" && method === "DELETE") {
      deletedPath = url;
      invites[0] = { ...invites[0], revoked: true };
      return Response.json({ ok: true });
    }
    return undefined;
  });

  Object.defineProperty(window.navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        copied.push(text);
      },
    },
  });

  await until(() => (doc.body.textContent ?? "").includes("No invite codes created yet."));
  const panel = staffSection(doc);

  buttonByText(doc, "Create Invite", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("Created invite: INV-TEST-1"));
  await until(() => !!buttonByText(doc, "Copy", panel));
  assert.match(panel.textContent ?? "", /0\/1/);
  assert.match(panel.textContent ?? "", /Active/);

  buttonByText(doc, "Copy", panel)!.click();
  await until(() => copied.length === 1);
  assert.deepEqual(copied, ["INV-TEST-1"]);

  buttonByText(doc, "Revoke", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("Revoked invite INV-TEST-1"));
  assert.equal(deletedPath, "/api/admin/invites/INV-TEST-1");
  assert.match(panel.textContent ?? "", /Revoked/);
  assert.equal(buttonByText(doc, "Revoke", panel), undefined);
});

test("password reset token can be issued and dismissed, and bot row is protected", async (t) => {
  const users = makeUsers();
  let resetPosts = 0;

  const { doc } = app(t, (url, _init, method) => {
    if (url === "/api/auth/me") return Response.json({ user: users[1] });
    if (url === "/api/admin/users") return Response.json(users);
    if (url === "/api/admin/users/3/reset-token" && method === "POST") {
      resetPosts++;
      return Response.json({ token: "RST-ONCE-999" });
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("BanchoBot"));
  const panel = staffSection(doc);
  const botRow = [...panel.querySelectorAll("tbody tr")].find((r) =>
    (r.textContent ?? "").includes("BanchoBot"),
  );
  assert.ok(botRow, "BanchoBot row should be visible");
  assert.equal(buttonByText(doc, "Restrict", botRow), undefined);
  assert.equal(buttonByText(doc, "Reset PW", botRow), undefined);

  const targetRow = [...panel.querySelectorAll("tbody tr")].find((r) =>
    (r.textContent ?? "").includes("TargetPlayer"),
  )!;
  buttonByText(doc, "Reset PW", targetRow)!.click();

  await until(() => (panel.textContent ?? "").includes("RST-ONCE-999"));
  assert.equal(resetPosts, 1);
  assert.match(panel.textContent ?? "", /One-time reset token for TargetPlayer:/);

  buttonByText(doc, "Dismiss", panel)!.click();
  await until(() => !(panel.textContent ?? "").includes("RST-ONCE-999"));
});

test("beatmap status update and Bancho sync refresh the beatmap table", async (t) => {
  const md5 = "c".repeat(32);
  const beatmaps = [
    {
      id: 101,
      set_id: 202,
      md5,
      artist: "Tester",
      title: "Test Song",
      version: "Hard",
      creator: "Mapper",
      mode: 0,
      status: 0,
      stars: 4.5,
      bpm: 180,
      max_combo: 400,
    },
  ];
  let patchBody: unknown = null;
  let syncCalls = 0;

  const { doc, window } = app(t, (url, init, method) => {
    if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
    if (url === "/api/admin/users") return Response.json(makeUsers());
    if (url === "/api/beatmaps" && method === "GET") return Response.json(beatmaps);
    if (url === `/api/admin/beatmaps/${md5}/status` && method === "PATCH") {
      patchBody = JSON.parse(String(init?.body ?? "{}"));
      beatmaps[0] = { ...beatmaps[0], status: Number((patchBody as { status: number }).status) };
      return Response.json({ beatmap: beatmaps[0] });
    }
    if (url === "/api/beatmaps/sync" && method === "POST") {
      syncCalls++;
      return Response.json({ synced: 4 });
    }
    return undefined;
  });

  await until(() => !!doc.querySelector('[aria-label="Status for Test Song"]'));
  const select = doc.querySelector('[aria-label="Status for Test Song"]') as HTMLSelectElement;
  setSelectValue(window as never, select, "2");

  await until(() => (doc.body.textContent ?? "").includes("Updated Test Song status"));
  assert.deepEqual(patchBody, { status: 2 });
  assert.equal(
    (doc.querySelector('[aria-label="Status for Test Song"]') as HTMLSelectElement).value,
    "2",
  );

  const panel = staffSection(doc);
  buttonByText(doc, "Sync Beatmaps", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("Synced 4 beatmap(s) from Bancho"));
  assert.equal(syncCalls, 1);
});

test("live announcement banner publishes and clears cleanly", async (t) => {
  let liveAnnouncement: string | null = null;
  const patchBodies: Array<unknown> = [];

  let statsLoaded = false;
  const { doc, window } = app(t, (url, init, method) => {
    if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
    if (url === "/api/admin/users") return Response.json(makeUsers());
    if (url === "/api/stats") {
      statsLoaded = true;
      return Response.json({ live_announcement: liveAnnouncement });
    }
    if (url === "/api/admin/announcement" && method === "PUT") {
      const parsed = JSON.parse(String(init?.body ?? "{}"));
      patchBodies.push(parsed);
      liveAnnouncement = parsed.message ?? null;
      return Response.json({ ok: true });
    }
    return undefined;
  });

  await until(() => statsLoaded && !!doc.querySelector('[aria-label="Live announcement"]'));
  await delay(20);
  const panel = staffSection(doc);
  const input = doc.querySelector('[aria-label="Live announcement"]') as HTMLInputElement;
  setInputValue(window as never, input, "Maintenance at 03:00 UTC");
  await until(() => input.value === "Maintenance at 03:00 UTC");

  buttonByText(doc, "Publish Banner", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("Maintenance at 03:00 UTC"));
  assert.deepEqual(patchBodies[0], { message: "Maintenance at 03:00 UTC" });

  buttonByText(doc, "Clear Banner", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("No live announcement."));
  assert.deepEqual(patchBodies[1], { message: null });
  await until(
    () =>
      (doc.querySelector('[aria-label="Live announcement"]') as HTMLInputElement).value === "",
  );
});

test("rank request and anti-cheat queues resolve items and enforce guards", async (t) => {
  let requests = [
    {
      id: 10,
      beatmap_md5: "a".repeat(32),
      artist: "ArtA",
      title: "MapTen",
      version: "Insane",
      stars: 5.1,
      target_status: 2,
      note: "Please rank",
      requester_username: "Alice",
    },
    {
      id: 11,
      beatmap_md5: "b".repeat(32),
      artist: "ArtB",
      title: "MapEleven",
      version: "Extra",
      stars: 6.2,
      target_status: 5,
      note: "",
      requester_username: "Bob",
    },
  ];
  let flags = [
    {
      id: 20,
      score_id: 99,
      user_id: 3,
      username: "TargetPlayer",
      country: "TH",
      user_restricted: false,
      user_role: "player",
      artist: "FlagArt",
      title: "SuspectMap",
      version: "Insane",
      pp: 300.0,
      accuracy: 99.1,
      has_replay: true,
      flag_type: "timewarp_cadence",
      severity: "high",
      details: "median dt < 2.0",
    },
    {
      id: 21,
      score_id: 100,
      user_id: 2,
      username: "OwnerUser",
      country: "TH",
      user_restricted: false,
      user_role: "owner",
      artist: "FlagArt2",
      title: "OwnerFlagMap",
      version: "Normal",
      pp: 100.0,
      accuracy: 95.0,
      has_replay: false,
      flag_type: "duration_shortfall",
      severity: "low",
      details: "short duration",
    },
  ];
  const resolved: Array<{ url: string; action: unknown }> = [];
  let replayDownloadAuth: string | null = null;
  let auditLoads = 0;

  const { doc, window } = app(t, (url, init, method) => {
    if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
    if (url === "/api/admin/users") return Response.json(makeUsers());
    if (url.startsWith("/api/admin/audit")) {
      auditLoads++;
      return Response.json([]);
    }
    if (url === "/api/admin/rank-requests") return Response.json({ requests });
    if (url === "/api/admin/flags") return Response.json({ flags });
    if (url === "/api/replays/99" && method === "GET") {
      replayDownloadAuth = new Headers(init?.headers).get("Authorization");
      return new Response(new Uint8Array([1, 2, 3]), {
        status: 200,
        headers: { "Content-Type": "application/x-osu-replay" },
      });
    }
    const reqMatch = url.match(/^\/api\/admin\/rank-requests\/(\d+)\/resolve$/);
    if (reqMatch && method === "POST") {
      const id = Number(reqMatch[1]);
      const action = JSON.parse(String(init?.body ?? "{}")).action;
      resolved.push({ url, action });
      requests = requests.filter((r) => r.id !== id);
      return Response.json({ ok: true });
    }
    const flagMatch = url.match(/^\/api\/admin\/flags\/(\d+)\/resolve$/);
    if (flagMatch && method === "POST") {
      const id = Number(flagMatch[1]);
      const action = JSON.parse(String(init?.body ?? "{}")).action;
      resolved.push({ url, action });
      flags = flags.filter((f) => f.id !== id);
      return Response.json({ ok: true });
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("MapTen"));
  await until(() => (doc.body.textContent ?? "").includes("OwnerFlagMap"));
  const panel = staffSection(doc);

  // Guard checks on anti-cheat flag #21 (owner + has_replay: false) vs #20 (player + has_replay: true)
  const ownerFlagRow = [...panel.querySelectorAll("tbody tr")].find((r) =>
    (r.textContent ?? "").includes("OwnerFlagMap"),
  )!;
  assert.equal(ownerFlagRow.querySelector('a[href="/api/replays/100"]'), null);
  assert.equal(buttonByText(doc, "Restrict User", ownerFlagRow), undefined);
  assert.equal(buttonByText(doc, "Inspect Replay", ownerFlagRow), undefined);

  const playerFlagRow = [...panel.querySelectorAll("tbody tr")].find((r) =>
    (r.textContent ?? "").includes("SuspectMap"),
  )!;
  const dlBtn = buttonByText(doc, "↓ .osr", playerFlagRow);
  assert.ok(dlBtn);
  assert.ok(buttonByText(doc, "Restrict User", playerFlagRow));
  let replayRevoked = false;
  window.URL.createObjectURL = () => "blob:mock-replay";
  window.URL.revokeObjectURL = () => {
    replayRevoked = true;
  };
  dlBtn.click();
  await until(
    () =>
      replayDownloadAuth !== null &&
      replayRevoked &&
      !(dlBtn as HTMLButtonElement).disabled,
  );
  assert.equal(replayDownloadAuth, "Bearer mock-token");

  const beforeAudit = auditLoads;
  const req10Row = [...panel.querySelectorAll("tbody tr")].find((r) =>
    (r.textContent ?? "").includes("MapTen"),
  )!;
  buttonByText(doc, "Approve", req10Row)!.click();
  await until(() => !(panel.textContent ?? "").includes("MapTen"));
  await until(() => auditLoads > beforeAudit);

  const req11Row = [...panel.querySelectorAll("tbody tr")].find((r) =>
    (r.textContent ?? "").includes("MapEleven"),
  )!;
  buttonByText(doc, "Reject", req11Row)!.click();
  await until(() => (panel.textContent ?? "").includes("No pending rank requests."));

  buttonByText(doc, "Dismiss", ownerFlagRow)!.click();
  await until(() => !(panel.textContent ?? "").includes("OwnerFlagMap"));

  const playerFlagRowAfter = [...panel.querySelectorAll("tbody tr")].find((r) =>
    (r.textContent ?? "").includes("SuspectMap"),
  )!;
  buttonByText(doc, "Restrict User", playerFlagRowAfter)!.click();
  await until(() => (panel.textContent ?? "").includes("No pending flags."));

  assert.deepEqual(resolved, [
    { url: "/api/admin/rank-requests/10/resolve", action: "approve" },
    { url: "/api/admin/rank-requests/11/resolve", action: "reject" },
    { url: "/api/admin/flags/21/resolve", action: "dismiss" },
    { url: "/api/admin/flags/20/resolve", action: "restrict" },
  ]);
});

test("error paths, busy concurrency guard, and 401 session expiry behave safely", async (t) => {
  await t.test("surfaces 403, 500, and network errors while keeping session", async (sub) => {
    const { doc, window } = app(sub, (url, _init, method) => {
      if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
      if (url === "/api/admin/users") return Response.json(makeUsers());
      if (url === "/api/admin/users/3/restrict" && method === "PATCH") {
        return Response.json({ error: "forbidden" }, { status: 403 });
      }
      if (url === "/api/admin/invites" && method === "POST") {
        return Response.json({ error: "boom" }, { status: 500 });
      }
      if (url === "/api/beatmaps/sync" && method === "POST") {
        return Promise.reject(new TypeError("offline"));
      }
      return undefined;
    });

    await until(() => (doc.body.textContent ?? "").includes("TargetPlayer"));
    const panel = staffSection(doc);

    buttonByText(doc, "Restrict", panel)!.click();
    await until(() => /permission/i.test(panel.querySelector('[role="alert"]')?.textContent ?? ""));
    assert.equal(panel.querySelector('[role="alert"]')?.className, "msg err");
    assert.equal(window.localStorage.getItem("osu_aio_token"), "mock-token");

    buttonByText(doc, "Create Invite", panel)!.click();
    await until(() =>
      (panel.querySelector('[role="alert"]')?.textContent ?? "").includes(
        "Failed to create invite code",
      ),
    );

    buttonByText(doc, "Sync Beatmaps", panel)!.click();
    await until(() =>
      (panel.querySelector('[role="alert"]')?.textContent ?? "").includes(
        "Network error while syncing beatmaps",
      ),
    );
  });

  await t.test("busy guard blocks concurrent actions during pending sync", async (sub) => {
    const syncGate = deferred<Response>();
    let invitePostCalls = 0;

    const { doc } = app(sub, (url, _init, method) => {
      if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
      if (url === "/api/admin/users") return Response.json(makeUsers());
      if (url === "/api/beatmaps/sync" && method === "POST") return syncGate.promise;
      if (url === "/api/admin/invites" && method === "POST") {
        invitePostCalls++;
        return Response.json({ code: "SHOULD-NOT-RUN" });
      }
      return undefined;
    });

    await until(() => (doc.body.textContent ?? "").includes("TargetPlayer"));
    const panel = staffSection(doc);

    buttonByText(doc, "Sync Beatmaps", panel)!.click();
    await until(() => panel.getAttribute("aria-busy") === "true");
    assert.ok(buttonByText(doc, "Syncing...", panel)?.disabled);
    const inviteBtn = buttonByText(doc, "Create Invite", panel)!;
    assert.equal(inviteBtn.disabled, true);
    inviteBtn.click();
    assert.equal(invitePostCalls, 0);

    syncGate.resolve(Response.json({ synced: 2 }));
    await until(() => panel.getAttribute("aria-busy") === "false");
    assert.match(panel.textContent ?? "", /Synced 2 beatmap\(s\) from Bancho/);
    assert.equal(buttonByText(doc, "Create Invite", panel)?.disabled, false);
  });

  await t.test("401 on role change clears session and returns to login UI", async (sub) => {
    const { doc, window } = app(sub, (url, _init, method) => {
      if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
      if (url === "/api/admin/users") return Response.json(makeUsers());
      if (url === "/api/admin/users/3/role" && method === "PATCH") {
        return Response.json({ error: "unauthorized" }, { status: 401 });
      }
      return undefined;
    });

    await until(() => !!doc.querySelector('[aria-label="Role for TargetPlayer"]'));
    setSelectValue(
      window as never,
      doc.querySelector('[aria-label="Role for TargetPlayer"]') as HTMLSelectElement,
      "admin",
    );

    await until(() => window.localStorage.getItem("osu_aio_token") === null);
    await until(() => !(doc.body.textContent ?? "").includes("Owner Control Panel"));
    assert.match(doc.body.textContent ?? "", /Log In|Login|Sign In/i);
  });

  await t.test("re-verify legacy scores shows summary, refreshes audit log, and surfaces 409", async (sub) => {
    let reverifyCalls = 0;
    let auditRows: Array<Record<string, unknown>> = [];

    const { doc } = app(sub, (url, _init, method) => {
      if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
      if (url === "/api/admin/users") return Response.json(makeUsers());
      if (url === "/api/admin/audit?limit=50" || url === "/api/admin/audit") {
        return Response.json(auditRows);
      }
      if (url === "/api/admin/scores/reverify" && method === "POST") {
        reverifyCalls++;
        if (reverifyCalls === 1) {
          auditRows = [
            {
              id: 1,
              actor_id: 2,
              actor_username: "OwnerUser",
              action: "reverify_legacy_scores",
              target_type: "scores",
              target_id: "legacy_structural_only",
              details: "scanned=4 promoted=2 skipped_missing_files=1 failed_simulation=1 affected_maps=2",
              created_at: "2026-12-25 10:00:00",
            },
          ];
          return Response.json({
            scanned: 4,
            promoted: 2,
            skipped_missing_files: 1,
            failed_simulation: 1,
            affected_maps: 2,
          });
        }
        return Response.json(
          { error: "legacy score re-verification is already running" },
          { status: 409 },
        );
      }
      return undefined;
    });

    await until(() => (doc.body.textContent ?? "").includes("TargetPlayer"));
    const panel = staffSection(doc);
    const btn = buttonByText(doc, "Re-verify Legacy Scores", panel);
    assert.ok(btn, "Re-verify Legacy Scores button should be visible");

    btn.click();
    await until(() =>
      (panel.textContent ?? "").includes(
        "Re-verified 4 legacy score(s): promoted 2, skipped 1 missing file(s), 1 failed simulation.",
      ),
    );
    await until(() => (panel.textContent ?? "").includes("reverify_legacy_scores"));
    assert.equal(reverifyCalls, 1);

    buttonByText(doc, "Re-verify Legacy Scores", panel)!.click();
    await until(() =>
      (panel.textContent ?? "").includes("legacy score re-verification is already running"),
    );
    assert.equal(reverifyCalls, 2);
  });
});

test("a failed stats refresh after publishing warns staff and recovers on retry", async t => {
  let publishes = 0;
  const { doc } = app(t, (url, _, method) => {
    if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
    if (url === "/api/admin/users") return Response.json(makeUsers());
    if (url === "/api/admin/announcement" && method === "PUT") {
      publishes++;
      return Response.json({ ok: true });
    }
    if (url === "/api/stats") {
      return publishes === 1
        ? Response.json({ error: "Stats offline" }, { status: 503 })
        : Response.json({ live_announcement: publishes ? "Recovered" : "Previous" });
    }
  });
  await until(() => !!doc.querySelector('[aria-label="Live announcement"]') &&
    !!doc.body.textContent?.includes("Previous"));
  const panel = staffSection(doc);
  buttonByText(doc, "Publish Banner", panel)!.click();
  await until(() => !!doc.body.textContent?.includes("Server statistics unavailable: Stats offline"));
  assert.match(panel.textContent ?? "", /Previous/);
  buttonByText(doc, "Publish Banner", panel)!.click();
  await until(() => !!panel.textContent?.includes("Recovered"));
  assert.doesNotMatch(doc.body.textContent ?? "", /Stats offline/);
});

test("PP controls and requests are absent for admins, restricted users and the bot", async t => {
  const [bot, owner] = makeUsers();
  for (const user of [bot, { ...owner, role: "admin", privileges: 32 }, { ...owner, restricted: true }]) {
    let requests = 0;
    const {doc} = app(t, url => {
      if (url === "/api/auth/me") return Response.json({ user });
      if (url.startsWith("/api/admin/pp-jobs")) requests++;
    });
    await until(() => !!doc.querySelector(".main-col section[aria-busy]"));
    assert.equal(doc.querySelector(".pp-panel"), null);
    assert.equal(requests, 0);
  }
});

test("PP owner dashboard confirms, polls, cancels and retries by job ID", async t => {
  const owner = makeUsers()[1];
  const url = "/api/admin/pp-jobs";
  const job = {
    id: "job-1", actor_id: owner.id, started_at: 1700000000, phase: "running",
    processed: 2, maps_scanned: 4, maps_updated: 1, scores_updated: 3,
    maps_failed: 1, maps_skipped_missing_file: 0, maps_skipped_status_changed: 0,
    current_map: 456 as number | null, cancellable: true,
  };
  const snapshot = {job: null as typeof job | null, missing: [] as number[], failed: [] as number[], mismatch_count: 0, mismatch: [] as number[], failed_count: 0, missing_count: 0};
  const posts: unknown[] = [];
  const { doc, window } = app(t, (path, init, method) => {
    if (path === "/api/auth/me") return Response.json({ user: owner });
    if (!path.startsWith(url)) return;
    assert.equal(new Headers(init?.headers).get("Authorization"), "Bearer mock-token");
    if (path.endsWith("/history")) return Response.json([{id:1, actor_username:"PastOwner",
      details:"maps_scanned=3 scores_updated=9 missing=1 failed=0", created_at:"2026-01-01 12:00:00"}]);
    if (method === "GET") return Response.json(snapshot);
    if (path === url + "/job-1/cancel") {
      posts.push("cancel");
      snapshot.job = { ...job, phase: "cancelled", current_map: null };
      snapshot.failed_count = 1;
      snapshot.failed = [42];
      snapshot.mismatch = [42];
      snapshot.mismatch_count = 1;
      return Response.json({id: job.id});
    }
    posts.push(JSON.parse(String(init?.body)));
    if (posts.length > 1) return Response.json({error: "Another job is running"}, {status:409});
    snapshot.job = job;
    return Response.json({id: job.id}, {status:202});
  });
  await until(() => doc.querySelector(".pp-panel")?.textContent?.includes("PastOwner") ?? false);
  const panel = doc.querySelector(".pp-panel")!;
  const button = (name: string) => buttonByText(doc, name, panel);
  const history = panel.querySelector("details.pp-history") as HTMLDetailsElement;
  history.open = true;
  window.confirm = () => false;
  button("Recalculate all")!.click();
  assert.deepEqual(posts, []);
  window.confirm = () => true;
  button("Recalculate all")!.click();
  await until(() => !!button("Cancel run"));
  assert.equal(panel.querySelector("progress")?.value, 50);
  assert.equal(panel.querySelector("details.pp-history[open]"), history);
  assert.equal(button("Recalculate all"), undefined);
  button("Cancel run")!.click();
  await until(() => !!button("Retry failed"));
  assert.match(panel.textContent ?? "", /MD5 mismatch on 1 map.*#42.*Original PP kept/);
  button("Retry failed")!.click();
  await until(() => panel.textContent?.includes("Another job is running") ?? false);
  assert.deepEqual(posts, [{fetch_missing:false}, "cancel", {fetch_missing:false,retry:"failed",job_id:"job-1"}]);
});

test("staff user list supports >500-user pagination, search, role/restriction filters, and omits email/bio", async (t) => {
  const allUsers = Array.from({ length: 520 }, (_, i) => {
    const id = i + 2;
    const role = id === 2 ? "owner" : id === 3 ? "admin" : id === 4 ? "mod" : "player";
    const privileges = role === "owner" ? 64 : role === "admin" ? 32 : role === "mod" ? 8 : 1;
    return {
      id,
      username: id === 521 ? "TailPlayer520" : `Member${String(id).padStart(3, "0")}`,
      country: "TH",
      privileges,
      role,
      restricted: id === 510 || id === 521,
      email: `hidden${id}@secret.example.test`,
      bio: `private-bio-${id}`,
    };
  });
  const requested: string[] = [];

  const { doc, window } = app(t, (url) => {
    if (url === "/api/auth/me") return Response.json({ user: allUsers[0] });
    if (url === "/api/admin/users" || url.startsWith("/api/admin/users?")) {
      requested.push(url);
      const parsed = new URL(url, "https://mock.invalid");
      const q = (parsed.searchParams.get("q") ?? "").trim().toLowerCase();
      const role = parsed.searchParams.get("role");
      const restricted = parsed.searchParams.get("restricted");
      const page = Number(parsed.searchParams.get("page") ?? "1");
      const limit = Number(parsed.searchParams.get("limit") ?? "25");
      let filtered = allUsers.slice();
      if (role) filtered = filtered.filter((u) => u.role === role);
      if (restricted === "true") filtered = filtered.filter((u) => u.restricted);
      if (restricted === "false") filtered = filtered.filter((u) => !u.restricted);
      if (q) {
        const idNum = Number(q.replace(/^#/, ""));
        filtered = filtered.filter(
          (u) => u.username.toLowerCase().includes(q) || (Number.isInteger(idNum) && u.id === idNum),
        );
      }
      const total = filtered.length;
      const total_pages = Math.max(1, Math.ceil(total / limit));
      const offset = (page - 1) * limit;
      const items = filtered
        .slice(offset, offset + limit)
        .map(({ email: _e, bio: _b, ...summary }) => summary);
      return Response.json({ items, total, page, limit, offset, total_pages });
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("1–25 of 520 (Page 1 / 21)"));
  const panel = staffSection(doc);
  assert.doesNotMatch(panel.textContent ?? "", /secret\.example\.test/);
  assert.doesNotMatch(panel.textContent ?? "", /private-bio-/);

  const search = panel.querySelector('[aria-label="Search staff users"]') as HTMLInputElement;
  const roleSelect = panel.querySelector('[aria-label="Filter users by role"]') as HTMLSelectElement;
  const restrictedSelect = panel.querySelector(
    '[aria-label="Filter users by restriction"]',
  ) as HTMLSelectElement;

  setSelectValue(window as never, restrictedSelect, "true");
  await until(() => (panel.textContent ?? "").includes("TailPlayer520"));
  assert.match(panel.textContent ?? "", /1–2 of 2 \(Page 1 \/ 1\)/);

  setSelectValue(window as never, roleSelect, "mod");
  await until(() => (panel.textContent ?? "").includes("No players found."));

  buttonByText(doc, "Reset", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("1–25 of 520 (Page 1 / 21)"));

  setInputValue(window as never, search, "TailPlayer520");
  await until(() => (panel.textContent ?? "").includes("TailPlayer520"));
  assert.match(panel.textContent ?? "", /1–1 of 1 \(Page 1 \/ 1\)/);

  buttonByText(doc, "Reset", panel)!.click();
  await until(() => (panel.textContent ?? "").includes("1–25 of 520 (Page 1 / 21)"));

  const pagination = panel.querySelector(".staff-users-pagination")!;
  buttonByText(doc, "Next →", pagination)!.click();
  await until(() => (panel.textContent ?? "").includes("26–50 of 520 (Page 2 / 21)"));
  assert.ok(requested.some((u) => u.includes("page=2&limit=25")));
});

test("mid-session 403 on staff user pagination revokes panel state and reloads session", async (t) => {
  const admin = { id: 3, username: "LiveAdmin", country: "TH", privileges: 32, role: "admin", restricted: false };
  let restrictedNow = false;
  let meCalls = 0;

  const { doc } = app(t, (url) => {
    if (url === "/api/auth/me") {
      meCalls++;
      return Response.json({ user: { ...admin, restricted: restrictedNow } });
    }
    if (url === "/api/admin/users" || url.startsWith("/api/admin/users?")) {
      if (restrictedNow) return Response.json({ error: "restricted" }, { status: 403 });
      return Response.json({
        items: Array.from({ length: 25 }, (_, i) => ({
          id: i + 2,
          username: `User${i + 2}`,
          country: "TH",
          privileges: 1,
          role: "player",
          restricted: false,
        })),
        total: 50,
        page: 1,
        limit: 25,
        offset: 0,
        total_pages: 2,
      });
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("1–25 of 50 (Page 1 / 2)"));
  const beforeMe = meCalls;
  restrictedNow = true;
  const pagination = staffSection(doc).querySelector(".staff-users-pagination")!;
  buttonByText(doc, "Next →", pagination)!.click();

  await until(() => meCalls > beforeMe);
  await until(() => (doc.body.textContent ?? "").includes("Access denied. Staff permissions may have changed."));
  assert.match(staffSection(doc).textContent ?? "", /No players found\./);
});

test("StaffPanel filters anti-cheat flags by severity/type and auto-opens frametime stats in ReplayViewerModal", async (t) => {
  const [, owner] = makeUsers();
  let flagsStatus = 200;
  let capturedSignal: AbortSignal | undefined;

  const { doc, window } = app(t, (url, init) => {
    if (url === "/api/auth/me") return Response.json({ user: owner });
    if (url === "/api/admin/users") return Response.json([owner]);
    if (url === "/api/admin/flags") {
      capturedSignal = init?.signal as AbortSignal | undefined;
      if (flagsStatus !== 200) {
        return Response.json({ error: "boom" }, { status: flagsStatus });
      }
      return Response.json({
        flags: [
          {
            id: 1,
            score_id: 101,
            user_id: 3,
            username: "HighPlayer",
            country: "TH",
            user_restricted: false,
            user_role: "player",
            beatmap_md5: "00112233445566778899aabbccddeeff",
            artist: "A",
            title: "Timewarp Map",
            version: "Insane",
            mode: 0,
            mods: 0,
            pp: 200,
            accuracy: 99,
            max_combo: 100,
            grade: "S",
            has_replay: true,
            flag_type: "timewarp_cadence",
            severity: "high",
            details: "fast",
            status: "pending",
            created_at: "2027-01-01 00:00:00",
          },
          {
            id: 2,
            score_id: 102,
            user_id: 4,
            username: "MedPlayer",
            country: "TH",
            user_restricted: false,
            user_role: "player",
            beatmap_md5: "00112233445566778899aabbccddeeff",
            artist: "B",
            title: "Jump Map",
            version: "Hard",
            mode: 0,
            mods: 0,
            pp: 100,
            accuracy: 97,
            max_combo: 50,
            grade: "A",
            has_replay: true,
            flag_type: "cursor_teleport",
            severity: "medium",
            details: "jump",
            status: "pending",
            created_at: "2027-01-01 00:00:00",
          },
        ],
      });
    }
    if (url === "/api/replays/101/data") {
      return Response.json({
        score: { id: 101, username: "HighPlayer", mode: 0 },
        beatmap: {
          circle_radius: 30,
          approach_time_ms: 600,
          mods: 0,
          hit_objects: [{ x: 256, y: 192, time: 500, type: "circle" }],
        },
        frames: [
          [0, 256, 192, 0],
          [10, 256, 192, 1],
          [20, 256, 192, 0],
        ],
      });
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("HighPlayer"));
  assert.ok(capturedSignal, "loadQueues should pass AbortSignal");
  assert.ok((doc.body.textContent ?? "").includes("MedPlayer"));

  const sevSelect = doc.querySelector('select[aria-label="Filter flags by severity"]') as HTMLSelectElement;
  const typeSelect = doc.querySelector('select[aria-label="Filter flags by type"]') as HTMLSelectElement;
  setSelectValue(window, sevSelect, "high");
  await until(() => !(doc.body.textContent ?? "").includes("MedPlayer"));
  assert.ok((doc.body.textContent ?? "").includes("HighPlayer"));

  setSelectValue(window, sevSelect, "all");
  setSelectValue(window, typeSelect, "cursor_teleport");
  await until(() => !(doc.body.textContent ?? "").includes("HighPlayer"));
  assert.ok((doc.body.textContent ?? "").includes("MedPlayer"));

  // Filter back to high and verify Inspect Replay auto-opens frametime stats panel.
  setSelectValue(window, typeSelect, "timewarp_cadence");
  await until(() => (doc.body.textContent ?? "").includes("HighPlayer"));
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() => Boolean(doc.querySelector('[data-testid="frametime-panel"]')));

  // Close modal and trigger queue load error -> role="alert" displays HTTP status.
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  await until(() => !doc.querySelector('[role="dialog"][aria-label="Replay viewer"]'));
  flagsStatus = 500;
  buttonByText(doc, "Dismiss")!.click();
  await until(() => (doc.body.textContent ?? "").includes("Failed to load anti-cheat flags (HTTP 500)."));
});

test("failed staff page clears old accounts and a successful retry clears the error", async (t) => {
  const { doc } = app(t, (url) => {
    if (url === "/api/auth/me") return Response.json({ user: { id: 3, username: "LiveAdmin", country: "TH", privileges: 32, role: "admin", restricted: false } });
    if (url === "/api/admin/users" || url.startsWith("/api/admin/users?")) {
      if (url.includes("page=2")) return Response.json({}, { status: 500 });
      return Response.json({ items: makeUsers(), total: 50, page: 1, limit: 25, offset: 0, total_pages: 2 });
    }
    return undefined;
  });
  const message = "Unable to load staff users.";
  const rows = () => doc.querySelectorAll(".staff-accounts tbody tr td:nth-child(2)").length;
  await until(() => rows() > 0);
  buttonByText(doc, "Next →", staffSection(doc).querySelector(".staff-users-pagination")!)!.click();
  await until(() => doc.body.textContent!.includes(message));
  assert.equal(rows(), 0);
  doc.querySelector<HTMLButtonElement>(".staff-users-toolbar button")!.click();
  await until(() => rows() > 0);
  assert.ok(!doc.body.textContent!.includes(message));
});

for (const scenario of ["failed", "superseded"]) {
  test(`staff details survive a ${scenario} user list request`, async (t) => {
    const first = deferred<Response>();
    let requests = 0;
    let audits = 0;
    const { doc, window } = app(t, (url) => {
      if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
      if (url.startsWith("/api/admin/users")) {
        requests++;
        return requests === 1 ? first.promise : Response.json(makeUsers());
      }
      if (url.startsWith("/api/admin/audit")) audits++;
      if (url === "/api/admin/invites") {
        return Response.json({ invites: [{ code: "INV-READY", uses: 0, max_uses: 1 }] });
      }
      return undefined;
    });
    await until(() => requests === 1);
    if (scenario === "superseded") {
      setInputValue(window, doc.querySelector<HTMLInputElement>(".staff-users-toolbar input")!, "Target");
      await until(() => requests === 2);
    }
    first.resolve(Response.json({}, { status: 500 }));
    await until(() => doc.body.textContent!.includes("INV-READY"));
    assert.ok(audits > 0);
    assert.equal(doc.body.textContent!.includes("Unable to load staff users."), scenario === "failed");
  });
}

test("staff access denial invalidates a delayed invite response", async (t) => {
  const pending = deferred<Response>();
  let waiting = false;
  let denied = false;
  const { doc, window } = app(t, (url) => {
    if (url === "/api/auth/me") return Response.json({ user: makeUsers()[1] });
    if (url.startsWith("/api/admin/users")) {
      return denied ? Response.json({}, { status: 403 }) : Response.json(makeUsers());
    }
    if (url === "/api/admin/invites") {
      waiting = true;
      return pending.promise;
    }
    return undefined;
  });
  await until(() => waiting);
  denied = true;
  setInputValue(window, doc.querySelector<HTMLInputElement>(".staff-users-toolbar input")!, "Other");
  await until(() => doc.body.textContent!.includes("Access denied."));
  pending.resolve(Response.json({ invites: [{ code: "STALE-INVITE", uses: 0, max_uses: 1 }] }));
  await delay(50);
  assert.ok(!doc.body.textContent!.includes("STALE-INVITE"));
});
