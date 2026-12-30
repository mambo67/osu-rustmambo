import assert from "node:assert/strict";
import test from "node:test";
import * as api from "../src/api.ts";

test("the 0.4.16 client entry point retains its runtime exports", () => {
  const expected = [
    "ApiRequestError",
    "avatarError",
    "bannerError",
    "changeAvatar",
    "changeBanner",
    "changePassword",
    "createClan",
    "dashboardViewFromResults",
    "deleteClan",
    "describeApiFailure",
    "fetchApiJson",
    "fetchAuditLog",
    "fetchClanDetail",
    "fetchClans",
    "fetchDashboardJson",
    "fetchFriends",
    "fetchMatch",
    "fetchMatches",
    "fetchMultiplayerRooms",
    "fetchScoreDetail",
    "fetchUserProfile",
    "isAbortError",
    "joinClan",
    "leaveClan",
    "loadBeatmap",
    "loadDashboardResults",
    "readResponseJson",
    "restrictUser",
    "searchBeatmaps",
    "searchPlayers",
    "setFriend",
    "setLiveAnnouncement",
    "updateProfile",
  ];
  assert.deepEqual(Object.keys(api).sort(), expected);
});

test("dashboard request paths keep RX isolation, country encoding and limits", async () => {
  for (const mode of [0, 1, 2, 3]) {
    const paths: string[] = [];
    await api.loadDashboardResults(mode, {
      country: "U S",
      rx: true,
      fetcher: async (url) => {
        paths.push(String(url));
        return Response.json([]);
      },
    });
    const rx = mode === 0 ? "&rx=1" : "";
    assert.deepEqual(paths.sort(), [
      "/api/health",
      "/api/leaderboard?mode=" + mode + "&limit=50" + rx + "&country=U%20S",
      "/api/online",
      "/api/scores/recent?limit=5" + rx,
      "/api/stats",
    ]);
  }
});

test("avatar and banner keep raw request bodies and distinct size limits", async () => {
  const file = new File(["x"], "test.png", { type: "image/png" });
  const large = { size: 3 * 1024 * 1024, type: file.type };
  assert.equal(api.avatarError(large), "Maximum size is 2 MiB.");
  assert.equal(api.bannerError(large), null);
  for (const [path, upload] of [["avatar", api.changeAvatar], ["banner", api.changeBanner]] as const) {
    for (const body of [file, null]) {
      const result = await upload("test", body, async (url, init) => {
        assert.equal(url, "/api/users/me/" + path);
        assert.equal(init?.method, body ? "POST" : "DELETE");
        assert.equal(init?.body, body);
        const headers = new Headers(init?.headers);
        assert.equal(headers.get("Authorization"), "Bearer test");
        assert.equal(headers.get("Content-Type"), null);
        return Response.json({ ok: true });
      });
      assert.deepEqual(result, { ok: true, data: { ok: true } });
    }
  }
});
