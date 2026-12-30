import assert from "node:assert/strict";
import test from "node:test";

import {
  dashboardViewFromResults,
  fetchApiJson,
  loadDashboardResults,
  type Fetcher,
} from "../src/api.ts";

function jsonResponse(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function htmlResponse(status = 200): Response {
  return new Response(
    '<!doctype html><html><body><div id="root"></div></body></html>',
    {
      status,
      headers: { "content-type": "text/html" },
    },
  );
}

type RouteHandler = () => Response | Promise<Response>;

function routedFetcher(routes: Record<string, RouteHandler>): Fetcher {
  return async (input) => {
    const url = String(input);
    for (const [fragment, handler] of Object.entries(routes)) {
      if (url.includes(fragment)) return handler();
    }
    return jsonResponse({ error: "not found" }, 404);
  };
}

const health = { status: "ok", server_name: "Test", domain: "localhost", port: 8080 };
const stats = {
  server_name: "Test",
  online_users: 2,
  registered_users: 10,
  total_scores: 100,
  total_beatmaps: 5,
  registration_enabled: true,
};
const leaderboard = [
  {
    rank: 1,
    user_id: 2,
    username: "Tester",
    country: "TH",
    role: "owner",
    pp: 10,
    accuracy: 99,
    playcount: 3,
    ranked_score: 1000,
    total_score: 2000,
  },
];
const recent = [
  {
    id: 1,
    user_id: 2,
    username: "Tester",
    country: "TH",
    beatmap_md5: "abc",
    beatmap_title: "Map",
    beatmap_version: "Insane",
    mode: 0,
    score: 1000,
    max_combo: 50,
    mods: 0,
    grade: "X",
    accuracy: 100,
    pp: 10,
    verification_status: "simulated_verified",
    ranking_eligible: true,
    has_replay: false,
    created_at: "2026-01-01 00:00:00",
  },
];

function happyRoutes(): Record<string, RouteHandler> {
  return {
    "/api/health": () => jsonResponse(health),
    "/api/stats": () => jsonResponse(stats),
    "/api/leaderboard": () => jsonResponse(leaderboard),
    "/api/online": () => jsonResponse([]),
    "/api/scores/recent": () => jsonResponse(recent),
  };
}

test("recent scores returning 404 stay optional and never hide valid dashboard data", async () => {
  const routes = happyRoutes();
  routes["/api/scores/recent"] = () => jsonResponse({ error: "not found" }, 404);

  const results = await loadDashboardResults(0, {
    baseUrl: "http://test.local",
    fetcher: routedFetcher(routes),
  });
  const view = dashboardViewFromResults(results);

  assert.equal(results.recentScores.ok, false);
  if (!results.recentScores.ok) {
    assert.equal(results.recentScores.error.kind, "http");
    assert.equal(results.recentScores.error.status, 404);
  }
  assert.equal(view.serverOnline, true);
  assert.equal(view.stats?.registered_users, 10);
  assert.equal(view.leaderboard.length, 1);
  assert.equal(view.recentActivity.length, 0);
  assert.equal(view.recentUnavailable, true);
  assert.equal(view.boardError, null);
  assert.ok(view.warnings.some((warning) => warning.includes("Recent scores")));
});

test("recent scores returning an HTML SPA fallback is rejected, not parsed as JSON", async () => {
  const routes = happyRoutes();
  routes["/api/scores/recent"] = () => htmlResponse(200);

  const results = await loadDashboardResults(0, {
    baseUrl: "http://test.local",
    fetcher: routedFetcher(routes),
  });
  const view = dashboardViewFromResults(results);

  assert.equal(results.recentScores.ok, false);
  if (!results.recentScores.ok) {
    assert.equal(results.recentScores.error.kind, "unexpected-html");
  }
  assert.equal(view.serverOnline, true);
  assert.equal(view.stats?.registered_users, 10);
  assert.equal(view.leaderboard.length, 1);
  assert.equal(view.recentUnavailable, true);
  assert.equal(view.boardError, null);
});

test("stats succeed while leaderboard fails: partial data is shown with a board error", async () => {
  const routes = happyRoutes();
  routes["/api/leaderboard"] = () =>
    jsonResponse({ error: "database unavailable" }, 500);

  const results = await loadDashboardResults(1, {
    baseUrl: "http://test.local",
    fetcher: routedFetcher(routes),
  });
  const view = dashboardViewFromResults(results);

  assert.equal(view.serverOnline, true);
  assert.equal(view.stats?.registered_users, 10);
  assert.deepEqual(view.leaderboard, []);
  assert.equal(view.recentActivity.length, 1);
  assert.match(view.boardError ?? "", /Leaderboard unavailable/);
  assert.equal(view.recentUnavailable, false);
});

test("health succeeds while optional APIs fail: server remains Online", async () => {
  const routes = happyRoutes();
  routes["/api/stats"] = () => jsonResponse({ error: "boom" }, 500);
  routes["/api/online"] = () => jsonResponse({ error: "boom" }, 500);
  routes["/api/scores/recent"] = () => jsonResponse({ error: "missing" }, 404);

  const results = await loadDashboardResults(0, {
    baseUrl: "http://test.local",
    fetcher: routedFetcher(routes),
  });
  const view = dashboardViewFromResults(results);

  assert.equal(view.serverOnline, true);
  assert.equal(view.stats, null);
  assert.equal(view.leaderboard.length, 1);
  assert.deepEqual(view.online, []);
  assert.equal(view.warnings.length, 3);
  assert.ok(view.warnings.some((warning) => warning.includes("statistics")));
  assert.ok(view.warnings.some((warning) => warning.includes("Online player list")));
  assert.ok(view.warnings.some((warning) => warning.includes("Recent scores")));
});

test("health failure marks only the server status offline when other APIs work", async () => {
  const routes = happyRoutes();
  routes["/api/health"] = () => jsonResponse({ error: "down" }, 503);

  const results = await loadDashboardResults(0, {
    baseUrl: "http://test.local",
    fetcher: routedFetcher(routes),
  });
  const view = dashboardViewFromResults(results);

  assert.equal(view.serverOnline, false);
  assert.equal(view.stats?.registered_users, 10);
  assert.equal(view.leaderboard.length, 1);
  assert.ok(view.warnings.some((warning) => warning.includes("Health check failed")));
});

test("complete API network failure reports Offline with no false successes", async () => {
  const fetcher: Fetcher = async () => {
    throw new TypeError("fetch failed");
  };

  const results = await loadDashboardResults(0, {
    baseUrl: "http://test.local",
    fetcher,
  });
  const view = dashboardViewFromResults(results);

  assert.equal(view.serverOnline, false);
  assert.equal(view.stats, null);
  assert.deepEqual(view.leaderboard, []);
  assert.deepEqual(view.online, []);
  assert.deepEqual(view.recentActivity, []);
  assert.equal(view.recentUnavailable, true);
  assert.match(view.boardError ?? "", /Leaderboard unavailable/);
  assert.equal(view.warnings.length, 4);
});

test("fetchApiJson rejects a 200 HTML response and keeps HTTP errors structured", async () => {
  const html = await fetchApiJson("http://test.local/api/scores/recent", {
    fetcher: async () => htmlResponse(200),
  });
  assert.equal(html.ok, false);
  if (!html.ok) assert.equal(html.error.kind, "unexpected-html");

  const missing = await fetchApiJson("http://test.local/api/scores/recent", {
    fetcher: async () => jsonResponse({ error: "route not found" }, 404),
  });
  assert.equal(missing.ok, false);
  if (!missing.ok) {
    assert.equal(missing.error.kind, "http");
    assert.equal(missing.error.status, 404);
    assert.equal(missing.error.message, "route not found");
  }
});

test("loadDashboardResults requests rx=1 leaderboard and recent scores when rx is enabled", async () => {
  const seenUrls: string[] = [];
  const routes = happyRoutes();
  const baseFetcher = routedFetcher(routes);
  const fetcher: Fetcher = async (input, init) => {
    seenUrls.push(String(input));
    return baseFetcher(input, init);
  };

  await loadDashboardResults(0, {
    baseUrl: "http://test.local",
    fetcher,
    rx: true,
  });

  assert.ok(seenUrls.includes("http://test.local/api/leaderboard?mode=0&limit=50&rx=1"));
  assert.ok(seenUrls.includes("http://test.local/api/scores/recent?limit=5&rx=1"));
});

test("dashboard timeout cancels a stalled body but keeps healthy endpoints", async () => {
  const results = await loadDashboardResults(0, {
    timeoutMs: 30,
    fetcher: async (url, init) => {
      if (url !== "/api/stats") return jsonResponse([]);
      return new Response(new ReadableStream({
        start(stream) {
          init!.signal!.addEventListener("abort", () => stream.error(init!.signal!.reason));
        },
      }));
    },
  });
  assert.equal(results.stats.ok, false);
  assert.equal(results.stats.error.kind, "timeout");
  assert.equal(results.leaderboard.ok, true);
  assert.match(dashboardViewFromResults(results).warnings.join(" "), /timed out/);
});

test("cancelling a dashboard refresh stops every in-flight fetch", async () => {
  const controller = new AbortController();
  let cancelled = 0;
  const pending = loadDashboardResults(0, {
    signal: controller.signal,
    fetcher: (_, init) => new Promise((_, reject) => {
      init!.signal!.addEventListener("abort", () => {
        cancelled++;
        reject(init!.signal!.reason);
      });
    }),
  });
  controller.abort();
  const results = await pending;
  assert.equal(cancelled, 5);
  for (const result of Object.values(results)) {
    assert.equal(result.ok, false);
    assert.equal(result.error.kind, "aborted");
  }
});

test("already cancelled requests respect the RequestInit signal", async () => {
  const result = await fetchApiJson("data:application/json,{}", {
    init: { signal: AbortSignal.abort() },
  });
  assert.equal(result.ok, false);
  assert.equal(result.error.kind, "aborted");
});
