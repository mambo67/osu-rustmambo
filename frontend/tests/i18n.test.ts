import assert from "node:assert/strict";
import test from "node:test";
import { messages, t } from "../src/i18n.ts";

test("English interface labels are populated and available without a language setting", () => {
  assert.ok(Object.keys(messages).length >= 100);
  for (const [key, label] of Object.entries(messages)) {
    assert.ok(label.trim(), key);
    assert.doesNotMatch(label, /[\u0E00-\u0E7F]/, key);
  }
  assert.equal(t("globalLeaderboard"), "Global Leaderboard");
  assert.equal(t("beatmaps"), "Beatmaps");
});
