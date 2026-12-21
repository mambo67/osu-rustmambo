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
  resolveRulesetTab,
  RULESET_TABS,
  UNKNOWN_MOD_LABEL,
} from "../src/utils.ts";

test("leaderboard displays -- accuracy and Unranked for users with zero eligible scores", () => {
  assert.equal(hasRankedActivity(0, 0), false);
  assert.equal(hasRankedActivity(23144, 3.57), true);
  assert.equal(hasRankedActivity(0, 0, 2, true), true);
  assert.equal(hasRankedActivity(999, 500, 1, false), false);
  assert.equal(formatLeaderboardRank(null, 0, 0), "Unranked");
  assert.equal(formatLeaderboardRank(2, 0, 0), "Unranked");
  assert.equal(formatLeaderboardRank(2, 0, 0, true), "#2");
  assert.equal(formatLeaderboardRank(1, 23144, 3.57), "#1");
  assert.equal(formatEligibleAccuracy(100, 0, 0), "--");
  assert.equal(formatEligibleAccuracy(83.33, 0, 0, 2, true), "83.33%");
  assert.equal(formatEligibleAccuracy(100, 23144, 3.57), "100.00%");
});

test("mode tabs clearly mark non-simulated modes as Beta", () => {
  for (const modeId of [0, 3]) {
    const m = MODES.find((item) => item.id === modeId);
    assert.equal(m?.experimental, false);
  }
  for (const modeId of [1, 2]) {
    const m = MODES.find((item) => item.id === modeId);
    assert.equal(m?.experimental, true);
  }
});

test("formats every known osu!stable mod bit individually", () => {
  const cases: Array<[number, string]> = [
    [1 << 0, "+NF"],
    [1 << 1, "+EZ"],
    [1 << 2, "+TD"],
    [1 << 3, "+HD"],
    [1 << 4, "+HR"],
    [1 << 5, "+SD"],
    [1 << 6, "+DT"],
    [1 << 7, "+RX"],
    [1 << 8, "+HT"],
    [1 << 9, "+NC"],
    [1 << 10, "+FL"],
    [1 << 11, "+AT"],
    [1 << 12, "+SO"],
    [1 << 13, "+AP"],
    [1 << 14, "+PF"],
    [1 << 15, "+4K"],
    [1 << 16, "+5K"],
    [1 << 17, "+6K"],
    [1 << 18, "+7K"],
    [1 << 19, "+8K"],
    [1 << 20, "+FI"],
    [1 << 21, "+RD"],
    [1 << 22, "+CN"],
    [1 << 23, "+TG"],
    [1 << 24, "+9K"],
    [1 << 25, "+CO"],
    [1 << 26, "+1K"],
    [1 << 27, "+3K"],
    [1 << 28, "+2K"],
    [1 << 29, "+V2"],
    [1 << 30, "+MR"],
  ];

  for (const [mods, expected] of cases) {
    assert.equal(formatMods(mods), expected, `mod bit ${mods}`);
  }
});

test("decodes mod combinations, Nightcore replacement, and mania key modes", () => {
  assert.equal(formatMods(0), "NM");
  assert.equal(formatMods(1 << 3 | (1 << 4)), "+HDHR");
  assert.equal(formatMods((1 << 3) | (1 << 4) | (1 << 6)), "+HDHRDT");
  assert.equal(formatMods((1 << 9) | (1 << 6)), "+NC");
  assert.equal(formatMods((1 << 9) | (1 << 3)), "+HDNC");
  assert.equal(formatMods((1 << 15) | (1 << 3)), "+HD4K");
  assert.equal(formatMods((1 << 19) | (1 << 14) | (1 << 29)), "+PF8KV2");
  assert.equal(formatMods((1 << 20) | (1 << 21) | (1 << 22)), "+FIRDCN");
  assert.equal(formatMods((1 << 23) | (1 << 25) | (1 << 30)), "+TGCOMR");
});

test("never reports NM for unsupported bits and marks them explicitly", () => {
  assert.equal(formatMods(0x80000000), `+${UNKNOWN_MOD_LABEL}`);
  assert.equal(
    formatMods((1 << 3) | 0x80000000),
    `+HD${UNKNOWN_MOD_LABEL}`,
  );
  // Signed 32-bit values arriving from the API are interpreted as unsigned.
  assert.equal(formatMods(-2147483648), `+${UNKNOWN_MOD_LABEL}`);
  assert.equal(formatMods(Number.NaN), "NM");
});

test("formats osu!stable mod bitmasks and verification tiers accurately", () => {
  assert.equal(formatMods(0), "NM");
  assert.equal(formatMods(8 | 16), "+HDHR");
  assert.equal(formatMods(128), "+RX");
  assert.equal(getVerificationMeta("simulated_verified").tone, "verified");
  assert.equal(getVerificationMeta("cursor_simulated").tone, "cursor");
  assert.match(getVerificationMeta("cursor_simulated").title, /RX leaderboard/);
  assert.doesNotMatch(getVerificationMeta("cursor_simulated").title, /unranked/i);
  assert.equal(getVerificationMeta("structural_only").tone, "structural");
  assert.match(getVerificationMeta("structural_only").title, /Beta/);
  assert.match(getVerificationMeta("structural_only").title, /simulated_verified/);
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

test("RULESET_TABS exposes standalone osu!standard (RX) tab without breaking MODES", () => {
  const rxTab = resolveRulesetTab(0, true);
  assert.equal(rxTab.key, "std-rx");
  assert.equal(rxTab.mode, 0);
  assert.equal(rxTab.rx, true);
  assert.equal(rxTab.isRelax, true);
  assert.equal(rxTab.label, "osu!standard (RX)");
  assert.equal(resolveRulesetTab(0, false).key, "std");
  assert.equal(resolveRulesetTab(1, true).key, "taiko");
  assert.equal(RULESET_TABS.length, 5);
});

import { beatmapCoverUrl, beatmapPreviewUrl, beatmapStatusClass, countryFlag, starRatingClass } from "../src/utils.ts";

test("computes osu! beatmap cover URLs, status classes, and star-rating spectrum tiers", () => {
  assert.equal(
    beatmapCoverUrl(12345, "card"),
    "https://assets.ppy.sh/beatmaps/12345/covers/card.jpg",
  );
  assert.equal(
    beatmapCoverUrl(12345, "cover"),
    "https://assets.ppy.sh/beatmaps/12345/covers/cover.jpg",
  );
  assert.equal(beatmapCoverUrl(0), null);
  assert.equal(beatmapCoverUrl(-1), null);

  assert.equal(beatmapStatusClass(2), "status-ranked");
  assert.equal(beatmapStatusClass(3), "status-approved");
  assert.equal(beatmapStatusClass(4), "status-qualified");
  assert.equal(beatmapStatusClass(5), "status-loved");
  assert.equal(beatmapStatusClass(0), "status-pending");

  assert.equal(starRatingClass(1.5), "star-easy");
  assert.equal(starRatingClass(2.3), "star-normal");
  assert.equal(starRatingClass(3.4), "star-hard");
  assert.equal(starRatingClass(4.8), "star-insane");
  assert.equal(starRatingClass(5.9), "star-expert");
  assert.equal(starRatingClass(7.2), "star-expert-plus");
  assert.equal(starRatingClass(9.1), "star-ultra");
});

test("preview URL, list cover and country flags validate their inputs", () => {
  assert.equal(beatmapPreviewUrl(12345), "https://b.ppy.sh/preview/12345.mp3");
  assert.equal(beatmapPreviewUrl(0), null);
  assert.equal(beatmapPreviewUrl(-3), null);
  assert.equal(beatmapPreviewUrl(1.5), null);
  assert.equal(beatmapPreviewUrl(Number.NaN), null);
  assert.equal(
    beatmapCoverUrl(12345, "list"),
    "https://assets.ppy.sh/beatmaps/12345/covers/list.jpg",
  );
  assert.equal(beatmapCoverUrl(1.5), null);

  assert.equal(countryFlag("TH"), "\u{1F1F9}\u{1F1ED}");
  assert.equal(countryFlag("jp"), "\u{1F1EF}\u{1F1F5}");
  assert.equal(countryFlag("XX"), null);
  assert.equal(countryFlag(""), null);
  assert.equal(countryFlag("T1"), null);
  assert.equal(countryFlag("THA"), null);
  assert.equal(countryFlag(null), null);
  assert.equal(countryFlag(undefined), null);
});
