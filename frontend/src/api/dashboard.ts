import type {
  HealthResponse, LeaderboardRow, OnlinePlayer, RecentScoreActivity, ServerStats,
} from "../types";
import { fetchApiJson, type Fetcher } from "./client.ts";
import { apiFailure, describeApiFailure, type ApiResult } from "./errors.ts";

export interface DashboardResults {
  health: ApiResult<HealthResponse>;
  stats: ApiResult<ServerStats>;
  leaderboard: ApiResult<LeaderboardRow[]>;
  online: ApiResult<OnlinePlayer[]>;
  recentScores: ApiResult<RecentScoreActivity[]>;
}

export interface DashboardView {
  serverOnline: boolean;
  stats: ServerStats | null;
  leaderboard: LeaderboardRow[];
  online: OnlinePlayer[];
  recentActivity: RecentScoreActivity[];
  boardError: string | null;
  recentUnavailable: boolean;
  warnings: string[];
}

export interface DashboardLoadOptions {
  baseUrl?: string;
  fetcher?: Fetcher;
  signal?: AbortSignal;
  timeoutMs?: number;
  rx?: boolean;
  country?: string;
}

function settled<T>(
  result: PromiseSettledResult<ApiResult<T>>,
): ApiResult<T> {
  if (result.status === "fulfilled") return result.value;
  return apiFailure(
    "network",
    result.reason instanceof Error ? result.reason.message : "Request failed",
  );
}

function expectArray<T>(result: ApiResult<T[]>): ApiResult<T[]> {
  if (result.ok && !Array.isArray(result.data)) {
    return apiFailure("invalid-json", "Expected a JSON array");
  }
  return result;
}

// Keep the deadline active through response body parsing, not just headers.
export async function fetchDashboardJson<T>(
  url: string,
  { fetcher, signal, timeoutMs = 10_000 }: DashboardLoadOptions = {},
): Promise<ApiResult<T>> {
  if (signal?.aborted) return apiFailure("aborted", "Request was cancelled");
  const controller = new AbortController();
  const cancel = () => controller.abort();
  signal?.addEventListener("abort", cancel, { once: true });
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    cancel();
  }, timeoutMs);
  try {
    const result = await fetchApiJson<T>(url, { fetcher, signal: controller.signal });
    return timedOut ? apiFailure("timeout", "Request timed out") : result;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", cancel);
  }
}

export async function loadDashboardResults(
  mode: number,
  options: DashboardLoadOptions = {},
): Promise<DashboardResults> {
  const { baseUrl = "", rx = false, country } = options;
  const rxParam = rx && mode === 0 ? "&rx=1" : "";
  const countryParam = country ? `&country=${encodeURIComponent(country)}` : "";
  const request = <T>(path: string) =>
    fetchDashboardJson<T>(`${baseUrl}${path}`, options);

  const [health, stats, leaderboard, online, recentScores] =
    await Promise.allSettled([
      request<HealthResponse>("/api/health"),
      request<ServerStats>("/api/stats"),
      request<LeaderboardRow[]>(
        `/api/leaderboard?mode=${mode}&limit=50${rxParam}${countryParam}`,
      ),
      request<OnlinePlayer[]>("/api/online"),
      request<RecentScoreActivity[]>(`/api/scores/recent?limit=5${rxParam}`),
    ]);

  return {
    health: settled(health),
    stats: settled(stats),
    leaderboard: expectArray(settled(leaderboard)),
    online: expectArray(settled(online)),
    recentScores: expectArray(settled(recentScores)),
  };
}

export function statsWarningFor(result: ApiResult<ServerStats>): string {
  return result.ok ? "" : "Server statistics unavailable: " + describeApiFailure(result.error);
}

export function dashboardViewFromResults(
  results: DashboardResults,
  includeStatsWarning = true,
): DashboardView {
  const warnings: string[] = [];

  if (includeStatsWarning && !results.stats.ok) warnings.push(statsWarningFor(results.stats));
  if (!results.online.ok) {
    warnings.push(
      `Online player list unavailable: ${describeApiFailure(results.online.error)}`,
    );
  }
  if (!results.recentScores.ok) {
    warnings.push(
      `Recent scores unavailable: ${describeApiFailure(results.recentScores.error)}`,
    );
  }
  if (!results.health.ok) {
    warnings.push(
      `Health check failed: ${describeApiFailure(results.health.error)}`,
    );
  }

  return {
    serverOnline: results.health.ok,
    stats: results.stats.ok ? results.stats.data : null,
    leaderboard: results.leaderboard.ok ? results.leaderboard.data : [],
    online: results.online.ok ? results.online.data : [],
    recentActivity: results.recentScores.ok ? results.recentScores.data : [],
    boardError: results.leaderboard.ok
      ? null
      : `Leaderboard unavailable: ${describeApiFailure(results.leaderboard.error)}`,
    recentUnavailable: !results.recentScores.ok,
    warnings,
  };
}
