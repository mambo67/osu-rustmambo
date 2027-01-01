import type { ViewTab } from "../components/SiteHeader";

export interface InitialRoute {
  tab: ViewTab;
  md5?: string;
  playerId: number | null;
  mode: number;
  rx: boolean;
  country: string;
}

function parseCountryParam(raw: string | null): string {
  const country = (raw ?? "").trim().toUpperCase();
  return /^[A-Z]{2}$/.test(country) ? country : "";
}

export function parseRoute(search: string, pathname = ""): InitialRoute {
  const params = new URLSearchParams(search);
  const rawMode = Number(params.get("mode") ?? "0");
  const mode = Number.isInteger(rawMode) && rawMode >= 0 && rawMode <= 3 ? rawMode : 0;
  const rxParam = params.get("rx");
  const rx = mode === 0 && (rxParam === "1" || rxParam === "true");
  const country = parseCountryParam(params.get("country"));
  const md5 = params.get("beatmap");
  if (md5) return { tab: "beatmap", md5, mode, rx, playerId: null, country };
  const playerParam = params.get("player");
  if (playerParam) {
    const id = Number(playerParam);
    if (Number.isInteger(id) && id > 0) {
      return { tab: "profile", playerId: id, mode, rx, country };
    }
  }
  const view = params.get("view");
  if (view === "commands" || (!view && /^\/commands\/?$/.test(pathname))) {
    return { tab: "commands", playerId: null, mode, rx, country };
  }
  const tab = view === "connect" || view === "beatmaps" || view === "clans" || view === "multiplayer"
    ? view : "overview";
  return { tab, playerId: null, mode, rx, country };
}
