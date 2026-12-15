import assert from "node:assert/strict";
import test from "node:test";

import {
  dashboardViewFromResults,
  fetchApiJson,
  loadDashboardResults,
} from "../../src/api.ts";
import type {
  HealthResponse,
  RecentScoreActivity,
  UserProfile,
} from "../../src/types.ts";

const productionBase = process.env.PROD_API_BASE ?? "http://127.0.0.1:8080";
const sandboxBase = process.env.SANDBOX_API_BASE ?? "http://127.0.0.1:18080";

async function apiReachable(baseUrl: string): Promise<boolean> {
  const health = await fetchApiJson<HealthResponse>(`${baseUrl}/api/health`);
  return health.ok;
}

test("production-compatible backend: dashboard survives missing recent-scores route", async (t) => {
  if (!(await apiReachable(productionBase))) {
    t.skip(`production API not reachable at ${productionBase}`);
    return;
  }

  const results = await loadDashboardResults(0, { baseUrl: productionBase });
  const view = dashboardViewFromResults(results);

  assert.equal(view.serverOnline, true, "health must keep the server Online");
  assert.equal(results.stats.ok, true, "stats must load on the production backend");
  assert.equal(results.leaderboard.ok, true, "leaderboard must load on the production backend");
  assert.equal(view.boardError, null);
  assert.ok(view.stats);

  if (!results.recentScores.ok) {
    assert.equal(view.recentUnavailable, true);
    assert.deepEqual(view.recentActivity, []);
    assert.ok(
      view.warnings.some((warning) => warning.includes("Recent scores")),
      "missing recent scores must produce a partial-data warning",
    );
  } else {
    assert.ok(Array.isArray(view.recentActivity));
  }
});

test("updated sandbox backend: dashboard, profiles, 404 fallback, and privacy contract", async (t) => {
  if (!(await apiReachable(sandboxBase))) {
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

  // Profile mode switching works independently for all four modes.
  for (const mode of [0, 1, 2, 3]) {
    const profile = await fetchApiJson<UserProfile>(
      `${sandboxBase}/api/users/${userId}?mode=${mode}`,
    );
    assert.equal(profile.ok, true, `profile mode ${mode} must load`);
    if (profile.ok) {
      assert.equal(profile.data.mode, mode);
      assert.equal(profile.data.user.id, userId);
      assert.equal("email" in profile.data.user, false, "public profile must not expose email");
      assert.equal(
        JSON.stringify(profile.data).includes("email"),
        false,
        "public profile payload must not contain email fields",
      );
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

  // Public leaderboard rows must not leak private auth data.
  const board = await fetchApiJson<Array<Record<string, unknown>>>(
    `${sandboxBase}/api/leaderboard?mode=0&limit=10`,
  );
  assert.equal(board.ok, true);
  if (board.ok) {
    for (const row of board.data) {
      assert.equal("email" in row, false);
      assert.equal("token" in row, false);
      assert.equal("password" in row, false);
    }
    const ranks = board.data.map((row) => Number(row.rank));
    assert.deepEqual(
      ranks,
      [...ranks].sort((a, b) => a - b),
      "leaderboard rows must be ordered by rank",
    );
  }

  // Recent activity must expose only ranking-eligible plays and serve the
  // matching public `.osr` when the score has a replay.
  const recent = await fetchApiJson<RecentScoreActivity[]>(
    `${sandboxBase}/api/scores/recent?limit=20`,
  );
  assert.equal(recent.ok, true);
  if (recent.ok) {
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
  t.diagnostic("login success and invalid-password rejection verified");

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
