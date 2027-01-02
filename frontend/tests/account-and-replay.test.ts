import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Interactive JSDOM tests covering AuthCard, AccountSettings, and ReplayViewerModal.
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

function setInputValue(window: Window, el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto =
    el instanceof window.HTMLTextAreaElement
      ? window.HTMLTextAreaElement.prototype
      : window.HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(el, value);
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

interface CanvasCall {
  op: string;
  args: unknown[];
}

function app(
  t: test.TestContext,
  handler: FetchHandler,
  opts: { url?: string; token?: string; legacyLanguage?: string } = {},
) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: opts.url ?? "https://mock.invalid/",
    runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  window.Headers = Headers;
  window.scrollTo = (() => {}) as typeof window.scrollTo;
  window.requestAnimationFrame = ((cb: FrameRequestCallback) =>
    window.setTimeout(() => cb(performance.now()), 16)) as typeof window.requestAnimationFrame;
  window.cancelAnimationFrame = ((id: number) =>
    window.clearTimeout(id)) as typeof window.cancelAnimationFrame;

  const objectUrls: string[] = [];
  const revokedUrls: string[] = [];
  window.URL.createObjectURL = (() => {
    const u = `blob:mock-${objectUrls.length + 1}`;
    objectUrls.push(u);
    return u;
  }) as typeof window.URL.createObjectURL;
  window.URL.revokeObjectURL = ((u: string) => {
    revokedUrls.push(u);
  }) as typeof window.URL.revokeObjectURL;

  const canvasCalls: CanvasCall[] = [];
  const mockCtx = {
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    globalAlpha: 1,
    font: "",
    textAlign: "",
    scale: (...args: unknown[]) => canvasCalls.push({ op: "scale", args }),
    fillRect: (...args: unknown[]) => canvasCalls.push({ op: "fillRect", args }),
    strokeRect: (...args: unknown[]) => canvasCalls.push({ op: "strokeRect", args }),
    beginPath: () => canvasCalls.push({ op: "beginPath", args: [] }),
    moveTo: (...args: unknown[]) => canvasCalls.push({ op: "moveTo", args }),
    lineTo: (...args: unknown[]) => canvasCalls.push({ op: "lineTo", args }),
    arc: (...args: unknown[]) => canvasCalls.push({ op: "arc", args }),
    stroke: () => canvasCalls.push({ op: "stroke", args: [] }),
    fill: () => canvasCalls.push({ op: "fill", args: [] }),
    fillText: (...args: unknown[]) => canvasCalls.push({ op: "fillText", args }),
  };
  Object.defineProperty(window.HTMLCanvasElement.prototype, "getContext", {
    configurable: true,
    value: () => mockCtx,
  });

  if (opts.token) {
    window.localStorage.setItem("osu_aio_token", opts.token);
  }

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
    if (url === "/api/stats") return Response.json({ live_announcement: null, require_invite: false });
    if (url === "/api/admin/invites") return Response.json({ invites: [] });
    if (url === "/api/admin/rank-requests") return Response.json({ requests: [] });
    if (url === "/api/admin/flags") return Response.json({ flags: [] });
    if (url.startsWith("/api/admin/audit")) return Response.json([]);
    if (url === "/api/admin/users") return Response.json([]);
    return Response.json([]);
  }) as typeof window.fetch;

  if (opts.legacyLanguage) window.localStorage.setItem("osu_lang", opts.legacyLanguage);
  window.eval(code);
  return { doc, window, canvasCalls, objectUrls, revokedUrls };
}

function makeProfile(user: Record<string, unknown>) {
  return {
    user: {
      created_at: "2026-12-01 00:00:00",
      bio: "",
      ...user,
    },
    online: true,
    global_rank: 1,
    country_rank: 1,
    ranking_eligible: true,
    has_banner: false,
    grade_counts: { ssh: 0, ss: 0, sh: 0, s: 0, a: 0 },
    rank_history: [],
    medals: [],
    clan: null,
    stats: {
      user_id: user.id,
      mode: 0,
      total_score: 0,
      ranked_score: 0,
      playcount: 0,
      accuracy: 100,
      pp: 0,
    },
    top_scores: [],
    recent_scores: [],
    first_place_count: 0,
    first_places: [],
  };
}

test("AuthCard handles login, error path, and invite-gated registration", async (t) => {
  const player = {
    id: 2,
    username: "Alice",
    email: "alice@example.com",
    country: "TH",
    privileges: 1,
    role: "player",
    restricted: false,
    bio: "",
  };
  let loginAttempt = 0;
  let registerBody: Record<string, unknown> | null = null;

  const { doc, window } = app(t, (url, init, method) => {
    if (url === "/api/stats") {
      return Response.json({ live_announcement: null, require_invite: true });
    }
    if (url === "/api/auth/login" && method === "POST") {
      loginAttempt++;
      if (loginAttempt === 1) {
        return Response.json({ error: "Invalid credentials" }, { status: 401 });
      }
      return Response.json({ token: "login-tok", user: player });
    }
    if (url === "/api/auth/me") {
      return Response.json({ user: player });
    }
    if (url === "/api/auth/register" && method === "POST") {
      registerBody = JSON.parse(String(init?.body ?? "{}"));
      return Response.json({ token: "reg-tok", user: player }, { status: 201 });
    }
    return undefined;
  });

  await until(() => Boolean(doc.querySelector('input[placeholder="Username"]')));
  const userInput = doc.querySelector('input[placeholder="Username"]') as HTMLInputElement;
  const passInput = doc.querySelector('input[placeholder="Password"]') as HTMLInputElement;

  // Failed login shows error message.
  setInputValue(window, userInput, "Alice");
  setInputValue(window, passInput, "wrongpass");
  doc.querySelector("form.form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  await until(() => (doc.body.textContent ?? "").includes("Invalid credentials"));
  assert.ok(doc.querySelector(".msg.err")?.textContent?.includes("Invalid credentials"));

  // Switch to Register tab: require_invite=true reveals Invite Code field.
  buttonByText(doc, "Register")!.click();
  await until(() => Boolean(doc.querySelector('input[placeholder="Invite Code"]')));
  const emailInput = doc.querySelector('input[placeholder="Email"]') as HTMLInputElement;
  const inviteInput = doc.querySelector('input[placeholder="Invite Code"]') as HTMLInputElement;
  const regPassInput = doc.querySelector('input[placeholder^="Password"]') as HTMLInputElement;
  setInputValue(window, userInput, "NewUser");
  setInputValue(window, emailInput, "new@example.com");
  setInputValue(window, regPassInput, "password123");
  setInputValue(window, inviteInput, "INVITE-XYZ");
  doc.querySelector("form.form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));

  await until(() => window.localStorage.getItem("osu_aio_token") === "reg-tok");
  assert.equal(registerBody?.["invite_code"], "INVITE-XYZ");
  assert.equal(registerBody?.["username"], "NewUser");

  // Log out, switch back to Login tab, and verify successful login persists token.
  await until(() => Boolean(buttonByText(doc, "Logout")));
  buttonByText(doc, "Logout")!.click();
  await until(() => Boolean(buttonByText(doc, "Login")));
  buttonByText(doc, "Login")!.click();
  await until(() => Boolean(doc.querySelector('input[placeholder="Password"]')));
  setInputValue(window, doc.querySelector('input[placeholder="Username"]') as HTMLInputElement, "Alice");
  setInputValue(window, doc.querySelector('input[placeholder="Password"]') as HTMLInputElement, "password123");
  doc.querySelector("form.form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  await until(() => window.localStorage.getItem("osu_aio_token") === "login-tok");
});

test("AuthCard password reset guards double submit and reports success and error", async (t) => {
  const pending = deferred<Response>();
  let resetCalls = 0;

  const { doc, window } = app(t, (url, _init, method) => {
    if (url === "/api/auth/reset-password" && method === "POST") {
      resetCalls++;
      return resetCalls === 1
        ? pending.promise
        : Response.json({ error: "Token expired" }, { status: 400 });
    }
    return undefined;
  });

  await until(() => Boolean(buttonByText(doc, "Reset password with token")));
  buttonByText(doc, "Reset password with token")!.click();
  await until(() => Boolean(doc.querySelector('input[placeholder="Reset token"]')));

  const tokenInput = doc.querySelector('input[placeholder="Reset token"]') as HTMLInputElement;
  const newPassInput = doc.querySelector('input[placeholder^="New password"]') as HTMLInputElement;
  setInputValue(window, tokenInput, "tok-123");
  setInputValue(window, newPassInput, "newpassword123");

  const resetForm = tokenInput.closest("form")!;
  resetForm.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  await until(() => Boolean(buttonByText(doc, "Resetting...")));
  assert.equal(buttonByText(doc, "Resetting...")!.disabled, true);

  // Second submit while busy must be ignored.
  resetForm.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  assert.equal(resetCalls, 1);

  pending.resolve(Response.json({ ok: true }));
  await until(() => (doc.body.textContent ?? "").includes("Password reset. Please log in."));

  // Re-open reset form and test error path (400).
  buttonByText(doc, "Reset password with token")!.click();
  await until(() => Boolean(doc.querySelector('input[placeholder="Reset token"]')));
  setInputValue(window, doc.querySelector('input[placeholder="Reset token"]') as HTMLInputElement, "bad-tok");
  setInputValue(window, doc.querySelector('input[placeholder^="New password"]') as HTMLInputElement, "newpassword123");
  doc.querySelector('input[placeholder="Reset token"]')!.closest("form")!.dispatchEvent(
    new window.Event("submit", { bubbles: true, cancelable: true }),
  );
  await until(() => (doc.body.textContent ?? "").includes("Token expired"));
});

test("AccountSettings validates bio and country client-side then patches profile", async (t) => {
  const me = {
    id: 2,
    username: "Alice",
    email: "alice@example.com",
    country: "TH",
    privileges: 1,
    role: "player",
    restricted: false,
    bio: "Hello",
  };
  let patchBody: Record<string, unknown> | null = null;
  let patchAuth: string | null = null;

  const { doc, window } = app(
    t,
    (url, init, method) => {
      if (url === "/api/auth/me") return Response.json({ user: me });
      if (url.startsWith("/api/users/2")) return Response.json(makeProfile(me));
      if (url === "/api/users/me/profile" && method === "PATCH") {
        patchAuth = new Headers(init?.headers).get("Authorization");
        patchBody = JSON.parse(String(init?.body ?? "{}"));
        me.bio = String(patchBody?.["bio"] ?? "");
        me.country = String(patchBody?.["country"] ?? "TH");
        return Response.json({ user: me });
      }
      return undefined;
    },
    { url: "https://mock.invalid/?player=2", token: "alice-tok" },
  );

  await until(() => Boolean(buttonByText(doc, "Account Settings")));
  await delay(50);
  buttonByText(doc, "Account Settings")!.click();
  await until(() => Boolean(doc.querySelector('textarea[aria-label="Bio"]')));

  const bioInput = doc.querySelector('textarea[aria-label="Bio"]') as HTMLTextAreaElement;
  const countryInput = doc.querySelector('input[aria-label="Country"]') as HTMLInputElement;

  // Reject bio > 500 chars without calling fetch.
  setInputValue(window, bioInput, "a".repeat(501));
  buttonByText(doc, "Save Profile")!.click();
  await until(() => (doc.body.textContent ?? "").includes("Bio must be at most 500 characters."));
  assert.equal(patchBody, null);

  // Reject invalid country code XX without calling fetch.
  setInputValue(window, bioInput, "Valid bio");
  setInputValue(window, countryInput, "XX");
  buttonByText(doc, "Save Profile")!.click();
  await until(() =>
    (doc.body.textContent ?? "").includes("Country must be a 2-letter code (e.g. TH)."),
  );
  assert.equal(patchBody, null);

  // Valid update sends PATCH with Bearer token.
  setInputValue(window, countryInput, "jp");
  buttonByText(doc, "Save Profile")!.click();
  await until(() => (doc.body.textContent ?? "").includes("Profile saved."));
  assert.equal(patchAuth, "Bearer alice-tok");
  assert.deepEqual(patchBody, { bio: "Valid bio", country: "JP" });
});

test("AccountSettings validates password change client-side then posts update", async (t) => {
  const me = {
    id: 2,
    username: "Alice",
    email: "alice@example.com",
    country: "TH",
    privileges: 1,
    role: "player",
    restricted: false,
    bio: "",
  };
  let postCalls = 0;
  let postBody: Record<string, unknown> | null = null;

  const { doc, window } = app(
    t,
    (url, init, method) => {
      if (url === "/api/auth/me") return Response.json({ user: me });
      if (url.startsWith("/api/users/2")) return Response.json(makeProfile(me));
      if (url === "/api/users/me/password" && method === "POST") {
        postCalls++;
        postBody = JSON.parse(String(init?.body ?? "{}"));
        return Response.json({ ok: true });
      }
      return undefined;
    },
    { url: "https://mock.invalid/?player=2", token: "alice-tok" },
  );

  await until(() => Boolean(buttonByText(doc, "Account Settings")));
  await delay(50);
  buttonByText(doc, "Account Settings")!.click();
  await until(() => Boolean(doc.querySelector('input[aria-label="Current Password"]')));

  const cur = doc.querySelector('input[aria-label="Current Password"]') as HTMLInputElement;
  const next = doc.querySelector('input[aria-label="New Password"]') as HTMLInputElement;
  const confirm = doc.querySelector('input[aria-label="Confirm New Password"]') as HTMLInputElement;

  buttonByText(doc, "Change Password")!.click();
  await until(() => (doc.body.textContent ?? "").includes("Enter your current password."));
  assert.equal(postCalls, 0);

  setInputValue(window, cur, "oldpass123");
  setInputValue(window, next, "short");
  setInputValue(window, confirm, "short");
  buttonByText(doc, "Change Password")!.click();
  await until(() =>
    (doc.body.textContent ?? "").includes("New password must be between 8 and 128 characters."),
  );
  assert.equal(postCalls, 0);

  setInputValue(window, next, "newpass1234");
  setInputValue(window, confirm, "mismatch123");
  buttonByText(doc, "Change Password")!.click();
  await until(() =>
    (doc.body.textContent ?? "").includes("New password and confirmation do not match."),
  );
  assert.equal(postCalls, 0);

  setInputValue(window, confirm, "newpass1234");
  buttonByText(doc, "Change Password")!.click();
  await until(() =>
    (doc.body.textContent ?? "").includes("Password changed. Other web sessions were signed out."),
  );
  assert.equal(postCalls, 1);
  assert.deepEqual(postBody, { current_password: "oldpass123", new_password: "newpass1234" });
  assert.equal(cur.value, "");
  assert.equal(next.value, "");
  assert.equal(confirm.value, "");
});

test("AccountSettings exports account JSON and deletes account", async (t) => {
  const me = {
    id: 2,
    username: "Alice",
    email: "alice@example.com",
    country: "TH",
    privileges: 1,
    role: "player",
    restricted: false,
    bio: "",
  };
  let exportAuth: string | null = null;
  let deleteBody: Record<string, unknown> | null = null;

  const { doc, window, objectUrls } = app(
    t,
    (url, init, method) => {
      if (url === "/api/auth/me") return Response.json({ user: me });
      if (url.startsWith("/api/users/2")) return Response.json(makeProfile(me));
      if (url === "/api/users/me/export" && method === "GET") {
        exportAuth = new Headers(init?.headers).get("Authorization");
        return Response.json({ profile: me, scores: [], rank_requests: [] });
      }
      if (url === "/api/users/me" && method === "DELETE") {
        deleteBody = JSON.parse(String(init?.body ?? "{}"));
        return Response.json({ ok: true });
      }
      return undefined;
    },
    { url: "https://mock.invalid/?player=2", token: "alice-tok" },
  );

  await until(() => Boolean(buttonByText(doc, "Account Settings")));
  await delay(50);
  buttonByText(doc, "Account Settings")!.click();
  await until(() => Boolean(doc.querySelector('input[aria-label="Confirm username"]')));

  // Export Data fetches with Bearer auth and creates a blob URL.
  const exportBtn = [...doc.querySelectorAll(".profile-section button")].find((b) =>
    /Export Data/.test(b.textContent ?? ""),
  ) as HTMLButtonElement | undefined;
  assert.ok(exportBtn, "Export Data button should exist");
  exportBtn.click();
  await until(() => objectUrls.length === 1);
  assert.equal(exportAuth, "Bearer alice-tok");

  // Delete Account sends credentials, clears localStorage token, and leaves profile view.
  setInputValue(window, doc.querySelector('input[aria-label="Confirm username"]') as HTMLInputElement, "Alice");
  setInputValue(window, doc.querySelector('input[aria-label="Delete password"]') as HTMLInputElement, "password123");
  const deleteBtn = [...doc.querySelectorAll(".profile-section button")].find((b) =>
    /Delete Account/.test(b.textContent ?? ""),
  ) as HTMLButtonElement | undefined;
  assert.ok(deleteBtn, "Delete Account button should exist");
  deleteBtn.click();

  await until(() => window.localStorage.getItem("osu_aio_token") === null);
  assert.deepEqual(deleteBody, { password: "password123", confirm_username: "Alice" });
  await until(() => !doc.querySelector(".profile-panel"));
});

test("ReplayViewerModal flips HR hit objects, draws keys, handles controls, Escape, and 404", async (t) => {
  const owner = {
    id: 2,
    username: "OwnerUser",
    email: "owner@example.com",
    country: "TH",
    privileges: 64,
    role: "owner",
    restricted: false,
    bio: "",
  };
  let replayAuth: string | null = null;
  let replayStatus = 200;

  const { doc, window, canvasCalls } = app(
    t,
    (url, init) => {
      if (url === "/api/auth/me") return Response.json({ user: owner });
      if (url === "/api/admin/users") return Response.json([owner]);
      if (url === "/api/admin/flags") {
        return Response.json({
          flags: [
            {
              id: 7,
              score_id: 42,
              user_id: 3,
              username: "Flagged",
              country: "TH",
              user_restricted: false,
              user_role: "player",
              beatmap_md5: "00112233445566778899aabbccddeeff",
              artist: "QA",
              title: "Map",
              version: "Insane",
              mode: 0,
              mods: 16,
              pp: 120,
              accuracy: 98.5,
              max_combo: 50,
              grade: "S",
              has_replay: true,
              flag_type: "cursor_teleport",
              severity: "medium",
              details: "jump",
              status: "pending",
              created_at: "2026-12-23 12:00:00",
            },
          ],
        });
      }
      if (url === "/api/replays/42/data") {
        replayAuth = new Headers(init?.headers).get("Authorization");
        if (replayStatus === 404) {
          return Response.json({ error: "not found" }, { status: 404 });
        }
        return Response.json({
          score: { id: 42, username: "Flagged" },
          beatmap: {
            circle_radius: 30,
            approach_time_ms: 600,
            mods: 16, // HR: flip object y (384 - 100 = 284), cursor stays unflipped (120)
            hit_objects: [{ x: 200, y: 100, time: 500, type: "circle" }],
          },
          frames: [
            [0, 150, 120, 1],
            [500, 200, 120, 1],
            [1000, 220, 120, 0],
          ],
        });
      }
      return undefined;
    },
    { token: "owner-tok" },
  );

  await until(() => Boolean(buttonByText(doc, "Inspect Replay")));
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() => Boolean(doc.querySelector('[role="dialog"][aria-label="Replay viewer"] canvas')));
  assert.equal(replayAuth, "Bearer owner-tok");

  await until(() => canvasCalls.some((c) => c.op === "arc"));
  const arcs = canvasCalls.filter((c) => c.op === "arc");
  // Object y=100 under HR must be flipped to 384 - 100 = 284.
  assert.ok(
    arcs.some((c) => c.args[0] === 200 && c.args[1] === 284 && c.args[2] === 30),
    `expected HR-flipped object arc at (200, 284), got ${JSON.stringify(arcs)}`,
  );
  // Cursor y=120 must remain unflipped.
  assert.ok(
    arcs.some((c) => c.args[0] === 150 && c.args[1] === 120 && c.args[2] === 6),
    `expected unflipped cursor arc at (150, 120), got ${JSON.stringify(arcs)}`,
  );

  const drawnTexts = canvasCalls.filter((c) => c.op === "fillText").map((c) => String(c.args[0]));
  for (const label of ["M1", "M2", "K1", "K2"]) {
    assert.ok(drawnTexts.includes(label), `expected key box label ${label}`);
  }

  // Timeline, speed, and play/pause controls work.
  const dialog = doc.querySelector('[role="dialog"][aria-label="Replay viewer"]')!;
  const timeline = dialog.querySelector('input[aria-label="Timeline"]') as HTMLInputElement;
  const speed = dialog.querySelector('select[aria-label="Speed"]') as HTMLSelectElement;
  setInputValue(window, timeline, "500");
  assert.equal(timeline.value, "500");
  setSelectValue(window, speed, "1.5");
  assert.equal(speed.value, "1.5");
  const playBtn = buttonByText(doc, "Play", dialog);
  assert.ok(playBtn, "Play button should exist");
  playBtn.click();
  await until(() => Boolean(buttonByText(doc, "Pause", dialog)));

  // Escape closes modal.
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  await until(() => !doc.querySelector('[role="dialog"][aria-label="Replay viewer"]'));

  // 404 renders role="alert" with "Replay unavailable".
  replayStatus = 404;
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() =>
    (doc.querySelector('[role="dialog"][aria-label="Replay viewer"] [role="alert"]')?.textContent ?? "").includes(
      "Replay unavailable",
    ),
  );
});

test("ReplayViewerModal renders Taiko, Catch, and Mania (incl. hold & Mirror) canvases", async (t) => {
  const owner = {
    id: 1,
    username: "Owner",
    email: "owner@example.com",
    country: "TH",
    privileges: 127,
    role: "owner",
    restricted: false,
  };
  let activePayload: Record<string, unknown> = {};

  const { doc, window, canvasCalls } = app(
    t,
    (url) => {
      if (url === "/api/auth/me") return Response.json({ user: owner });
      if (url === "/api/admin/users") return Response.json([owner]);
      if (url === "/api/admin/flags") {
        return Response.json({
          flags: [
            {
              id: 8,
              score_id: 99,
              user_id: 3,
              username: "ModeQA",
              country: "TH",
              user_restricted: false,
              user_role: "player",
              beatmap_md5: "00112233445566778899aabbccddeeff",
              artist: "QA",
              title: "Multi",
              version: "Diff",
              mode: 1,
              mods: 0,
              pp: 50,
              accuracy: 99,
              max_combo: 10,
              grade: "S",
              has_replay: true,
              flag_type: "test",
              severity: "low",
              details: "qa",
              status: "pending",
              created_at: "2026-12-27 00:00:00",
            },
          ],
        });
      }
      if (url === "/api/replays/99/data") return Response.json(activePayload);
      return undefined;
    },
    { token: "owner-tok" },
  );

  await until(() => Boolean(buttonByText(doc, "Inspect Replay")));

  // 1. Taiko (mode 1)
  activePayload = {
    score: { id: 99, username: "ModeQA", mode: 1, accuracy: 99.0, max_combo: 10 },
    beatmap: {
      circle_radius: 30,
      approach_time_ms: 600,
      mods: 0,
      hit_objects: [
        { x: 256, y: 192, time: 300, type: "circle", hit_sound: 0 },
        { x: 256, y: 192, time: 500, type: "circle", hit_sound: 2 },
      ],
    },
    frames: [
      [0, 0, 0, 1],
      [500, 0, 0, 2],
    ],
  };
  canvasCalls.length = 0;
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() => canvasCalls.some((c) => c.op === "fillText"));
  let texts = canvasCalls.filter((c) => c.op === "fillText").map((c) => String(c.args[0]));
  for (const label of ["L-Kat", "L-Don", "R-Don", "R-Kat"]) {
    assert.ok(texts.includes(label), `Taiko missing key label ${label}`);
  }
  assert.ok(canvasCalls.filter((c) => c.op === "arc").length >= 3, "expected Taiko receptor + Don/Kat arcs");
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  await until(() => !doc.querySelector('[role="dialog"][aria-label="Replay viewer"]'));

  // 2. Catch (mode 2)
  activePayload = {
    score: { id: 99, username: "ModeQA", mode: 2 },
    beatmap: {
      cs: 4,
      circle_radius: 30,
      approach_time_ms: 800,
      catcher_width: 97,
      mods: 0,
      hit_objects: [{ x: 180, y: 192, time: 400, type: "circle" }],
    },
    frames: [
      [0, 200, 0, 1],
      [500, 180, 0, 0],
    ],
  };
  canvasCalls.length = 0;
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() => canvasCalls.some((c) => c.op === "fillText"));
  texts = canvasCalls.filter((c) => c.op === "fillText").map((c) => String(c.args[0]));
  assert.ok(texts.includes("DASH"), "Catch missing DASH badge");
  assert.ok(canvasCalls.some((c) => c.op === "fillRect" && c.args[2] === 97), "expected Catch plate width 97");
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  await until(() => !doc.querySelector('[role="dialog"][aria-label="Replay viewer"]'));

  // 3. Mania 4K (mode 3) with hold note and Mirror mod (1 << 30)
  activePayload = {
    score: { id: 99, username: "ModeQA", mode: 3 },
    beatmap: {
      cs: 4,
      key_count: 4,
      circle_radius: 30,
      approach_time_ms: 600,
      mods: 1 << 30,
      hit_objects: [{ x: 64, y: 192, time: 200, type: "hold", end_time: 600 }],
    },
    frames: [
      [0, 8, 0, 0],
      [500, 8, 0, 0],
    ],
  };
  canvasCalls.length = 0;
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() => canvasCalls.some((c) => c.op === "fillText"));
  texts = canvasCalls.filter((c) => c.op === "fillText").map((c) => String(c.args[0]));
  for (const lane of ["1", "2", "3", "4"]) {
    assert.ok(texts.includes(lane), `Mania missing lane label ${lane}`);
  }
  // Under Mirror mod, col 0 (x=64) flips to col 3 (laneX = 148 + 3*54 + 2 = 312).
  assert.ok(
    canvasCalls.some((c) => c.op === "fillRect" && c.args[0] === 312 && c.args[2] === 50),
    `expected mirrored Mania note in lane 4 (x=312), got ${JSON.stringify(canvasCalls.filter((c) => c.op === "fillRect"))}`,
  );
});

test("the portal stays in English with a saved legacy language preference", async (t) => {
  const { doc } = app(t, () => undefined, { legacyLanguage: "th" });
  await until(() => !!doc.body.textContent?.includes("Global Leaderboard"));
  assert.ok(buttonByText(doc, "Start playing"));
  assert.ok(buttonByText(doc, "Login"));
  assert.equal(doc.querySelector(".lang-toggle"), null);
  assert.doesNotMatch(doc.body.textContent ?? "", /[\u0E00-\u0E7F]/);
});

test("ReplayViewerModal supports AbortController, keyboard shortcuts, and frametime stats", async (t) => {
  const owner = {
    id: 1,
    username: "Owner",
    email: "owner@example.com",
    country: "TH",
    privileges: 127,
    role: "owner",
    restricted: false,
  };
  let lastSignal: AbortSignal | undefined;
  let holdPending = false;
  const pending = deferred<Response>();

  const { doc, window } = app(
    t,
    (url, init) => {
      if (url === "/api/auth/me") return Response.json({ user: owner });
      if (url === "/api/admin/users") return Response.json([owner]);
      if (url === "/api/admin/flags") {
        return Response.json({
          flags: [
            {
              id: 12,
              score_id: 77,
              user_id: 3,
              username: "ShortcutQA",
              country: "TH",
              user_restricted: false,
              user_role: "player",
              beatmap_md5: "00112233445566778899aabbccddeeff",
              artist: "QA",
              title: "Keys",
              version: "Diff",
              mode: 0,
              mods: 0,
              pp: 80,
              accuracy: 97.5,
              max_combo: 20,
              grade: "A",
              has_replay: true,
              flag_type: "timewarp_cadence",
              severity: "medium",
              details: "cadence",
              status: "pending",
              created_at: "2027-01-01 00:00:00",
            },
          ],
        });
      }
      if (url === "/api/replays/77/data") {
        lastSignal = init?.signal as AbortSignal | undefined;
        if (holdPending) return pending.promise;
        return Response.json({
          score: { id: 77, username: "ShortcutQA", mode: 0 },
          beatmap: {
            circle_radius: 30,
            approach_time_ms: 600,
            mods: 0,
            hit_objects: [{ x: 256, y: 192, time: 1000, type: "circle" }],
          },
          frames: [
            [0, 256, 192, 0],
            [16, 256, 192, 1],
            [5000, 256, 192, 0],
            [10000, 256, 192, 2],
          ],
        });
      }
      return undefined;
    },
    { token: "owner-tok" },
  );

  await until(() => Boolean(buttonByText(doc, "Inspect Replay")));
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() => Boolean(doc.querySelector('[role="dialog"][aria-label="Replay viewer"] canvas')));
  assert.ok(lastSignal, "fetch should receive an AbortSignal");
  assert.equal(lastSignal!.aborted, false);

  const dialog = doc.querySelector('[role="dialog"][aria-label="Replay viewer"]')!;
  const timeline = dialog.querySelector('input[aria-label="Timeline"]') as HTMLInputElement;

  // ArrowRight seeks forward +5s, ArrowLeft seeks back -5s.
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowRight" }));
  await until(() => timeline.value === "5000");
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowLeft" }));
  await until(() => timeline.value === "0");

  // Space toggles Play / Pause.
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: " ", code: "Space" }));
  await until(() => Boolean(buttonByText(doc, "Pause", dialog)));
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: " ", code: "Space" }));
  await until(() => Boolean(buttonByText(doc, "Play", dialog)));

  // Opened from StaffPanel flag queue -> frametime stats panel auto-opens, and toggle works both ways.
  await until(() => Boolean(dialog.querySelector('[data-testid="frametime-panel"]')));
  buttonByText(doc, "Hide frametime", dialog)!.click();
  await until(() => !dialog.querySelector('[data-testid="frametime-panel"]'));
  buttonByText(doc, "Frametime stats", dialog)!.click();
  await until(() => Boolean(dialog.querySelector('[data-testid="frametime-panel"]')));

  // Close modal cleanly.
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  await until(() => !doc.querySelector('[role="dialog"][aria-label="Replay viewer"]'));

  // Reopen with pending fetch and close immediately -> AbortController must abort.
  holdPending = true;
  buttonByText(doc, "Inspect Replay")!.click();
  await until(() => Boolean(lastSignal) && !lastSignal!.aborted);
  const pendingSignal = lastSignal!;
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
  await until(() => pendingSignal.aborted);
  pending.resolve(Response.json({ error: "late" }, { status: 404 }));
});
