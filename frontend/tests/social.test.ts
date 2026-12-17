import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// DOM smoke tests for bio/settings, score detail modal, rank history graph
// and friends UI against a mocked API (no server, no network).
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find((asset) => asset.type === "chunk" && asset.isEntry).code;
const md5 = "a".repeat(32);

const score = {
  id: 11, beatmap_md5: md5, beatmap_set_id: 700,
  beatmap_title: "Aurora - Blue Sky", beatmap_version: "Insane", mode: 0,
  score: 1000000, max_combo: 1000, mods: 8, grade: "XH", accuracy: 99.5,
  pp: 300, status: 2, verification_status: "simulated_verified",
  ranking_eligible: true, has_replay: true, created_at: "2026-01-01 00:00:00",
};
const detail = {
  id: 11, user_id: 2, username: "ThaiOne", country: "TH",
  beatmap_md5: md5, beatmap_set_id: 700, beatmap_title: "Blue Sky",
  beatmap_artist: "Aurora", beatmap_version: "Insane", beatmap_stars: 5.5,
  beatmap_max_combo: 1200, beatmap_status: 2, mode: 0, rx: false,
  score: 1000000, max_combo: 1000, count_300: 900, count_100: 50,
  count_50: 10, count_miss: 5, mods: 8, grade: "XH", accuracy: 99.5,
  pp: 300, verification_status: "simulated_verified",
  ranking_eligible: true, has_replay: true, created_at: "2026-01-01 00:00:00",
};
function profileFor(id: number) {
  return {
    user: {
      id, username: id === 2 ? "ThaiOne" : "OtherOne", safe_name: "x",
      country: "TH", bio: id === 2 ? "Hello <b>world</b>\nsecond line" : "",
      privileges: 1, role: "player", created_at: "2026-01-01 00:00:00",
    },
    mode: 0, rx: false, global_rank: 1, country_rank: 1,
    grade_counts: { ssh: 1, ss: 0, sh: 0, s: 0, a: 0 },
    has_banner: false,
    rank_history:
      id === 2
        ? [
            { day: "2026-01-01", global_rank: 5, pp: 100, accuracy: 98 },
            { day: "2026-01-02", global_rank: 3, pp: 200, accuracy: 99 },
            { day: "2026-01-03", global_rank: 1, pp: 300, accuracy: 99.5 },
          ]
        : id === 3
          ? [{ day: "2026-01-03", global_rank: 2, pp: 250, accuracy: 99 }]
          : [],
    ranking_eligible: true, online: false,
    stats: {
      user_id: id, mode: 0, pp: 300, accuracy: 99.5, playcount: 10,
      ranked_score: 1000000, total_score: 2000000,
    },
    top_scores: [score],
    recent_scores: [],
  };
}

async function until(check: () => boolean) {
  for (let i = 0; i < 300; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail("Expected UI update did not arrive");
}

function app(t: test.TestContext, route: string) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/?" + route,
    runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  const calls: Array<{ url: string; method: string; body: string }> = [];
  window.Headers = Headers;
  window.localStorage.setItem("osu_aio_token", "mock-token");
  window.fetch = async (url: string, init?: RequestInit) => {
    calls.push({ url, method: init?.method ?? "GET", body: String(init?.body ?? "") });
    if (url.startsWith("/api/users/me/friends")) {
      if (route.includes("player=3")) return Response.json([]);
      return Response.json([
        { id: 3, username: "OtherOne", country: "JP", role: "player", online: true, mutual: true },
      ]);
    }
    if (url.match(/\/api\/users\/\d+\/friend$/)) {
      return Response.json({ ok: true, friend: true, mutual: true });
    }
    if (url === "/api/users/me/profile") {
      return Response.json({
        ok: true,
        user: { id: 2, username: "ThaiOne", country: "JP", bio: "New bio", privileges: 1, role: "player" },
      });
    }
    if (url === "/api/users/me/password") return Response.json({ ok: true });
    if (url.startsWith("/api/scores/11")) return Response.json(detail);
    const profileMatch = url.match(/^\/api\/users\/(\d+)/);
    if (profileMatch) return Response.json(profileFor(Number(profileMatch[1])));
    if (url === "/api/auth/me") {
      return Response.json({
        user: { id: 2, username: "ThaiOne", country: "TH", bio: "hi", privileges: 1, role: "player" },
      });
    }
    if (url.startsWith("/api/leaderboard")) return Response.json([]);
    if (url === "/api/beatmaps") return Response.json([]);
    return Response.json(url.endsWith("stats") ? {} : []);
  };
  window.eval(code);
  return { calls, doc, window };
}

function buttonByText(doc: Document, text: string) {
  return [...doc.querySelectorAll("button")].find(
    (b) => b.textContent?.trim() === text,
  ) as HTMLButtonElement;
}
function setValue(window: Window, el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto =
    el instanceof window.HTMLTextAreaElement
      ? window.HTMLTextAreaElement.prototype
      : window.HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(el, value);
  el.dispatchEvent(new window.Event("input", { bubbles: true }));
}

test("profile bio is plain text, chart toggles, settings save bio and password", async (t) => {
  const { calls, doc, window } = app(t, "player=2");
  await until(() => (doc.body.textContent ?? "").includes("About Me"));
  const bio = doc.querySelector(".bio-text");
  assert.ok(bio);
  // Markup in the bio renders as text, never as HTML.
  assert.match(bio.textContent ?? "", /<b>world<\/b>/);
  assert.equal(bio.querySelector("b"), null);

  // Rank history: polyline + Rank/PP toggle.
  await until(() => Boolean(doc.querySelector(".rank-history-svg polyline")));
  assert.match(doc.body.textContent ?? "", /Rank \/ PP History/);
  buttonByText(doc, "PP").click();
  await until(() => (doc.body.textContent ?? "").includes("300pp"));

  // Account settings: bio counter + save, password validation + change.
  buttonByText(doc, "Account Settings").click();
  await until(() => Boolean(doc.querySelector('[aria-label="Bio"]')));
  const bioInput = doc.querySelector('[aria-label="Bio"]') as HTMLTextAreaElement;
  setValue(window as never, bioInput, "New bio");
  await until(() => (doc.body.textContent ?? "").includes("7 / 500"));
  buttonByText(doc, "Save Profile").click();
  await until(() => calls.some((c) => c.url === "/api/users/me/profile" && c.method === "PATCH"));
  const patch = calls.find((c) => c.url === "/api/users/me/profile")!;
  assert.match(patch.body, /New bio/);
  await until(() => (doc.body.textContent ?? "").includes("Profile saved."));

  setValue(window as never, doc.querySelector('[aria-label="Current Password"]') as HTMLInputElement, "password123");
  setValue(window as never, doc.querySelector('[aria-label="New Password"]') as HTMLInputElement, "newpassword456");
  setValue(window as never, doc.querySelector('[aria-label="Confirm New Password"]') as HTMLInputElement, "mismatch456");
  buttonByText(doc, "Change Password").click();
  await until(() => (doc.body.textContent ?? "").includes("do not match"));
  setValue(window as never, doc.querySelector('[aria-label="Confirm New Password"]') as HTMLInputElement, "newpassword456");
  buttonByText(doc, "Change Password").click();
  await until(() => calls.some((c) => c.url === "/api/users/me/password"));
  await until(() => (doc.body.textContent ?? "").includes("Password changed."));
});

test("score detail modal opens from a score card and closes with Escape", async (t) => {
  const { doc, window } = app(t, "player=2");
  await until(() => Boolean(buttonByText(doc, "Details")));
  buttonByText(doc, "Details").click();
  await until(() => (doc.body.textContent ?? "").includes("Score Details"));
  await until(() => (doc.body.textContent ?? "").includes("900"));
  assert.match(doc.body.textContent ?? "", /1000x \/ 1200x/);
  assert.ok(buttonByText(doc, "Open Beatmap"));
  assert.match(doc.body.textContent ?? "", /Download \.osr/);
  window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  await until(() => !(doc.body.textContent ?? "").includes("Score Details"));
});

test("friends panel and add-friend flow with mutual badge; 1-point and empty charts", async (t) => {
  const overview = app(t, "");
  await until(() => (overview.doc.body.textContent ?? "").includes("Friends (1)"));
  assert.match(overview.doc.body.textContent ?? "", /OtherOne/);
  assert.match(overview.doc.body.textContent ?? "", /Mutual/);
  assert.match(overview.doc.body.textContent ?? "", /Online/);

  const other = app(t, "player=3");
  await until(() => Boolean(buttonByText(other.doc, "+ Add Friend")));
  buttonByText(other.doc, "+ Add Friend").click();
    await until(() =>
    other.calls.some((c) => c.url === "/api/users/3/friend" && c.method === "POST"),
  );
  await until(() => (other.doc.body.textContent ?? "").includes("✓ Friends"));
  assert.match(other.doc.body.textContent ?? "", /Mutual/);
  // Single history point shows the point plus guidance text.
  assert.match(other.doc.body.textContent ?? "", /First snapshot/);

  const empty = app(t, "player=4");
  await until(() => (empty.doc.body.textContent ?? "").includes("No rank history yet"));
});
