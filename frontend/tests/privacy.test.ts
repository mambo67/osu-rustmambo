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
