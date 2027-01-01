import { fetchApiJson, type Fetcher } from "./client.ts";
import { authJsonInit } from "./auth.ts";

export function fetchFriends(token: string, fetcher?: Fetcher) {
  return fetchApiJson<import("../types").FriendEntry[]>("/api/users/me/friends", {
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

export function fetchClans(fetcher?: Fetcher) {
  return fetchApiJson<import("../types").ClanSummary[]>("/api/clans", { fetcher });
}

export function fetchClanDetail(clanId: number, fetcher?: Fetcher) {
  return fetchApiJson<import("../types").ClanDetail>(`/api/clans/${clanId}`, { fetcher });
}

export function createClan(
  token: string,
  input: { name: string; tag: string; description?: string },
  fetcher?: Fetcher,
) {
  return fetchApiJson<import("../types").ClanSummary>("/api/clans", {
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
  return fetchApiJson<import("../types").MultiplayerRoom[]>("/api/multiplayer", { fetcher });
}

export function fetchMatches(fetcher?: Fetcher) {
  return fetchApiJson<import("../types").MatchHistoryEntry[]>("/api/matches?limit=20", {
    fetcher,
  });
}

export function fetchMatch(
  matchId: number,
  fetcher?: Fetcher,
  opts?: { limit?: number; afterGameId?: number; offset?: number },
) {
  const params = new URLSearchParams();
  if (opts?.limit !== undefined) params.set("limit", String(opts.limit));
  if (opts?.afterGameId !== undefined) params.set("after_game_id", String(opts.afterGameId));
  if (opts?.offset !== undefined) params.set("offset", String(opts.offset));
  const qs = params.toString();
  return fetchApiJson<import("../types").MatchHistoryDetail>(
    `/api/matches/${matchId}${qs ? `?${qs}` : ""}`,
    { fetcher },
  );
}
