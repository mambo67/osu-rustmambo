import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// DOM tests for Match History + Admin Restrict/Audit Log.
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find((asset) => asset.type === "chunk" && asset.isEntry).code;

async function until(check: () => boolean) {
  for (let i = 0; i < 300; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail("Expected UI update did not arrive");
}

function app(t: test.TestContext, route: string, handler: (url: string) => unknown) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/?" + route,
    runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  window.Headers = Headers;
  window.localStorage.setItem("osu_aio_token", "mock-token");
  window.fetch = async (url: string) => {
    const data = handler(url);
    if (data !== undefined) return Response.json(data);
    if (url.startsWith("/api/users/me/friends")) return Response.json([]);
    if (url.startsWith("/api/leaderboard")) return Response.json([]);
    if (url.startsWith("/api/scores/recent")) return Response.json([]);
    if (url === "/api/beatmaps") return Response.json([]);
    return Response.json(url.endsWith("stats") ? {} : []);
  };
  window.eval(code);
  return { doc, window };
}

test("multiplayer view shows match history and expands games", async (t) => {
  const { doc } = app(t, "view=multiplayer", (url) => {
    if (url === "/api/multiplayer") return [];
    if (url.startsWith("/api/matches?")) {
      return [
        {
          id: 5, name: "History Room", mode: 0, team_type: 0, win_condition: 0,
          game_count: 1, started_at: "2026-12-17 10:00:00", ended_at: "2026-12-17 10:10:00",
        },
      ];
    }
    if (url === "/api/matches/5") {
      return {
        id: 5, name: "History Room", mode: 0, team_type: 0, win_condition: 0,
        game_count: 1, started_at: "2026-12-17 10:00:00", ended_at: "2026-12-17 10:10:00",
        games: [
          {
            id: 9, beatmap_id: 75, beatmap_md5: "d".repeat(32),
            beatmap_name: "Artist - Song [Insane]", mode: 0, mods: 8,
            freemods: false, played_at: "2026-12-17 10:05:00",
            scores: [
              {
                user_id: 3, username: "HistoryPlayer", country: "TH", slot: 0,
                team: 0, mods: 8, score: 900000, max_combo: 500,
                count_300: 300, count_100: 5, count_50: 0, count_miss: 1,
                passed: true,
              },
            ],
          },
        ],
      };
    }
    if (url === "/api/auth/me") {
      return { user: { id: 2, username: "ThaiOne", country: "TH", bio: "", privileges: 1, role: "player" } };
    }
    return undefined;
  });
  await until(() => (doc.body.textContent ?? "").includes("Match History"));
  await until(() => (doc.body.textContent ?? "").includes("History Room"));
  const button = [...doc.querySelectorAll("button")].find((b) =>
    (b.textContent ?? "").includes("History Room"),
  );
  assert.ok(button);
  button.click();
  await until(() => (doc.body.textContent ?? "").includes("HistoryPlayer"));
  const text = doc.body.textContent ?? "";
  assert.match(text, /Artist - Song \[Insane\]/);
  assert.match(text, /900,000/);
  assert.doesNotMatch(text, /example\.com/);
});

test("multiplayer view loads more paginated match games without duplicates", async (t) => {
  const seenUrls: string[] = [];
  const { doc } = app(t, "view=multiplayer", (url) => {
    seenUrls.push(url);
    if (url === "/api/multiplayer") return [];
    if (url.startsWith("/api/matches?")) {
      return [
        {
          id: 9, name: "Long Room", mode: 0, team_type: 0, win_condition: 0,
          game_count: 2, started_at: "2026-12-31 10:00:00", ended_at: "2026-12-31 11:00:00",
        },
      ];
    }
    if (url === "/api/matches/9") {
      return {
        id: 9, name: "Long Room", mode: 0, team_type: 0, win_condition: 0,
        game_count: 2, started_at: "2026-12-31 10:00:00", ended_at: "2026-12-31 11:00:00",
        limit: 50, has_more: true, next_after_game_id: 101,
        games: [
          {
            id: 101, beatmap_id: 1, beatmap_md5: "a".repeat(32),
            beatmap_name: "Artist - First [Hard]", mode: 0, mods: 0,
            freemods: false, played_at: "2026-12-31 10:05:00", scores: [],
          },
        ],
      };
    }
    if (url === "/api/matches/9?limit=50&after_game_id=101") {
      return {
        id: 9, name: "Long Room", mode: 0, team_type: 0, win_condition: 0,
        game_count: 2, started_at: "2026-12-31 10:00:00", ended_at: "2026-12-31 11:00:00",
        limit: 50, has_more: false, next_after_game_id: null,
        games: [
          {
            id: 101, beatmap_id: 1, beatmap_md5: "a".repeat(32),
            beatmap_name: "Artist - First [Hard]", mode: 0, mods: 0,
            freemods: false, played_at: "2026-12-31 10:05:00", scores: [],
          },
          {
            id: 102, beatmap_id: 2, beatmap_md5: "b".repeat(32),
            beatmap_name: "Artist - Second [Insane]", mode: 0, mods: 8,
            freemods: false, played_at: "2026-12-31 10:10:00", scores: [],
          },
        ],
      };
    }
    if (url === "/api/auth/me") {
      return { user: { id: 2, username: "ThaiOne", country: "TH", bio: "", privileges: 1, role: "player" } };
    }
    return undefined;
  });
  await until(() => (doc.body.textContent ?? "").includes("Long Room"));
  const roomBtn = [...doc.querySelectorAll("button")].find((b) =>
    (b.textContent ?? "").includes("Long Room"),
  );
  assert.ok(roomBtn);
  roomBtn.click();
  await until(() => (doc.body.textContent ?? "").includes("Load more games"));
  const loadMoreBtn = [...doc.querySelectorAll("button")].find((b) =>
    (b.textContent ?? "").includes("Load more games"),
  );
  assert.ok(loadMoreBtn);
  loadMoreBtn.click();
  await until(() => (doc.body.textContent ?? "").includes("Artist - Second [Insane]"));
  assert.ok(seenUrls.includes("/api/matches/9?limit=50&after_game_id=101"));
  assert.equal(doc.querySelectorAll(".mp-history-game").length, 2, "duplicate game id must be filtered");
  assert.ok(!(doc.body.textContent ?? "").includes("Load more games"));
});

test("admin panel shows restrict controls, badge and audit log", async (t) => {
  const { doc } = app(t, "", (url) => {
    if (url === "/api/auth/me") {
      return { user: { id: 2, username: "OwnerOne", country: "TH", bio: "", privileges: 64, role: "owner" } };
    }
    if (url === "/api/admin/users") {
      return [
        { id: 2, username: "OwnerOne", country: "TH", privileges: 64, role: "owner", restricted: false },
        { id: 3, username: "BadActor", country: "TH", privileges: 1, role: "player", restricted: true },
        { id: 4, username: "NormalOne", country: "JP", privileges: 1, role: "player", restricted: false },
      ];
    }
    if (url.startsWith("/api/admin/audit")) {
      return [
        {
          id: 1, actor_id: 2, actor_username: "OwnerOne", action: "restrict_user",
          target_type: "user", target_id: "3", details: "qa",
          created_at: "2026-12-17 11:00:00",
        },
      ];
    }
    return undefined;
  });
  await until(() => (doc.body.textContent ?? "").includes("Audit Log"));
  await until(() => (doc.body.textContent ?? "").includes("restrict_user"));
  const text = doc.body.textContent ?? "";
  assert.match(text, /BadActor/);
  assert.match(text, /Restricted/);
  assert.match(text, /Unrestrict/);
  // Exactly one Restrict button (NormalOne); owner/self hidden.
  const restrictButtons = [...doc.querySelectorAll("button")].filter(
    (b) => b.textContent === "Restrict",
  );
  assert.equal(restrictButtons.length, 1);
});
