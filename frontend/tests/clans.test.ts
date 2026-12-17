import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// DOM tests for ClansView, [TAG] badges and the Medals showcase.
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find((asset) => asset.type === "chunk" && asset.isEntry).code;
const md5 = "b".repeat(32);

const clan = {
  id: 5, name: "Alpha", tag: "ALP", description: "first clan",
  owner_id: 3, owner_username: "OtherOne", member_count: 2,
  total_pp: 450, created_at: "2026-01-01 00:00:00",
};
const clanDetail = {
  ...clan,
  members: [
    { user_id: 3, username: "OtherOne", country: "JP", role: "player", clan_role: "owner", pp: 300, online: true, joined_at: "2026-01-01 00:00:00" },
    { user_id: 4, username: "FourthOne", country: "TH", role: "player", clan_role: "member", pp: 150, online: false, joined_at: "2026-01-02 00:00:00" },
  ],
};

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
    const method = init?.method ?? "GET";
    calls.push({ url, method, body: String(init?.body ?? "") });
    if (url === "/api/clans" && method === "GET") return Response.json([clan]);
    if (url === "/api/clans" && method === "POST") {
      return Response.json({ ...clan, id: 9, name: "Gamma", tag: "GAM" }, { status: 201 });
    }
    if (url.match(/^\/api\/clans\/\d+\/join$/)) return Response.json({ ok: true, clan_id: 5 });
    if (url === "/api/clans/leave") return Response.json({ ok: true, clan_id: 5 });
    if (url.match(/^\/api\/clans\/\d+$/)) return Response.json(clanDetail);
    if (url.startsWith("/api/users/me/friends")) return Response.json([]);
    if (url.startsWith("/api/leaderboard")) {
      return Response.json([{
        rank: 1, ranking_eligible: true, user_id: 3, username: "OtherOne",
        country: "JP", role: "player", pp: 300, accuracy: 99, playcount: 10,
        ranked_score: 1000000, total_score: 2000000, clan_tag: "ALP",
      }]);
    }
    if (url.startsWith("/api/scores/recent")) {
      return Response.json([{
        id: 11, user_id: 3, username: "OtherOne", country: "JP",
        beatmap_md5: md5, beatmap_set_id: 700, beatmap_title: "Aurora - Blue Sky",
        beatmap_version: "Insane", mode: 0, score: 1000000, max_combo: 1000,
        mods: 0, grade: "S", accuracy: 99, pp: 300,
        verification_status: "simulated_verified", ranking_eligible: true,
        has_replay: false, created_at: "2026-01-01 00:00:00", clan_tag: "ALP",
      }]);
    }
    const profileMatch = url.match(/^\/api\/users\/(\d+)/);
    if (profileMatch) {
      const id = Number(profileMatch[1]);
      return Response.json({
        user: {
          id, username: "ThaiOne", safe_name: "thaione", country: "TH", bio: "",
          privileges: 1, role: "player", created_at: "2026-01-01 00:00:00",
        },
        mode: 0, rx: false, global_rank: 1, country_rank: 1,
        grade_counts: { ssh: 0, ss: 0, sh: 0, s: 1, a: 0 },
        has_banner: false, rank_history: [],
        medals: [
          { id: "first_pass", name: "First Steps", description: "Pass a beatmap for the first time", category: "General", unlocked_at: "2026-01-01 00:00:00" },
          { id: "pp_100", name: "100pp Club", description: "Set a ranking-eligible score worth at least 100pp", category: "Performance", unlocked_at: "2026-01-02 00:00:00" },
        ],
        clan: { id: 5, tag: "ALP", name: "Alpha" },
        ranking_eligible: true, online: false,
        stats: { user_id: id, mode: 0, pp: 300, accuracy: 99, playcount: 10, ranked_score: 1000000, total_score: 2000000 },
        top_scores: [], recent_scores: [],
      });
    }
    if (url === "/api/auth/me") {
      return Response.json({
        user: { id: 2, username: "ThaiOne", country: "TH", bio: "", privileges: 1, role: "player" },
      });
    }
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
function setValue(window: Window, el: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(el, value);
  el.dispatchEvent(new window.Event("input", { bubbles: true }));
}

test("clan tag badges on leaderboard and recent scores", async (t) => {
  const { doc } = app(t, "");
  await until(() => (doc.body.textContent ?? "").includes("[ALP]"));
  assert.match(doc.body.textContent ?? "", /OtherOne/);
  assert.ok(doc.querySelectorAll(".clan-tag").length >= 2);
  assert.doesNotMatch(doc.body.textContent ?? "", /example\.org|password_hash|webhooks/);
});

test("clans view lists, creates, opens detail and joins", async (t) => {
  const { calls, doc, window } = app(t, "view=clans");
  await until(() => (doc.body.textContent ?? "").includes("Alpha"));
  assert.match(doc.body.textContent ?? "", /\[ALP\]/);
  assert.match(doc.body.textContent ?? "", /Create a Clan/);

  const inputs = [...doc.querySelectorAll(".clan-create-form input")] as HTMLInputElement[];
  assert.equal(inputs.length, 3);
  setValue(window, inputs[0], "Gamma");
  setValue(window, inputs[1], "GAM");
  setValue(window, inputs[2], "third clan");
  buttonByText(doc, "Create Clan").click();
  await until(() =>
    calls.some((c) => c.url === "/api/clans" && c.method === "POST" && c.body.includes("Gamma")),
  );
  await until(() => (doc.body.textContent ?? "").includes("Clan created!"));

  buttonByText(doc, "Back to Clans").click();
  await until(() => Boolean(buttonByText(doc, "Alpha")));
  buttonByText(doc, "Alpha").click();
  await until(() => (doc.body.textContent ?? "").includes("FourthOne"));
  assert.match(doc.body.textContent ?? "", /owner/);
  buttonByText(doc, "Join Clan").click();
  await until(() =>
    calls.some((c) => c.url === "/api/clans/5/join" && c.method === "POST"),
  );
  await until(() => (doc.body.textContent ?? "").includes("Joined clan!"));
  assert.doesNotMatch(doc.body.textContent ?? "", /example\.org|password_hash|webhooks/);
});

test("profile medals showcase and clan tag", async (t) => {
  const { doc } = app(t, "player=2");
  await until(() => (doc.body.textContent ?? "").includes("Medals"));
  assert.match(doc.body.textContent ?? "", /2 unlocked/);
  assert.match(doc.body.textContent ?? "", /First Steps/);
  assert.match(doc.body.textContent ?? "", /100pp Club/);
  assert.match(doc.body.textContent ?? "", /\[ALP\]/);
  assert.doesNotMatch(doc.body.textContent ?? "", /example\.org|password_hash|webhooks/);
});
