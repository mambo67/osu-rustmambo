import type { ViewTab } from "../components/SiteHeader";

interface Navigation {
  tab: ViewTab;
  playerId: number | null;
  mode?: number;
  rx?: boolean;
  md5?: string;
  country: string;
}

export function buildUrl(href: string, target: Navigation): URL {
  const { tab, playerId, mode: targetMode, rx: targetRx, md5, country: leaderboardCountry } = target;
  const url = new URL(href);
  if (tab === "commands") url.pathname = "/commands";
  else if (/^\/commands\/?$/.test(url.pathname)) url.pathname = "/";
  for (const key of ["beatmap", "player", "view", "mode", "rx", "country"]) {
    url.searchParams.delete(key);
  }
  if (tab !== "beatmaps") {
    for (const key of ["q", "status", "min_stars", "max_stars", "sort", "has_scores", "offset"]) {
      url.searchParams.delete(key);
    }
  }
  if (tab === "beatmap" || tab === "profile") {
    if (md5) url.searchParams.set("beatmap", md5);
    if (playerId) url.searchParams.set("player", String(playerId));
    if (targetMode !== undefined) {
      url.searchParams.set("mode", String(targetMode));
      if (targetMode === 0 && targetRx) {
        url.searchParams.set("rx", "1");
      }
    }
  } else if (tab === "connect" || tab === "beatmaps" || tab === "clans" || tab === "multiplayer") {
    url.searchParams.set("view", tab);
  } else if (tab === "overview") {
    const resolvedMode = targetMode ?? 0;
    if (resolvedMode !== 0) {
      url.searchParams.set("mode", String(resolvedMode));
    } else if (targetRx) {
      url.searchParams.set("rx", "1");
    }
    if (leaderboardCountry) {
      url.searchParams.set("country", leaderboardCountry);
    }
  }
  return url;
}
