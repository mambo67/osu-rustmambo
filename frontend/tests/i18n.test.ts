import assert from "node:assert/strict";
import test from "node:test";
// @ts-ignore importing tsx dictionary via source check fallback
import { readFileSync } from "node:fs";
test("i18n dictionary has EN/TH keys", () => {
  const src = readFileSync(new URL("../src/i18n.tsx", import.meta.url), "utf8");
  assert.match(src, /leaderboard: "อันดับ"/);
  assert.match(src, /liveFeed: "Live Score Feed"/);
});
