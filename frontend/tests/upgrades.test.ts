import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// DOM smoke tests for the beatmap/profile/leaderboard upgrades, exercising
// the actual React app against a mocked API (no server, no network).
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find((asset) => asset.type === "chunk" && asset.isEntry).code;
const md5 = "a".repeat(32);
const easyMd5 = "b".repeat(32);

const item = {
  id: 702, set_id: 700, md5, title: "Blue Sky", artist: "Aurora",
  version: "Insane", creator: "MapperOne", mode: 0, status: 2, stars: 5.5,
  bpm: 180, max_combo: 1000, score_count: 2,
};
const difficulties = [
  { id: 701, set_id: 700, md5: easyMd5, version: "Easy", mode: 0, status: 2, stars: 1.5, bpm: 180, max_combo: 400 },
  { id: 702, set_id: 700, md5, version: "Insane", mode: 0, status: 2, stars: 5.5, bpm: 180, max_combo: 1000 },
];
const score = {
  id: 11, beatmap_md5: md5, beatmap_set_id: 700,
  beatmap_title: "Aurora - Blue Sky", beatmap_version: "Insane", mode: 0,
  score: 1000000, max_combo: 1000, mods: 0, grade: "XH", accuracy: 100,
  pp: 300, status: 2, verification_status: "simulated_verified",
  ranking_eligible: true, has_replay: false, created_at: "2026-01-01 00:00:00",
};
const profile = {
  user: {
    id: 2, username: "ThaiOne", safe_name: "thaione", country: "TH",
    privileges: 1, role: "player", created_at: "2026-01-01 00:00:00",
  },
  mode: 0, rx: false, global_rank: 2, country_rank: 1,
  grade_counts: { ssh: 3, ss: 1, sh: 2, s: 4, a: 5 },
  has_banner: true, ranking_eligible: true, online: false,
  stats: {
    user_id: 2, mode: 0, pp: 300, accuracy: 99.5, playcount: 10,
    ranked_score: 1000000, total_score: 2000000,
  },
  top_scores: [score],
  recent_scores: [],
};
const leaderboardRow = {
  rank: 1, ranking_eligible: true, user_id: 2, username: "ThaiOne",
  country: "TH", role: "player", pp: 300, accuracy: 99.5, playcount: 10,
  ranked_score: 1000000, total_score: 2000000,
};

async function until(check: () => boolean) {
  for (let i = 0; i < 300; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail("Expected UI update did not arrive");
}

function app(t: test.TestContext, route: string, owner = false) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/?" + route,
    runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  const calls: string[] = [];
  window.Headers = Headers;
  if (owner) window.localStorage.setItem("osu_aio_token", "mock-token");
  window.fetch = async (url: string) => {
    calls.push(url);
    if (url.startsWith("/api/beatmaps/search")) {
      return Response.json({ items: [item], total: 1, limit: 24, offset: 0 });
    }
    if (url.startsWith("/api/beatmaps/")) {
      return Response.json({
        beatmap: { ...item }, mode: 0, rx: false, scores: [], difficulties,
      });
    }
    if (url.startsWith("/api/users/2")) return Response.json(profile);
    if (url === "/api/auth/me") {
      return Response.json({
        user: { id: 2, username: "ThaiOne", country: "TH", privileges: 1, role: "player" },
      });
    }
    if (url.startsWith("/api/leaderboard")) return Response.json([leaderboardRow]);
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

test("beatmap browser quick chips, URL sync, preview and difficulty switcher", async (t) => {
  const { calls, doc, window } = app(t, "view=beatmaps&has_scores=1&status=2");
  await until(() => doc.querySelectorAll(".beatmap-card").length === 1);
  // Initial filters come from the URL.
  assert.ok(
    calls.some((u) => u.includes("has_scores=1") && u.includes("status=2")),
    calls.join(", "),
  );
  assert.equal(buttonByText(doc, "Has Scores").getAttribute("aria-pressed"), "true");
  assert.equal(buttonByText(doc, "Ranked").getAttribute("aria-pressed"), "true");

  // Quick chip updates both the request and the URL.
  buttonByText(doc, "3★–5★").click();
  await until(() => window.location.search.includes("min_stars=3"));
  assert.ok(window.location.search.includes("max_stars=5"));
  await until(() =>
    calls.some((u) => u.includes("min_stars=3") && u.includes("max_stars=5")),
  );

  // Reset clears every filter from the URL.
  buttonByText(doc, "Reset").click();
  await until(() => !window.location.search.includes("has_scores"));
  assert.ok(!window.location.search.includes("min_stars"));
  assert.ok(window.location.search.includes("view=beatmaps"));

  // Preview button must not open the map.
  const preview = doc.querySelector(
    '[aria-label="Play audio preview"]',
  ) as HTMLButtonElement;
  assert.ok(preview);
  preview.click();
  await delay(50);
  assert.ok(!window.location.search.includes("beatmap="));
  assert.equal(doc.querySelectorAll(".beatmap-card").length, 1);

  // Opening the card shows the difficulty switcher; switching updates URL.
  (doc.querySelector(".beatmap-card") as HTMLElement).click();
  await until(() => doc.querySelectorAll(".difficulty-btn").length === 2);
  assert.ok(doc.querySelector('[aria-label="Play audio preview"], [aria-label="Stop audio preview"]'));
  const easy = [...doc.querySelectorAll(".difficulty-btn")].find((b) =>
    b.textContent?.includes("Easy"),
  ) as HTMLButtonElement;
  assert.match(easy.textContent ?? "", /★ 1\.50/);
  easy.click();
  await until(() => window.location.search.includes("beatmap=" + easyMd5));
});

test("profile shows country rank, grade counts, banner and score cover", async (t) => {
  const { doc } = app(t, "player=2", true);
  await until(() => (doc.body.textContent ?? "").includes("Country Rank"));
  assert.match(doc.body.textContent ?? "", /#1 TH/);
  assert.match(doc.body.textContent ?? "", /Global Rank/);
  const grades = doc.querySelector(".grade-counts");
  assert.ok(grades);
  assert.match(grades.textContent ?? "", /SSH\s*3/);
  assert.match(grades.textContent ?? "", /A\s*5/);
  const hero = doc.querySelector(".profile-hero") as HTMLElement;
  assert.ok(hero.className.includes("has-banner"));
  assert.ok(hero.style.backgroundImage.includes("/b/2"));
  const cover = doc.querySelector(".score-cover") as HTMLImageElement;
  assert.ok(cover);
  assert.equal(
    cover.getAttribute("src"),
    "https://assets.ppy.sh/beatmaps/700/covers/list.jpg",
  );
  assert.equal(cover.getAttribute("loading"), "lazy");
  // Country chip carries the flag plus the code.
  assert.match(doc.querySelector(".country-chip")?.textContent ?? "", /TH/);
  // Owner sees banner controls.
  await until(() => Boolean(buttonByText(doc, "Upload Banner")));
  assert.ok(buttonByText(doc, "Reset Banner"));
});

test("leaderboard country filter syncs with the URL and resets", async (t) => {
  const { calls, doc, window } = app(t, "country=TH");
  await until(() => calls.some((u) => u.includes("/api/leaderboard") && u.includes("country=TH")));
  await until(() => (doc.body.textContent ?? "").includes("ThaiOne"));
  const select = doc.querySelector(
    '[aria-label="Leaderboard country"]',
  ) as HTMLSelectElement;
  assert.equal(select.value, "TH");

  const setter = Object.getOwnPropertyDescriptor(
    window.HTMLSelectElement.prototype, "value",
  )!.set!;
  setter.call(select, "JP");
  select.dispatchEvent(new window.Event("change", { bubbles: true }));
  await until(() => window.location.search.includes("country=JP"));
  await until(() => calls.some((u) => u.includes("country=JP")));

  buttonByText(doc, "Reset").click();
  await until(() => !window.location.search.includes("country="));
});
