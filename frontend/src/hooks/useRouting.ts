import { useEffect, useState } from "react";
import type { ViewTab } from "../components/SiteHeader";
import { parseRoute } from "../routing/parseRoute";
import { buildUrl } from "../routing/buildUrl";

function readInitialRoute() {
  return typeof window === "undefined" ? parseRoute("") : parseRoute(window.location.search, window.location.pathname);
}

export function useRouting() {
  const [initialRoute] = useState(readInitialRoute);

  const [mapMd5, setMapMd5] = useState(initialRoute.md5);
  const [activeView, setActiveView] = useState<ViewTab>(initialRoute.tab);
  const [selectedPlayerId, setSelectedPlayerId] = useState<number | null>(
    initialRoute.playerId,
  );
  const [profileMode, setProfileMode] = useState(initialRoute.mode);
  const [profileRx, setProfileRx] = useState(initialRoute.rx);
  const [mode, setMode] = useState(initialRoute.mode);
  const [rx, setRx] = useState(initialRoute.rx);
  const [leaderboardCountry, setLeaderboardCountry] = useState(initialRoute.country);

  function syncUrl(
    tab: ViewTab,
    playerId: number | null,
    targetMode?: number,
    targetRx = false,
    md5?: string,
  ) {
    if (typeof window === "undefined") return;
    const url = buildUrl(window.location.href, {
      tab, playerId, mode: targetMode, rx: targetRx, md5, country: leaderboardCountry,
    });
    if (tab === "beatmap" && activeView === "beatmap") {
      window.history.replaceState(window.history.state, "", url);
    } else {
      window.history.pushState({ fromScore: tab === "beatmap" }, "", url);
    }
  }

  function openMap(md5: string, nextMode: number, nextRx: boolean) {
    setMapMd5(md5);
    setActiveView("beatmap");
    setSelectedPlayerId(null);
    setProfileMode(nextMode);
    setProfileRx(nextRx);
    syncUrl("beatmap", null, nextMode, nextRx, md5);
    window.scrollTo(0, 0);
  }

  function openProfile(userId: number, selectedMode = mode, selectedRx = rx) {
    const normalizedRx = selectedMode === 0 && selectedRx;
    setSelectedPlayerId(userId);
    setProfileMode(selectedMode);
    setProfileRx(normalizedRx);
    setActiveView("profile");
    syncUrl("profile", userId, selectedMode, normalizedRx);
  }

  function changeProfileMode(nextMode: number, nextRx = false) {
    const normalizedRx = nextMode === 0 && nextRx;
    setProfileMode(nextMode);
    setProfileRx(normalizedRx);
    if (selectedPlayerId !== null) {
      syncUrl("profile", selectedPlayerId, nextMode, normalizedRx);
    }
  }

  function closeProfile() {
    setActiveView("overview");
    setSelectedPlayerId(null);
    syncUrl("overview", null, mode, rx);
  }

  function navigate(view: ViewTab) {
    setActiveView(view);
    setSelectedPlayerId(null);
    syncUrl(view, null);
  }

  function selectRuleset(nextMode: number, nextRx: boolean) {
    setMode(nextMode);
    setRx(nextRx);
    syncUrl("overview", null, nextMode, nextRx);
  }

  function changeCountry(next: string) {
    setLeaderboardCountry(next);
    if (typeof window !== "undefined") {
      const url = new URL(window.location.href);
      if (next) url.searchParams.set("country", next);
      else url.searchParams.delete("country");
      window.history.replaceState(window.history.state, "", url);
    }
  }

  useEffect(() => {
    const onPopState = () => {
      const r = readInitialRoute();
      setActiveView(r.tab);
      setMapMd5(r.md5);
      setSelectedPlayerId(r.playerId);
      setProfileMode(r.mode);
      setProfileRx(r.rx);
      if (r.tab === "overview") {
        setMode(r.mode);
        setRx(r.rx);
        setLeaderboardCountry(r.country);
      }
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  return {
    activeView, mapMd5, selectedPlayerId, profileMode, profileRx, mode, rx, leaderboardCountry,
    openProfile, changeProfileMode, openMap, closeProfile, navigate, selectRuleset, changeCountry,
  };
}
