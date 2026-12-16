import assert from "node:assert/strict";
import http from "node:http";
import type { AddressInfo } from "node:net";
import test from "node:test";

import {
  dashboardViewFromResults,
  fetchApiJson,
  loadDashboardResults,
} from "../../src/api.ts";
import type {
  HealthResponse,
  LeaderboardRow,
  RecentScoreActivity,
  UserProfile,
} from "../../src/types.ts";
import { assertNoForbiddenKeys } from "../privacy-assert.ts";

const sandboxBase = process.env.SANDBOX_API_BASE ?? "http://127.0.0.1:18080";
const requireSandbox = process.env.REQUIRE_SANDBOX === "1";

async function apiReachable(baseUrl: string): Promise<boolean> {
  const health = await fetchApiJson<HealthResponse>(`${baseUrl}/api/health`, {
    init: { signal: AbortSignal.timeout(3000) },
  });
  return health.ok;
}

interface LegacyFixture {
  baseUrl: string;
  close: () => Promise<void>;
}

/**
 * A tiny old-backend fixture. It deliberately returns an HTML SPA fallback for
 * `/api/scores/recent`, reproducing the production compatibility problem
 * without connecting to production.
 */
async function startLegacyFixture(): Promise<LegacyFixture> {
  const server = http.createServer((req, res) => {
    const path = new URL(req.url ?? "/", "http://127.0.0.1").pathname;
    const json = (status: number, body: unknown) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    };

    switch (path) {
      case "/api/health":
        json(200, {
          status: "ok",
          server_name: "legacy fixture",
          domain: "localhost",
          port: 0,
        });
        break;
      case "/api/stats":
        json(200, {
          server_name: "legacy fixture",
          online_users: 0,
          registered_users: 1,
          total_scores: 0,
          total_beatmaps: 0,
          registration_enabled: true,
        });
        break;
      case "/api/leaderboard":
      case "/api/online":
        json(200, []);
        break;
      case "/api/scores/recent":
        res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
        res.end("<!doctype html><html><body><div id=\"root\"></div></body></html>");
        break;
      default:
        json(404, { error: "not found" });
        break;
    }
  });

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address() as AddressInfo;

  return {
    baseUrl: `http://127.0.0.1:${address.port}`,
    close: () =>
      new Promise<void>((resolve, reject) => {
        server.close((error) => (error ? reject(error) : resolve()));
      }),
  };
}

test("legacy backend compatibility: dashboard survives missing recent-scores route", async () => {
  const fixture = await startLegacyFixture();
  try {
    const results = await loadDashboardResults(0, { baseUrl: fixture.baseUrl });
    const view = dashboardViewFromResults(results);

    assert.equal(view.serverOnline, true, "health must keep the server Online");
    assert.equal(results.stats.ok, true, "stats must load on the legacy backend");
    assert.equal(results.leaderboard.ok, true, "leaderboard must load on the legacy backend");
    assert.equal(view.boardError, null);
    assert.ok(view.stats);
    assert.equal(results.recentScores.ok, false, "HTML must never be parsed as score JSON");
    if (!results.recentScores.ok) {
      assert.equal(results.recentScores.error.kind, "unexpected-html");
    }
    assert.equal(view.recentUnavailable, true);
    assert.deepEqual(view.recentActivity, []);
    assert.ok(
      view.warnings.some((warning) => warning.includes("Recent scores")),
      "missing recent scores must produce a partial-data warning",
    );
  } finally {
    await fixture.close();
  }
});

test("temporary sandbox backend: dashboard, profiles, 404 fallback, and privacy contract", async (t) => {
  if (!(await apiReachable(sandboxBase))) {
    if (requireSandbox) {
      assert.fail(`sandbox API is required but not reachable at ${sandboxBase}`);
    }
    t.skip(`sandbox API not reachable at ${sandboxBase}`);
    return;
  }

  const stamp = String(Date.now() % 100000000);
  const username = `Qa${stamp}`;
  const registration = await fetch(`${sandboxBase}/api/auth/register`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      username,
      email: `${username.toLowerCase()}@example.com`,
      password: "AuditPassword!123",
      country: "TH",
    }),
  });
  assert.equal(registration.status, 201);
  const registered = (await registration.json()) as {
    token?: string;
    user: { id: number; role?: string };
  };
  const userId = registered.user.id;
  assert.ok(userId > 0);
  assert.ok(registered.token, "registration must return a web session token");

  const results = await loadDashboardResults(0, { baseUrl: sandboxBase });
  const view = dashboardViewFromResults(results);

  assert.equal(view.serverOnline, true);
  assert.equal(view.stats !== null, true);
  assert.equal(view.boardError, null);
  assert.equal(view.recentUnavailable, false);
  assert.deepEqual(view.warnings, []);
  assert.ok(Array.isArray(view.leaderboard));
  assert.ok(Array.isArray(view.recentActivity));
  assert.equal(results.health.ok, true);
  if (results.health.ok) {
    assert.ok(results.health.data.commit, "health must expose the embedded commit");
  }
  assert.equal(results.stats.ok, true);
  if (results.stats.ok) {
    assert.equal(typeof results.stats.data.registered_users, "number");
    assert.ok(results.stats.data.registered_users >= 1);
    assert.equal(typeof results.stats.data.online_users, "number");
  }

  // Profile mode switching works independently for all four modes.
  for (const mode of [0, 1, 2, 3]) {
    const profile = await fetchApiJson<UserProfile>(
      `${sandboxBase}/api/users/${userId}?mode=${mode}`,
    );
    assert.equal(profile.ok, true, `profile mode ${mode} must load`);
    if (profile.ok) {
      assert.equal(profile.data.mode, mode);
      assert.equal(profile.data.user.id, userId);
      assert.equal(
        profile.data.global_rank,
        null,
        "newly registered user with no eligible scores must have null global_rank",
      );
      assert.equal(profile.data.ranking_eligible, false);
      assertNoForbiddenKeys(profile.data, `/api/users/${userId}?mode=${mode}`);
      assert.ok(
        profile.data.top_scores.every((score) => score.ranking_eligible),
        "top plays must contain only ranking-eligible scores",
      );
    }
  }

  // Updated backend serves unknown API routes as structured JSON 404.
  const missing = await fetchApiJson<{ error?: string }>(
    `${sandboxBase}/api/definitely-not-a-route`,
  );
  assert.equal(missing.ok, false);
  if (!missing.ok) {
    assert.equal(missing.error.kind, "http");
    assert.equal(missing.error.status, 404);
    assert.ok(missing.error.message.length > 0);
  }

  // Non-API unknown routes must still fall back to the SPA shell.
  const spaFallback = await fetch(`${sandboxBase}/players/2`);
  assert.equal(spaFallback.status, 200);
  assert.match(spaFallback.headers.get("content-type") ?? "", /^text\/html/);
  assert.match(await spaFallback.text(), /<div id="root"><\/div>/);

  // Public leaderboard rows must not leak private auth data and must match profile global_rank.
  const board = await fetchApiJson<LeaderboardRow[]>(
    `${sandboxBase}/api/leaderboard?mode=0&limit=10`,
  );
  assert.equal(board.ok, true);
  if (board.ok) {
    assertNoForbiddenKeys(board.data, "/api/leaderboard");
    let seenUnranked = false;
    let previousRank = 0;
    for (const row of board.data) {
      if (row.ranking_eligible) {
        assert.equal(
          seenUnranked,
          false,
          "ranked players must always precede unranked players on leaderboard",
        );
        assert.equal(typeof row.rank, "number");
        assert.ok((row.rank ?? 0) > previousRank, "ranked rows must ascend strictly");
        previousRank = row.rank as number;
      } else {
        seenUnranked = true;
        assert.equal(row.rank, null, "unranked leaderboard row must have null rank");
      }

      const rowProfile = await fetchApiJson<UserProfile>(
        `${sandboxBase}/api/users/${row.user_id}?mode=0`,
      );
      assert.equal(rowProfile.ok, true);
      if (rowProfile.ok) {
        assert.equal(
          row.rank,
          rowProfile.data.global_rank,
          `leaderboard rank must match profile global_rank for user ${row.user_id}`,
        );
      }
    }
  }

  // Public online player list (plus a populated mock payload) must not expose private fields.
  const online = await fetchApiJson<Array<Record<string, unknown>>>(
    `${sandboxBase}/api/online`,
  );
  assert.equal(online.ok, true);
  if (online.ok) {
    assert.ok(Array.isArray(online.data));
    assertNoForbiddenKeys(online.data, "/api/online");
    const mockOnlineSample =
      online.data.length > 0
        ? online.data
        : [
            {
              user_id: userId,
              username,
              country: "TH",
              role: "player",
              mode: 0,
              action: 0,
              info_text: "Mock online state",
              pp: 0,
              global_rank: 0,
            },
          ];
    assertNoForbiddenKeys(mockOnlineSample, "/api/online(populated)");
  }

  // Recent activity must expose only ranking-eligible plays, strip private keys,
  // and serve the matching public `.osr` when the score has a replay.
  const recent = await fetchApiJson<RecentScoreActivity[]>(
    `${sandboxBase}/api/scores/recent?limit=20`,
  );
  assert.equal(recent.ok, true);
  if (recent.ok) {
    assertNoForbiddenKeys(recent.data, "/api/scores/recent");
    assert.ok(
      recent.data.every((score) => score.ranking_eligible),
      "recent activity must contain only ranking-eligible scores",
    );
    const withReplay = recent.data.find((score) => score.has_replay);
    if (withReplay) {
      const replay = await fetch(`${sandboxBase}/api/replays/${withReplay.id}`);
      assert.equal(replay.status, 200);
      assert.match(
        replay.headers.get("content-type") ?? "",
        /^application\/x-osu-replay/,
      );
      const bytes = new Uint8Array(await replay.arrayBuffer());
      assert.ok(bytes.length > 0, "downloaded replay must not be empty");
      t.diagnostic(
        `replay download verified for score ${withReplay.id} (${bytes.length} bytes)`,
      );
    } else {
      t.diagnostic("snapshot has no replay-bearing recent score");
    }
  }

  // Auth/session contract used by the dashboard and staff panel.
  const token = registered.token as string;
  const me = await fetch(`${sandboxBase}/api/auth/me`, {
    headers: { Authorization: `Bearer ${token}` },
  });
  assert.equal(me.status, 200);
  const meBody = (await me.json()) as {
    user: { id: number; role: string };
  };
  assert.equal(meBody.user.id, userId);

  const invalidSession = await fetch(`${sandboxBase}/api/auth/me`, {
    headers: { Authorization: "Bearer invalid-audit-token" },
  });
  assert.equal(invalidSession.status, 401);
  const invalidBody = (await invalidSession.json()) as { error?: string };
  assert.ok(invalidBody.error, "expired sessions must get a JSON error body");

  // Login succeeds with the registered credentials and rejects a wrong password.
  const login = await fetch(`${sandboxBase}/api/auth/login`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ username, password: "AuditPassword!123" }),
  });
  assert.equal(login.status, 200);
  const loginBody = (await login.json()) as { token?: string; user?: { id?: number } };
  assert.ok(loginBody.token, "login must return a session token");
  assert.equal(loginBody.user?.id, userId);

  const badLogin = await fetch(`${sandboxBase}/api/auth/login`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ username, password: "wrong-password" }),
  });
  assert.equal(badLogin.status, 401);
  const badLoginBody = (await badLogin.json()) as { error?: string };
  assert.ok(badLoginBody.error, "failed login must return a JSON error body");

  // Logout must invalidate only that specific bearer token and preserve other sessions.
  const logout = await fetch(`${sandboxBase}/api/auth/logout`, {
    method: "POST",
    headers: { Authorization: `Bearer ${loginBody.token}` },
  });
  assert.equal(logout.status, 200);
  const loggedOutSession = await fetch(`${sandboxBase}/api/auth/me`, {
    headers: { Authorization: `Bearer ${loginBody.token}` },
  });
  assert.equal(loggedOutSession.status, 401);

  const otherSessionStillValid = await fetch(`${sandboxBase}/api/auth/me`, {
    headers: { Authorization: `Bearer ${token}` },
  });
  assert.equal(
    otherSessionStillValid.status,
    200,
    "logging out one bearer token must not invalidate another session for the same account",
  );
  const stillValidBody = (await otherSessionStillValid.json()) as {
    user?: { id?: number };
  };
  assert.equal(stillValidBody.user?.id, userId);
  t.diagnostic(
    "login success, invalid-password rejection, and targeted logout session isolation verified",
  );

  // A regular player must receive 403 from staff-only endpoints.
  const secondName = `Qb${stamp}`;
  const secondRegistration = await fetch(`${sandboxBase}/api/auth/register`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      username: secondName,
      email: `${secondName.toLowerCase()}@example.com`,
      password: "AuditPassword!123",
      country: "TH",
    }),
  });
  assert.equal(secondRegistration.status, 201);
  const second = (await secondRegistration.json()) as {
    token: string;
    user: { id: number };
  };
  const forbidden = await fetch(
    `${sandboxBase}/api/admin/users/${second.user.id}/role`,
    {
      method: "PATCH",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${second.token}`,
      },
      body: JSON.stringify({ role: "admin" }),
    },
  );
  assert.equal(forbidden.status, 403);
  const forbiddenBody = (await forbidden.json()) as { error?: string };
  assert.ok(forbiddenBody.error);

  // Standalone osu!standard (RX) endpoints remain private and consistent with RX profiles.
  const rxBoard = await fetchApiJson<LeaderboardRow[]>(
    `${sandboxBase}/api/leaderboard?mode=0&limit=10&rx=1`,
  );
  assert.equal(rxBoard.ok, true);
  if (rxBoard.ok) {
    assertNoForbiddenKeys(rxBoard.data, "/api/leaderboard?rx=1");
    for (const row of rxBoard.data) {
      assert.equal(row.ranking_eligible, true);
      assert.equal(typeof row.rank, "number");
      const rxProfile = await fetchApiJson<UserProfile>(
        `${sandboxBase}/api/users/${row.user_id}?mode=0&rx=1`,
      );
      assert.equal(rxProfile.ok, true);
      if (rxProfile.ok) {
        assertNoForbiddenKeys(rxProfile.data, "/api/users/:id?rx=1");
        assert.equal(rxProfile.data.rx, true);
        assert.equal(row.rank, rxProfile.data.global_rank);
      }
    }
  }

  const rxRecent = await fetchApiJson<RecentScoreActivity[]>(
    `${sandboxBase}/api/scores/recent?limit=20&rx=1`,
  );
  assert.equal(rxRecent.ok, true);
  if (rxRecent.ok) {
    assertNoForbiddenKeys(rxRecent.data, "/api/scores/recent?rx=1");
    assert.ok(
      rxRecent.data.every(
        (score) => score.ranking_eligible && (score.mods & 128) !== 0,
      ),
      "RX recent activity must contain only ranking-eligible RX plays",
    );
  }

  // Owners can update roles and receive an updated user payload.
  if (meBody.user.role === "owner") {
    const promoted = await fetch(
      `${sandboxBase}/api/admin/users/${second.user.id}/role`,
      {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ role: "supporter" }),
      },
    );
    assert.equal(promoted.status, 200);
    const promotedBody = (await promoted.json()) as {
      user?: { role?: string; username?: string };
      error?: string;
    };
    assert.equal(promotedBody.user?.role, "supporter");

    const reverted = await fetch(
      `${sandboxBase}/api/admin/users/${second.user.id}/role`,
      {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ role: "player" }),
      },
    );
    assert.equal(reverted.status, 200);
  }
});
