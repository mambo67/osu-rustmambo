import assert from "node:assert/strict";
import test from "node:test";

import {
  buildDevserverCommand,
  formatEligibleAccuracy,
  formatLeaderboardRank,
  formatMods,
  getVerificationMeta,
  hasRankedActivity,
  MODES,
} from "../src/utils.ts";

test("leaderboard displays -- accuracy and Unranked for users with zero eligible scores", () => {
  assert.equal(hasRankedActivity(0, 0), false);
  assert.equal(hasRankedActivity(23144, 3.57), true);
  assert.equal(formatLeaderboardRank(2, 0, 0), "Unranked");
  assert.equal(formatLeaderboardRank(1, 23144, 3.57), "#1");
  assert.equal(formatEligibleAccuracy(100, 0, 0), "--");
  assert.equal(formatEligibleAccuracy(100, 23144, 3.57), "100.00%");
});

test("mode tabs clearly mark non-standard modes as Beta/Experimental", () => {
  const std = MODES.find((m) => m.id === 0);
  assert.equal(std?.experimental, false);
  for (const modeId of [1, 2, 3]) {
    const m = MODES.find((item) => item.id === modeId);
    assert.equal(m?.experimental, true);
  }
});

test("formats osu!stable mod bitmasks and verification tiers accurately", () => {
  assert.equal(formatMods(0), "NM");
  assert.equal(formatMods(8 | 16), "+HDHR");
  assert.equal(formatMods(128), "+RX");
  assert.equal(getVerificationMeta("simulated_verified").tone, "verified");
  assert.equal(getVerificationMeta("cursor_simulated").tone, "cursor");
  assert.equal(getVerificationMeta("structural_only").tone, "structural");
  assert.equal(getVerificationMeta("unverified").tone, "unverified");
});

test("builds -devserver command cleanly for domain or host fallback", () => {
  assert.equal(
    buildDevserverCommand("osu.example.com", "localhost:5173"),
    "osu!.exe -devserver osu.example.com",
  );
  assert.equal(
    buildDevserverCommand("localhost", "127.0.0.1:8080"),
    "osu!.exe -devserver 127.0.0.1:8080",
  );
});
