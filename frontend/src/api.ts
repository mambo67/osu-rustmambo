import type {
  PlayerMatch, BeatmapBoard, BeatmapSearchParams, BeatmapSearchResponse,
  HealthResponse,
  LeaderboardRow,
  OnlinePlayer,
  RecentScoreActivity,
  ServerStats,
  UserProfile,
} from "./types";

export type ApiFailureKind =
  | "aborted"
  | "timeout"
  | "network"
  | "http"
  | "invalid-json"
  | "unexpected-html";

export interface ApiFailure {
  kind: ApiFailureKind;
  status?: number;
  message: string;
}

export type ApiResult<T> = { ok: true; data: T } | { ok: false; error: ApiFailure };

export type Fetcher = (
  input: RequestInfo | URL,
  init?: RequestInit,
) => Promise<Response>;

export interface ApiRequestOptions {
  fetcher?: Fetcher;
  signal?: AbortSignal;
  init?: RequestInit;
}

export class ApiRequestError extends Error {
  readonly failure: ApiFailure;

  constructor(failure: ApiFailure) {
    super(failure.message);
    this.name = "ApiRequestError";
    this.failure = failure;
  }
}

export function isAbortError(error: unknown): boolean {
  return (
    (error instanceof Error && error.name === "AbortError") ||
    (typeof DOMException !== "undefined" &&
      error instanceof DOMException &&
      error.name === "AbortError")
  );
}

function apiFailure(
  kind: ApiFailureKind,
  message: string,
  status?: number,
): ApiResult<never> {
  return { ok: false, error: { kind, message, status } };
}

function isJsonContentType(contentType: string | null): boolean {
  if (!contentType) return false;
  const mime = contentType.split(";")[0]?.trim().toLowerCase() ?? "";
  return mime === "application/json" || mime.endsWith("+json");
}

function looksLikeHtml(body: string): boolean {
  return /^\s*(?:<!doctype\s+html|<html[\s>])/i.test(body);
}

function extractErrorMessage(body: string): string | null {
  if (!body.trim()) return null;
  try {
    const parsed = JSON.parse(body) as unknown;
    if (
      parsed &&
      typeof parsed === "object" &&
      "error" in parsed &&
      typeof (parsed as { error?: unknown }).error === "string"
    ) {
      return (parsed as { error: string }).error;
    }
  } catch {
    // Non-JSON error bodies fall through to the HTTP status fallback.
  }
  return null;
}

/**
 * Fetches a JSON endpoint without ever treating an HTML SPA fallback as valid
 * API data. All failures are returned as values so one unavailable endpoint
 * cannot reject a dashboard-wide `Promise.all`.
 */
export async function fetchApiJson<T>(
  url: string,
  options: ApiRequestOptions = {},
): Promise<ApiResult<T>> {
  const { fetcher = fetch, init } = options;
  const signal = options.signal ?? init?.signal;
  const headers = new Headers(init?.headers);
  if (!headers.has("Accept")) {
    headers.set("Accept", "application/json");
  }

  let response: Response;
  try {
    response = await fetcher(url, { ...init, headers, signal });
  } catch (error) {
    if (isAbortError(error) || signal?.aborted) {
      return apiFailure("aborted", "Request was cancelled");
    }
    return apiFailure(
      "network",
      error instanceof Error ? error.message : "Network request failed",
    );
  }

  let body: string;
  try {
    body = await response.text();
  } catch (error) {
    if (isAbortError(error) || signal?.aborted) {
      return apiFailure("aborted", "Request was cancelled");
    }
    return apiFailure(
      "network",
      error instanceof Error ? error.message : "Failed to read API response",
    );
  }

  if (!response.ok) {
    return apiFailure(
      "http",
      extractErrorMessage(body) ?? `HTTP ${response.status}`,
      response.status,
    );
  }

  if (looksLikeHtml(body)) {
    return apiFailure(
      "unexpected-html",
      "Endpoint returned an HTML page instead of JSON (SPA fallback)",
      response.status,
    );
  }

  const contentType = response.headers.get("content-type");
  const trimmed = body.trim();
  const looksJson =
    isJsonContentType(contentType) ||
    trimmed.startsWith("{") ||
    trimmed.startsWith("[") ||
    trimmed.startsWith('"');

  if (!looksJson) {
    return apiFailure(
      "invalid-json",
      `Expected JSON but received ${contentType ?? "an unknown content type"}`,
      response.status,
    );
  }

  try {
    return { ok: true, data: JSON.parse(body) as T };
  } catch {
    return apiFailure("invalid-json", "Response body is not valid JSON", response.status);
  }
}

export async function readResponseJson<T>(response: Response): Promise<T | null> {
  try {
    return (await response.json()) as T;
  } catch {
    return null;
  }
}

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

export function describeApiFailure(failure: ApiFailure): string {
  switch (failure.kind) {
    case "http":
      return failure.status === 404
        ? "endpoint not available on this server (404)"
        : failure.message;
    case "unexpected-html":
      return "endpoint returned HTML instead of JSON (likely SPA fallback)";
    case "invalid-json":
      return "endpoint returned an invalid JSON response";
    case "timeout":
      return "request timed out";
    case "network":
      return "network error";
    case "aborted":
      return "request was cancelled";
  }
}

export function dashboardViewFromResults(
  results: DashboardResults,
  includeStatsWarning = true,
): DashboardView {
  const warnings: string[] = [];

  if (includeStatsWarning && !results.stats.ok) {
    warnings.push(
      `Server statistics unavailable: ${describeApiFailure(results.stats.error)}`,
    );
  }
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

export async function fetchUserProfile(
  userId: number,
  mode: number,
  options: ApiRequestOptions & { rx?: boolean; token?: string } = {},
): Promise<UserProfile> {
  const { rx = false, token, ...requestOptions } = options;
  if (token) {
    const headers = new Headers(requestOptions.init?.headers);
    headers.set("Authorization", `Bearer ${token}`);
    requestOptions.init = { ...requestOptions.init, headers };
  }
  const rxParam = rx && mode === 0 ? "&rx=1" : "";
  const result = await fetchApiJson<UserProfile>(
    `/api/users/${userId}?mode=${mode}${rxParam}`,
    requestOptions,
  );
  if (!result.ok) {
    throw new ApiRequestError(result.error);
  }
  return result.data;
}

export function searchPlayers(query: string, options: ApiRequestOptions = {}) {
  return fetchApiJson<PlayerMatch[]>("/api/users/search?q=" + encodeURIComponent(query.trim()), options);
}

export function searchBeatmaps(params: BeatmapSearchParams = {}, options: ApiRequestOptions = {}) {
  const query = new URLSearchParams();
  const text = params.q?.trim();
  if (text) query.set("q", text);
  if (params.mode !== undefined) query.set("mode", String(params.mode));
  if (params.status !== undefined) query.set("status", String(params.status));
  if (params.minStars !== undefined) query.set("min_stars", String(params.minStars));
  if (params.maxStars !== undefined) query.set("max_stars", String(params.maxStars));
  if (params.sort && params.sort !== "default") query.set("sort", params.sort);
  if (params.hasScores) query.set("has_scores", "1");
  if (params.limit !== undefined) query.set("limit", String(params.limit));
  if (params.offset !== undefined) query.set("offset", String(params.offset));
  const suffix = query.toString();
  return fetchApiJson<BeatmapSearchResponse>(
    "/api/beatmaps/search" + (suffix ? "?" + suffix : ""),
    options,
  );
}

export function loadBeatmap(md5: string, mode: number, rx: boolean, options: ApiRequestOptions = {}) {
  const params = new URLSearchParams({ mode: String(mode), rx: mode === 0 && rx ? "1" : "0" });
  return fetchApiJson<BeatmapBoard>("/api/beatmaps/" + encodeURIComponent(md5) + "?" + params, options);
}

export function avatarError(file: Pick<File, "size" | "type">): string | null {
  if (file.size > 2 * 1024 * 1024) return "Maximum size is 2 MiB.";
  if (!["image/png", "image/jpeg", "image/webp"].includes(file.type)) return "Choose a PNG, JPEG or WebP image.";
  return null;
}

export function changeAvatar(token: string, file: File | null, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean; avatar_url?: string }>("/api/users/me/avatar", {
    fetcher,
    init: {
      method: file ? "POST" : "DELETE",
      headers: { Authorization: "Bearer " + token },
      body: file,
    },
  });
}

export function bannerError(file: Pick<File, "size" | "type">): string | null {
  if (file.size > 4 * 1024 * 1024) return "Maximum size is 4 MiB.";
  if (!["image/png", "image/jpeg", "image/webp"].includes(file.type)) return "Choose a PNG, JPEG or WebP image.";
  return null;
}

function authJsonInit(token: string, method: string, body?: unknown): RequestInit {
  return {
    method,
    headers: {
      Authorization: "Bearer " + token,
      ...(body === undefined ? {} : { "Content-Type": "application/json" }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  };
}

export function updateProfile(
  token: string,
  changes: { bio?: string; country?: string },
  fetcher?: Fetcher,
) {
  return fetchApiJson<{ ok: boolean; user: import("./types").AuthUser }>(
    "/api/users/me/profile",
    { fetcher, init: authJsonInit(token, "PATCH", changes) },
  );
}

export function changePassword(
  token: string,
  currentPassword: string,
  newPassword: string,
  fetcher?: Fetcher,
) {
  return fetchApiJson<{ ok: boolean }>("/api/users/me/password", {
    fetcher,
    init: authJsonInit(token, "POST", {
      current_password: currentPassword,
      new_password: newPassword,
    }),
  });
}

export function fetchFriends(token: string, fetcher?: Fetcher) {
  return fetchApiJson<import("./types").FriendEntry[]>("/api/users/me/friends", {
    fetcher,
    init: authJsonInit(token, "GET"),
  });
}

export function setFriend(token: string, userId: number, add: boolean, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean; friend: boolean; mutual: boolean }>(
    `/api/users/${userId}/friend`,
    { fetcher, init: authJsonInit(token, add ? "POST" : "DELETE") },
  );
}

export function fetchScoreDetail(scoreId: number, options: ApiRequestOptions = {}) {
  return fetchApiJson<import("./types").ScoreDetail>(`/api/scores/${scoreId}`, options);
}

export function changeBanner(token: string, file: File | null, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean; banner_url?: string }>("/api/users/me/banner", {
    fetcher,
    init: {
      method: file ? "POST" : "DELETE",
      headers: { Authorization: "Bearer " + token },
      body: file,
    },
  });
}

export function fetchClans(fetcher?: Fetcher) {
  return fetchApiJson<import("./types").ClanSummary[]>("/api/clans", { fetcher });
}

export function fetchClanDetail(clanId: number, fetcher?: Fetcher) {
  return fetchApiJson<import("./types").ClanDetail>(`/api/clans/${clanId}`, { fetcher });
}

export function createClan(
  token: string,
  input: { name: string; tag: string; description?: string },
  fetcher?: Fetcher,
) {
  return fetchApiJson<import("./types").ClanSummary>("/api/clans", {
    fetcher,
    init: authJsonInit(token, "POST", input),
  });
}

export function joinClan(token: string, clanId: number, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean; clan_id: number }>(`/api/clans/${clanId}/join`, {
    fetcher,
    init: authJsonInit(token, "POST"),
  });
}

export function leaveClan(token: string, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean; clan_id: number }>("/api/clans/leave", {
    fetcher,
    init: authJsonInit(token, "POST"),
  });
}

export function deleteClan(token: string, clanId: number, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean }>(`/api/clans/${clanId}`, {
    fetcher,
    init: authJsonInit(token, "DELETE"),
  });
}

export function fetchMultiplayerRooms(fetcher?: Fetcher) {
  return fetchApiJson<import("./types").MultiplayerRoom[]>("/api/multiplayer", { fetcher });
}

export function fetchMatches(fetcher?: Fetcher) {
  return fetchApiJson<import("./types").MatchHistoryEntry[]>("/api/matches?limit=20", {
    fetcher,
  });
}

export function fetchMatch(matchId: number, fetcher?: Fetcher) {
  return fetchApiJson<import("./types").MatchHistoryDetail>(`/api/matches/${matchId}`, {
    fetcher,
  });
}

export function fetchAuditLog(token: string, fetcher?: Fetcher) {
  return fetchApiJson<import("./types").AuditLogEntry[]>("/api/admin/audit?limit=50", {
    fetcher,
    init: authJsonInit(token, "GET"),
  });
}

export function restrictUser(
  token: string,
  userId: number,
  restricted: boolean,
  fetcher?: Fetcher,
) {
  return fetchApiJson<{ user: import("./types").AuthUser }>(
    `/api/admin/users/${userId}/restrict`,
    {
      fetcher,
      init: authJsonInit(token, "PATCH", { restricted }),
    },
  );
}

export async function setLiveAnnouncement(token: string, message: string | null): Promise<boolean> {
  const res = await fetch("/api/admin/announcement", { method: "PUT", headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` }, body: JSON.stringify({ message }) });
  return res.ok;
}
