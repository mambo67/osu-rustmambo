import assert from "node:assert/strict";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { build } from "vite";

// DOM tests for the Multiplayer live rooms view + privacy.
const bundle = await build({ logLevel: "silent", build: { write: false } });
const code = bundle.output.find((asset) => asset.type === "chunk" && asset.isEntry).code;
const md5 = "c".repeat(32);

function slot(n: number, user: number | null, name: string | null, team: number, status: number) {
  return {
    slot: n, status, team, user_id: user, username: name,
    country: user ? "TH" : null, mods: n === 1 ? 8 : 0,
  };
}
const room = {
  id: 1, name: "QA Room", in_progress: true, has_password: true,
  mode: 0, mods: 64, win_condition: 3, team_type: 2, freemods: true,
  beatmap_id: 990004, beatmap_name: "Aurora - Blue Sky [Insane]",
  beatmap_md5: md5, host_id: 2, host_username: "ThaiOne",
  player_count: 2, open_slots: 13,
  slots: [
    slot(0, 2, "ThaiOne", 2, 32),
    slot(1, 3, "OtherOne", 1, 32),
    slot(2, null, null, 0, 2),
    ...Array.from({ length: 13 }, (_, i) => slot(i + 3, null, null, 0, 1)),
  ],
};

async function until(check: () => boolean) {
  for (let i = 0; i < 300; i++) {
    if (check()) return;
    await delay(10);
  }
  assert.fail("Expected UI update did not arrive");
}

function app(t: test.TestContext, route: string, rooms: unknown[]) {
  const { window } = new JSDOM('<div id="root"></div>', {
    url: "https://mock.invalid/?" + route,
    runScripts: "outside-only",
  });
  t.after(() => window.close());
  const doc = window.document;
  window.Headers = Headers;
  window.localStorage.setItem("osu_aio_token", "mock-token");
  window.fetch = async (url: string) => {
    if (url === "/api/multiplayer") return Response.json(rooms);
    if (url.startsWith("/api/users/me/friends")) return Response.json([]);
    if (url === "/api/auth/me") {
      return Response.json({
        user: { id: 2, username: "ThaiOne", country: "TH", bio: "", privileges: 1, role: "player" },
      });
    }
    if (url.startsWith("/api/leaderboard")) return Response.json([]);
    if (url.startsWith("/api/scores/recent")) return Response.json([]);
    if (url === "/api/beatmaps") return Response.json([]);
    return Response.json(url.endsWith("stats") ? {} : []);
  };
  window.eval(code);
  return { doc, window };
}

test("multiplayer view shows live room, lock, teams and players", async (t) => {
  const { doc } = app(t, "view=multiplayer", [room]);
  await until(() => (doc.body.textContent ?? "").includes("QA Room"));
  const text = doc.body.textContent ?? "";
  assert.match(text, /🔒/);
  assert.match(text, /In Progress/);
  assert.match(text, /Aurora - Blue Sky \[Insane\]/);
  assert.match(text, /Score V2/);
  assert.match(text, /Team Vs/);
  assert.match(text, /Freemods/);
  assert.match(text, /2\/16 players/);
  assert.match(text, /13 open slot/);
  assert.match(text, /ThaiOne/);
  assert.match(text, /OtherOne/);
  assert.match(text, /Red/);
  assert.match(text, /Blue/);
  assert.match(text, /Playing/);
  assert.doesNotMatch(text, /example\.org|password_hash|secretpw/);
});

test("multiplayer empty state explains how to create a room", async (t) => {
  const { doc } = app(t, "view=multiplayer", []);
  await until(() =>
    (doc.body.textContent ?? "").includes("No multiplayer rooms are open"),
  );
  assert.match(doc.body.textContent ?? "", /Play/);
  assert.match(doc.body.textContent ?? "", /create a room/);
});
