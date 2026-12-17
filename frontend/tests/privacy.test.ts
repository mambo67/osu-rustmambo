import assert from "node:assert/strict";
import test from "node:test";

import { assertNoForbiddenKeys } from "./privacy-assert.ts";

test("recursive privacy validator accepts populated mock online-player responses and value substrings", () => {
  const mockOnlinePlayers = [
    {
      user_id: 2,
      username: "TokenMaster",
      country: "TH",
      role: "owner",
      mode: 0,
      action: 2,
      info_text: "Playing Password Email Song [Insane]",
      pp: 42,
      global_rank: 1,
      recent_status: {
        beatmap_title: "Secret Database URL Anthem",
        mods: ["HD", "DT"],
      },
    },
    {
      user_id: 3,
      username: "OnlineUnranked",
      country: "TH",
      role: "player",
      mode: 0,
      action: 0,
      info_text: "",
      pp: 0,
      global_rank: 0,
    },
  ];

  assertNoForbiddenKeys(mockOnlinePlayers, "/api/online(mock)");
});

test("recursive privacy validator rejects forbidden keys across nested objects and arrays", () => {
  const leakingCases: Array<[string, unknown]> = [
    ["email", { user: { id: 2, email: "secret@example.com" } }],
    ["password", { auth: { password: "123" } }],
    ["password_hash", { rows: [{ password_hash: "argon2..." }] }],
    ["salt", { rows: [{ meta: { salt: "abc" } }] }],
    ["token", { user: { token: "bearer-123" } }],
    ["secret", { config: { secret: "xyz" } }],
    ["database_url", { config: { database_url: "sqlite://..." } }],
    ["session_id", { online: [{ session_id: "sess-1" }] }],
    ["sessionToken", { online: [{ nested: [{ sessionToken: "abc" }] }] }],
    ["osu_token", { online: [{ osu_token: "cho-1" }] }],
  ];

  for (const [label, payload] of leakingCases) {
    assert.throws(
      () => assertNoForbiddenKeys(payload, "$"),
      /must not expose private key/,
      `expected forbidden key "${label}" to be rejected`,
    );
  }
});

test("search and map standings expose only public player and score data", () => {
  const player = { id: 2, username: "Blue", role: "player", country: "TH", pp: 10,
    global_rank: 1, ranking_eligible: true };
  const board = { beatmap: { title: "Sample", creator: "Mapper" }, mode: 0, rx: true,
    scores: [{ user_id: player.id, username: player.username, rank: 1, pp: 11, has_replay: true }] };
  assertNoForbiddenKeys([player], "/api/users/search");
  assertNoForbiddenKeys(board, "/api/beatmaps/mock");
  for (const key of ["email", "password_hash", "token", "secret"]) {
    assert.throws(() => assertNoForbiddenKeys([{ ...player, [key]: null }], "/api/users/search"));
    assert.throws(() => assertNoForbiddenKeys({
      ...board, scores: [{ ...board.scores[0], [key]: null }],
    }, "/api/beatmaps/mock"));
  }
});

test("beatmap search exposes only public map metadata and score counts", () => {
  const payload = {
    items: [{
      id: 75, set_id: 1, md5: "a".repeat(32), title: "Token of Love",
      artist: "Secret Garden", version: "Insane", creator: "MapperOne",
      mode: 0, status: 2, stars: 5.5, bpm: 180, max_combo: 1000, score_count: 2,
    }],
    total: 1, limit: 24, offset: 0,
  };
  assertNoForbiddenKeys(payload, "/api/beatmaps/search");
  for (const key of ["email", "password_hash", "token", "secret", "database_url"]) {
    assert.throws(() => assertNoForbiddenKeys(
      { ...payload, items: [{ ...payload.items[0], [key]: null }] },
      "/api/beatmaps/search",
    ));
  }
});
