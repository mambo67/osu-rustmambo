import { useState, useCallback, useRef, useEffect } from "react";
import { resolveRulesetTab } from "../utils";
import type { LeaderboardRow, OnlinePlayer, RecentScoreActivity, ServerStats } from "../types";
import { dashboardViewFromResults, fetchDashboardJson, loadDashboardResults, statsWarningFor } from "../api/dashboard";

export function useDashboard(mode: number, rx: boolean, leaderboardCountry: string) {
  const [stats, setStats] = useState<ServerStats | null>(null);
  const [dismissedAnnouncement, setDismissedAnnouncement] = useState("");
  const [serverOnline, setServerOnline] = useState<boolean | null>(null);
  const [lastUpdated, setLastUpdated] = useState<string | null>(null);
  const [leaderboard, setLeaderboard] = useState<LeaderboardRow[]>([]);
  const [online, setOnline] = useState<OnlinePlayer[]>([]);
  const [recentActivity, setRecentActivity] = useState<RecentScoreActivity[]>([]);
  const [loadedTab, setLoadedTab] = useState<string | null>(null);
  // Resolve the active route when the refresh runs, even if navigation
  // changed while a login or admin request was in flight.
  const [refreshRevision, setRefreshRevision] = useState(0);
  const refreshView = () => setRefreshRevision(value => value + 1);
  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [boardError, setBoardError] = useState<string | null>(null);
  const [dashboardWarnings, setDashboardWarnings] = useState<string[]>([]);
  const [recentUnavailable, setRecentUnavailable] = useState(false);
  const dashboardRequest = useRef<AbortController | null>(null);
  const statsRequest = useRef<AbortController | null>(null);
  const [statsWarning, setStatsWarning] = useState("");
  const statsRevision = useRef(0);
  const dashboardRequestId = useRef(0);
  const manualRefreshId = useRef(0);
  const activeTab = resolveRulesetTab(mode, rx);
  const loadingBoard = loadedTab !== activeTab.key;

  const refreshStats = useCallback(async () => {
    statsRequest.current?.abort();
    const controller = new AbortController();
    statsRequest.current = controller;
    statsRevision.current++;
    const result = await fetchDashboardJson<ServerStats>("/api/stats", {
      signal: controller.signal,
    });
    if (controller.signal.aborted) return;
    statsRequest.current = null;
    if (result.ok) setStats(result.data);
    setStatsWarning(statsWarningFor(result));
  }, []);

  const refreshData = useCallback(
    async (
      selectedMode: number,
      silent: boolean,
      selectedRx: boolean,
      selectedCountry = "",
    ) => {
      if (silent && (dashboardRequest.current || statsRequest.current)) return;
      dashboardRequest.current?.abort();
      statsRequest.current?.abort();
      statsRequest.current = null;
      const controller = new AbortController();
      dashboardRequest.current = controller;
      const revision = statsRevision.current;
      const manualId = silent ? null : ++manualRefreshId.current;
      if (!silent) {
        setRefreshing(true);
      }
      const requestId = ++dashboardRequestId.current;

      try {
        const results = await loadDashboardResults(selectedMode, {
          signal: controller.signal,
          rx: selectedMode === 0 && selectedRx,
          country: selectedCountry || undefined,
        });
        if (requestId !== dashboardRequestId.current) return;

        const view = dashboardViewFromResults(results, false);
        setServerOnline(view.serverOnline);
        if (revision === statsRevision.current) {
          setStats(view.stats);
          setStatsWarning(statsWarningFor(results.stats));
        }
        setLeaderboard(view.leaderboard);
        setOnline(view.online);
        setRecentActivity(view.recentActivity);
        setBoardError(view.boardError);
        setDashboardWarnings(view.warnings);
        setRecentUnavailable(view.recentUnavailable);
        if (view.serverOnline) {
          setLastUpdated(
            new Date().toLocaleTimeString([], {
              hour: "2-digit",
              minute: "2-digit",
              second: "2-digit",
            }),
          );
        }
      } catch (err) {
        if (requestId !== dashboardRequestId.current) return;
        setServerOnline(false);
        setLeaderboard([]);
        setRecentActivity([]);
        setRecentUnavailable(true);
        setBoardError(
          err instanceof Error ? err.message : "Unable to reach server API",
        );
      } finally {
        if (dashboardRequest.current === controller) dashboardRequest.current = null;
        if (requestId === dashboardRequestId.current) {
          setLoadedTab(resolveRulesetTab(selectedMode, selectedRx).key);
        }
        if (manualId !== null && manualId === manualRefreshId.current) {
          setRefreshing(false);
        }
      }
    },
    [],
  );

  useEffect(() => {
    void refreshData(mode, false, rx, leaderboardCountry);
    return () => {
      dashboardRequestId.current++;
      dashboardRequest.current?.abort();
      statsRequest.current?.abort();
    };
  }, [mode, rx, leaderboardCountry, refreshData, refreshRevision]);

  useEffect(() => {
    const id = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        refreshData(mode, true, rx, leaderboardCountry);
      }
    }, 30_000);
    return () => window.clearInterval(id);
  }, [mode, rx, leaderboardCountry, refreshData]);

  function invalidateBoard() {
    // Invalidate before React runs the next ruleset effect.
    dashboardRequestId.current++;
    setLoadedTab(null);
  }

  return {
    stats, serverOnline, lastUpdated, refreshing, boardError, dismissedAnnouncement,
    dashboardWarnings: statsWarning ? [statsWarning, ...dashboardWarnings] : dashboardWarnings,
    setDismissedAnnouncement, refreshView, refreshRevision, refreshStats, invalidateBoard,
    leaderboard, online, recentActivity, loadingBoard, recentUnavailable,
  };
}
