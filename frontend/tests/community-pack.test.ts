import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// Real JSDOM render tests for First Places (#1), Beatmap Rank Requests,
// Live Announcement controls, and Anti-Cheat Review Queue.
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find((asset) => asset.type === "chunk" && asset.isEntry)!.code;

async function until(check: () => boolean) {
  for (let i = 0; i < 300; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail("Expected UI update did not arrive");
}

function app(
  t: test.TestContext,
  route: string,
  handler: (url: string, init?: RequestInit) => unknown,
  withToken = true,
) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/?" + route,
    runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  window.Headers = Headers;
  if (withToken) window.localStorage.setItem("osu_aio_token", "mock-token");
  window.fetch = (async (url: string, init?: RequestInit) => {
    const data = handler(url, init);
    if (data !== undefined) return Response.json(data);
    if (url.startsWith("/api/users/me/friends")) return Response.json([]);
    if (url.startsWith("/api/leaderboard")) return Response.json([]);
    if (url.startsWith("/api/scores/recent")) return Response.json([]);
    if (url === "/api/beatmaps") return Response.json([]);
    if (url === "/api/health") return Response.json({ status: "ok", server_name: "Test" });
    if (url === "/api/stats") return Response.json({});
    return Response.json([]);
  }) as typeof window.fetch;
  window.eval(code);
  return { doc, window };
}

test("profile shows First Places (#1) stat card and score list", async (t) => {
  const { doc } = app(t, "player=2", (url) => {
    if (url.startsWith("/api/users/2?")) {
      return {
        user: {
          id: 2,
          username: "AcePlayer",
          country: "TH",
          role: "player",
          created_at: "2026-12-01 00:00:00",
        },
        mode: 0,
        rx: false,
        global_rank: 1,
        country_rank: 1,
        stats: {
          user_id: 2,
          mode: 0,
          pp: 123.4,
          accuracy: 99.5,
          playcount: 10,
          ranked_score: 50000,
          total_score: 75000,
        },
        first_place_count: 3,
        first_places: [
          {
            id: 77,
            beatmap_md5: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            beatmap_set_id: 1234,
            beatmap_title: "Artist - First Map",
            beatmap_version: "Insane",
            mode: 0,
            score: 50000,
            max_combo: 200,
            mods: 0,
            grade: "SS",
            accuracy: 100.0,
            pp: 123.4,
            status: 2,
            verification_status: "simulated_verified",
            ranking_eligible: true,
            has_replay: true,
            created_at: "2026-12-10 00:00:00",
          },
        ],
        top_scores: [],
        recent_scores: [],
      };
    }
    return undefined;
  }, false);

  await until(() => (doc.body.textContent ?? "").includes("First Place (#1) Plays"));
  const text = doc.body.textContent ?? "";
  assert.match(text, /First Places \(#1\)/);
  assert.match(text, /Artist - First Map/);
  assert.match(text, /123pp/);
});

test("beatmap view submits a rank request and switches to pending", async (t) => {
  const md5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
  let posted = false;
  const { doc } = app(t, `beatmap=${md5}`, (url, init) => {
    if (url === "/api/auth/me") {
      return {
        user: { id: 2, username: "Requester", country: "TH", role: "player" },
      };
    }
    if (url.startsWith(`/api/beatmaps/${md5}?`)) {
      return {
        beatmap: {
          id: 500,
          set_id: 400,
          md5,
          artist: "Pend",
          title: "Unranked Song",
          version: "Hard",
          creator: "Mapper",
          mode: 0,
          status: 0,
          stars: 4.2,
          bpm: 160,
          max_combo: 300,
        },
        mode: 0,
        rx: false,
        difficulties: [],
        pending_rank_request: false,
        scores: [],
      };
    }
    if (url === `/api/beatmaps/${md5}/rank-request` && init?.method === "POST") {
      posted = true;
      return { id: 1, beatmap_md5: md5, target_status: 2, note: "", status: "pending" };
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("Request Rank"));
  const btn = Array.from(doc.querySelectorAll("button")).find(
    (b) => b.textContent?.trim() === "Request Rank",
  );
  assert.ok(btn, "Request Rank button should render");
  btn!.click();
  await until(() => (doc.body.textContent ?? "").includes("Rank Request Pending"));
  assert.equal(posted, true);
});

test("staff panel renders announcement controls, rank requests, and anti-cheat queue", async (t) => {
  const { doc } = app(t, "", (url) => {
    if (url === "/api/auth/me") {
      return {
        user: { id: 2, username: "OwnerUser", country: "TH", role: "owner" },
      };
    }
    if (url === "/api/stats") {
      return { live_announcement: "Welcome to the server!" };
    }
    if (url === "/api/admin/users") {
      return [{ id: 2, username: "OwnerUser", country: "TH", role: "owner", restricted: false }];
    }
    if (url === "/api/admin/audit") return [];
    if (url === "/api/admin/invites") return { invites: [] };
    if (url === "/api/admin/rank-requests") {
      return {
        requests: [
          {
            id: 10,
            beatmap_md5: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            artist: "ReqArtist",
            title: "ReqTitle",
            version: "Extra",
            stars: 5.5,
            target_status: 5,
            note: "Fun map",
            requester_username: "Alice",
          },
        ],
      };
    }
    if (url === "/api/admin/flags") {
      return {
        flags: [
          {
            id: 20,
            score_id: 99,
            user_id: 3,
            username: "Suspect",
            country: "TH",
            user_restricted: false,
            user_role: "player",
            artist: "FlagArtist",
            title: "FlagTitle",
            version: "Insane",
            pp: 250.5,
            accuracy: 98.12,
            has_replay: true,
            flag_type: "replay_stealing",
            severity: "high",
            details: "prior score #12 by user #4",
          },
        ],
      };
    }
    return undefined;
  });

  await until(() => (doc.body.textContent ?? "").includes("Anti-Cheat Review Queue"));
  await until(() => (doc.body.textContent ?? "").includes("ReqTitle"));
  await until(() => (doc.body.textContent ?? "").includes("replay_stealing"));
  const text = doc.body.textContent ?? "";
  assert.match(text, /Live Announcement Banner/);
  assert.match(text, /Publish Banner/);
  assert.match(text, /Clear Banner/);
  assert.match(text, /Approve/);
  assert.match(text, /Reject/);
  assert.match(text, /Dismiss/);
  assert.match(text, /Restrict User/);
  const replayBtn = [...doc.querySelectorAll("button")].find(
    (b) => b.textContent?.trim() === "↓ .osr",
  );
  assert.ok(replayBtn, "Expected authenticated .osr download button in Anti-Cheat Review Queue");
});
