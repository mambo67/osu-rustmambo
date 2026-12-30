import assert from "node:assert/strict";
import test from "node:test";
import { parseRoute } from "../src/routing/parseRoute.ts";
import { buildUrl } from "../src/routing/buildUrl.ts";

test("route precedence, normalization and invalid query handling", () => {
  assert.deepEqual(parseRoute("?view=clans&player=3&beatmap=abc&mode=2&rx=1&country=%20th"), {
    tab: "beatmap", md5: "abc", mode: 2, rx: false, playerId: null, country: "TH",
  });
  assert.equal(parseRoute("?view=clans&player=3").tab, "profile");
  assert.equal(parseRoute("?view=connect&player=-1").tab, "connect");
  assert.deepEqual(parseRoute("?view=unknown&mode=5&country=ABC&rx=true"), {
    tab: "overview", playerId: null, mode: 0, rx: true, country: "",
  });
});

test("URL round trip preserves unrelated state and scopes search filters to the browser", () => {
  const href = "https://mock.invalid/?q=abc&offset=20&keep=1&player=2#top";
  const base = { playerId: null, country: "TH" };
  const board = buildUrl(href, { ...base, tab: "overview", mode: 0, rx: true });
  assert.equal(board.href, "https://mock.invalid/?keep=1&rx=1&country=TH#top");
  assert.equal(buildUrl(href, { ...base, tab: "beatmaps" }).search, "?q=abc&offset=20&keep=1&view=beatmaps");
  for (const mode of [0, 1, 2, 3]) {
    const profile = buildUrl(href, { ...base, tab: "profile", playerId: 5, mode, rx: true });
    assert.deepEqual(parseRoute(profile.search), {
      tab: "profile", playerId: 5, mode, rx: mode === 0, country: "",
    });
  }
});
