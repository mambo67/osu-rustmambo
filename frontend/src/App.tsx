import { FormEvent, useCallback, useEffect, useRef, useState } from "react";

import {
  adminBusyLabel,
  adminHttpErrorMessage,
  isExpiredSessionStatus,
} from "./admin";
import {
  dashboardViewFromResults,
  fetchAuditLog,
  loadDashboardResults,
  readResponseJson,
  restrictUser,
} from "./api";
import { AuthCard } from "./components/AuthCard";
import { BeatmapBrowser } from "./components/BeatmapBrowser";
import { BeatmapView } from "./components/BeatmapView";
import { ClansView } from "./components/ClansView";
import { CommunityPanel } from "./components/CommunityPanel";
import { ConnectGuideCard } from "./components/ConnectGuideCard";
import { FriendsPanel } from "./components/FriendsPanel";
import { LeaderboardCard } from "./components/LeaderboardCard";
import { MultiplayerView } from "./components/MultiplayerView";
import { OnlinePlayersCard } from "./components/OnlinePlayersCard";
import { ProfileView } from "./components/ProfileView";
import { SiteHeader, type ViewTab } from "./components/SiteHeader";
import { LiveScoreFeed } from "./components/LiveScoreFeed";
import { StaffPanel } from "./components/StaffPanel";
import { ProfileRequests, type ProfileState } from "./profile";
import type {
  AdminBusy,
  AdminStatus,
  AuditLogEntry,
  AuthUser,
  BeatmapRow,
  InviteCodeRow,
  LeaderboardRow,
  OnlinePlayer,
  RecentScoreActivity,
  RoleName,
  ServerStats,
} from "./types";
import { buildDevserverCommand, resolveRulesetTab } from "./utils";

interface InitialRoute {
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

function readInitialRoute(): InitialRoute {
  if (typeof window === "undefined") {
    return { tab: "overview", playerId: null, mode: 0, rx: false, country: "" };
  }
  const params = new URLSearchParams(window.location.search);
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
  if (params.get("view") === "connect") {
    return { tab: "connect", playerId: null, mode, rx, country };
  }
  if (params.get("view") === "beatmaps") {
    return { tab: "beatmaps", playerId: null, mode, rx, country };
  }
  if (params.get("view") === "clans") {
    return { tab: "clans", playerId: null, mode, rx, country };
  }
  if (params.get("view") === "multiplayer") {
    return { tab: "multiplayer", playerId: null, mode, rx, country };
  }
  return { tab: "overview", playerId: null, mode, rx, country };
}

function useProfileRequests() {
  const storeRef = useRef<ProfileRequests | null>(null);
  if (storeRef.current === null) {
    storeRef.current = new ProfileRequests();
  }
  const store = storeRef.current;
  const [state, setState] = useState<ProfileState>(() => store.getState());

  useEffect(() => store.subscribe(setState), [store]);

  return { store, state };
}

export default function App() {
  const [initialRoute] = useState(readInitialRoute);

  const [mapMd5, setMapMd5] = useState(initialRoute.md5);
  const [avatarUrls, setAvatarUrls] = useState<Record<number, string>>({});
  const avatar = (id: number) => avatarUrls[id] ?? "/a/" + id;
  const [activeView, setActiveView] = useState<ViewTab>(initialRoute.tab);
  const [selectedPlayerId, setSelectedPlayerId] = useState<number | null>(
    initialRoute.playerId,
  );
  const [profileMode, setProfileMode] = useState(initialRoute.mode);
  const [profileRx, setProfileRx] = useState(initialRoute.rx);
  const { store: profileRequests, state: profileState } = useProfileRequests();
  const profileRefreshRef = useRef(0);

  const [stats, setStats] = useState<ServerStats | null>(null);
  const [dismissedAnnouncement, setDismissedAnnouncement] = useState("");
  const [serverOnline, setServerOnline] = useState<boolean | null>(null);
  const [lastUpdated, setLastUpdated] = useState<string | null>(null);
  const [mode, setMode] = useState(initialRoute.mode);
  const [rx, setRx] = useState(initialRoute.rx);
  const [leaderboardCountry, setLeaderboardCountry] = useState(initialRoute.country);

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
  const dashboardRequestId = useRef(0);
  const manualRefreshId = useRef(0);

  const [token, setToken] = useState<string>(() =>
    typeof window === "undefined"
      ? ""
      : window.localStorage.getItem("osu_aio_token") || "",
  );
  const [currentUser, setCurrentUser] = useState<AuthUser | null>(null);
  const [authTab, setAuthTab] = useState<"login" | "register">("login");

  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [country, setCountry] = useState("TH");
  const [inviteCode, setInviteCode] = useState("");
  const [showResetForm, setShowResetForm] = useState(false);
  const [resetToken, setResetToken] = useState("");
  const [resetNewPassword, setResetNewPassword] = useState("");
  const [authBusy, setAuthBusy] = useState(false);
  const [statusMsg, setStatusMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [invites, setInvites] = useState<InviteCodeRow[]>([]);
  const [issuedResetToken, setIssuedResetToken] = useState<{
    username: string;
    token: string;
  } | null>(null);

  const [adminUsers, setAdminUsers] = useState<AuthUser[]>([]);
  const [auditLog, setAuditLog] = useState<AuditLogEntry[]>([]);
  const [beatmaps, setBeatmaps] = useState<BeatmapRow[]>([]);
  const [adminStatus, setAdminStatus] = useState<AdminStatus | null>(null);
  const [adminBusy, setAdminBusy] = useState<AdminBusy>(null);

  const isStaff = currentUser?.role === "owner" || currentUser?.role === "admin";
  const isOwner = currentUser?.role === "owner";
  const activeTab = resolveRulesetTab(mode, rx);
  const loadingBoard = loadedTab !== activeTab.key;

  const devserverCmd = buildDevserverCommand(
    stats?.domain,
    typeof window !== "undefined" ? window.location.host : undefined,
  );

  function syncUrl(
    tab: ViewTab,
    playerId: number | null,
    targetMode?: number,
    targetRx = false,
    md5?: string,
  ) {
    if (typeof window === "undefined") return;
    const url = new URL(window.location.href);
    url.searchParams.delete("beatmap");
    url.searchParams.delete("player");
    url.searchParams.delete("view");
    url.searchParams.delete("mode");
    url.searchParams.delete("rx");
    url.searchParams.delete("country");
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

  const clearSession = useCallback((message?: string) => {
    if (typeof window !== "undefined") {
      window.localStorage.removeItem("osu_aio_token");
    }
    setToken("");
    setCurrentUser(null);
    setAdminUsers([]);
    setBeatmaps([]);
    if (message) {
      setStatusMsg({ ok: false, text: message });
    }
  }, []);

  const refreshData = useCallback(
    async (
      selectedMode: number,
      silent: boolean,
      selectedRx: boolean,
      selectedCountry = "",
    ) => {
      const manualId = silent ? null : ++manualRefreshId.current;
      if (!silent) {
        setRefreshing(true);
      }
      const requestId = ++dashboardRequestId.current;

      try {
        const results = await loadDashboardResults(selectedMode, {
          rx: selectedMode === 0 && selectedRx,
          country: selectedCountry || undefined,
        });
      if (requestId !== dashboardRequestId.current) return;

      const view = dashboardViewFromResults(results);
      setServerOnline(view.serverOnline);
      setStats(view.stats);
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
      if (requestId === dashboardRequestId.current) {
        setLoadedTab(resolveRulesetTab(selectedMode, selectedRx).key);
      }
      if (manualId !== null && manualId === manualRefreshId.current) {
        setRefreshing(false);
      }
    }
  }, []);

  const loadMe = useCallback(
    async (activeToken: string) => {
      if (!activeToken) {
        setCurrentUser(null);
        return;
      }
      try {
        const res = await fetch("/api/auth/me", {
          headers: { Authorization: `Bearer ${activeToken}` },
        });
        if (res.ok) {
          const data = await readResponseJson<{ user: AuthUser }>(res);
          setCurrentUser(data?.user ?? null);
        } else if (isExpiredSessionStatus(res.status) || res.status === 403) {
          clearSession(
            isExpiredSessionStatus(res.status)
              ? "Your session expired. Please log in again."
              : undefined,
          );
        }
      } catch {
        // Keep token on transient network outage
      }
    },
    [clearSession],
  );

  const loadStaffData = useCallback(
    async (activeToken: string) => {
      if (!activeToken) return;
      try {
        const [uRes, bRes] = await Promise.all([
          fetch("/api/admin/users", {
            headers: { Authorization: `Bearer ${activeToken}` },
          }),
          fetch("/api/beatmaps"),
        ]);
        if (isExpiredSessionStatus(uRes.status)) {
          clearSession("Your session expired. Please log in again.");
          return;
        }
        if (uRes.ok) {
          const users = await readResponseJson<AuthUser[]>(uRes);
          if (Array.isArray(users)) setAdminUsers(users);
        }
        if (bRes.ok) {
          const rows = await readResponseJson<BeatmapRow[]>(bRes);
          if (Array.isArray(rows)) setBeatmaps(rows);
        }
        const audit = await fetchAuditLog(activeToken);
        if (audit.ok) setAuditLog(audit.data);
        const invRes = await fetch("/api/admin/invites", {
          headers: { Authorization: `Bearer ${activeToken}` },
        });
        if (invRes.ok) {
          const body = await readResponseJson<{ invites?: InviteCodeRow[] }>(invRes);
          if (Array.isArray(body?.invites)) setInvites(body.invites);
        }
      } catch {
        // Ignore transient staff panel error
      }
    },
    [clearSession],
  );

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

  useEffect(() => {
    void refreshData(mode, false, rx, leaderboardCountry);
  }, [mode, rx, leaderboardCountry, refreshData, refreshRevision]);

  useEffect(() => {
    // Identity changes clear cached profile data before refetching with the
    // new session (restricted profiles require the owner's/admin's token).
    profileRequests.setToken(token, `${currentUser?.id ?? 0}:${currentUser?.role ?? ""}`);
    if (activeView === "profile" && selectedPlayerId !== null) {
      // Force only on explicit refresh; identity/target changes already
      // invalidate the cache, and redundant reloads flicker the profile.
      const force = refreshRevision !== profileRefreshRef.current;
      profileRefreshRef.current = refreshRevision;
      void profileRequests.load(selectedPlayerId, profileMode, {
        force,
        rx: profileRx,
      });
    } else {
      profileRequests.reset();
    }
  }, [
    activeView,
    selectedPlayerId,
    profileMode,
    profileRx,
    profileRequests,
    refreshRevision,
    token,
    currentUser?.id,
    currentUser?.role,
  ]);

  useEffect(() => {
    const id = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        refreshData(mode, true, rx, leaderboardCountry);
      }
    }, 30_000);
    return () => window.clearInterval(id);
  }, [mode, rx, leaderboardCountry, refreshData]);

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

  useEffect(() => {
    loadMe(token);
  }, [token, loadMe]);

  useEffect(() => {
    if (isStaff && token) {
      loadStaffData(token);
    } else {
      setAdminUsers([]);
      setBeatmaps([]);
    }
  }, [isStaff, token, loadStaffData]);

  async function handleAuthSubmit(e: FormEvent) {
    e.preventDefault();
    setStatusMsg(null);
    setAuthBusy(true);
    try {
      const endpoint = authTab === "register" ? "/api/auth/register" : "/api/auth/login";
      const payload =
        authTab === "register"
          ? { username, email, password, country, invite_code: inviteCode || undefined }
          : { username, password };

      const res = await fetch(endpoint, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      });
      const data = await readResponseJson<{
        token?: string;
        user?: AuthUser;
        message?: string;
        error?: string;
      }>(res);
      if (!res.ok) {
        setStatusMsg({
          ok: false,
          text: data?.error || `Authentication failed (HTTP ${res.status})`,
        });
        return;
      }
      if (!data) {
        setStatusMsg({
          ok: false,
          text: "Authentication API returned an invalid response",
        });
        return;
      }

      if (data.token) {
        window.localStorage.setItem("osu_aio_token", data.token);
        setToken(data.token);
        setCurrentUser(data.user ?? null);
      }
      setStatusMsg({
        ok: true,
        text: data.message || `Logged in as ${data.user?.username ?? username}`,
      });
      setUsername("");
      setEmail("");
      setPassword("");
      refreshView();
    } catch {
      setStatusMsg({ ok: false, text: "Network error while contacting authentication API" });
    } finally {
      setAuthBusy(false);
    }
  }

  async function handleLogout() {
    if (token) {
      await fetch("/api/auth/logout", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      }).catch(() => {});
    }
    clearSession();
    setAdminStatus(null);
    setAdminBusy(null);
  }

  async function handleRoleChange(userId: number, role: RoleName) {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    setAdminStatus({ tone: "info", text: adminBusyLabel("role") });
    try {
      const res = await fetch(`/api/admin/users/${userId}/role`, {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ role }),
      });
      const data = await readResponseJson<{
        user?: AuthUser;
        error?: string;
      }>(res);
      if (!res.ok) {
        if (isExpiredSessionStatus(res.status)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(
            res.status,
            "Failed to update role",
            data?.error,
          ),
        });
        return;
      }
      if (!data?.user) {
        setAdminStatus({
          tone: "error",
          text: "Role update returned an invalid response",
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `Updated ${data.user.username} to ${data.user.role.toUpperCase()}`,
      });
      refreshView();
      await Promise.all([
        loadStaffData(token),
        loadMe(token),
      ]);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while updating role. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleCreateInvite() {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    try {
      const res = await fetch("/api/admin/invites", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({}),
      });
      if (isExpiredSessionStatus(res.status)) {
        clearSession("Your session expired. Please log in again.");
        return;
      }
      if (!res.ok) {
        setAdminStatus({ tone: "error", text: "Failed to create invite code" });
        return;
      }
      const data = await readResponseJson<{ code?: string }>(res);
      setAdminStatus({
        tone: "success",
        text: data?.code ? `Created invite: ${data.code}` : "Invite created",
      });
      await loadStaffData(token);
    } catch {
      setAdminStatus({ tone: "error", text: "Network error while creating invite." });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleRevokeInvite(code: string) {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    try {
      const res = await fetch(`/api/admin/invites/${encodeURIComponent(code)}`, {
        method: "DELETE",
        headers: { Authorization: `Bearer ${token}` },
      });
      if (isExpiredSessionStatus(res.status)) {
        clearSession("Your session expired. Please log in again.");
        return;
      }
      setAdminStatus(
        res.ok
          ? { tone: "success", text: `Revoked invite ${code}` }
          : { tone: "error", text: "Failed to revoke invite code" },
      );
      await loadStaffData(token);
    } catch {
      setAdminStatus({ tone: "error", text: "Network error while revoking invite." });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleIssueResetToken(userId: number, username: string) {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    try {
      const res = await fetch(`/api/admin/users/${userId}/reset-token`, {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      });
      if (isExpiredSessionStatus(res.status)) {
        clearSession("Your session expired. Please log in again.");
        return;
      }
      const data = await readResponseJson<{ token?: string; error?: string }>(res);
      if (!res.ok || !data?.token) {
        setAdminStatus({
          tone: "error",
          text: data?.error ?? "Failed to issue reset token",
        });
        return;
      }
      setIssuedResetToken({ username, token: data.token });
      setAdminStatus({ tone: "success", text: `Issued reset token for ${username}` });
      await loadStaffData(token);
    } catch {
      setAdminStatus({ tone: "error", text: "Network error while issuing reset token." });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleRestrictChange(userId: number, restricted: boolean) {
    if (adminBusy !== null) return;
    setAdminBusy("restrict");
    setAdminStatus({ tone: "info", text: adminBusyLabel("restrict") });
    try {
      const result = await restrictUser(token, userId, restricted);
      if (!result.ok) {
        if (isExpiredSessionStatus(result.error.status ?? 0)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(
            result.error.status ?? 0,
            "Failed to update restriction",
            result.error.message,
          ),
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `${result.data.user.username} is now ${restricted ? "restricted" : "unrestricted"}`,
      });
      refreshView();
      await loadStaffData(token);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while updating restriction. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleBeatmapStatusChange(md5: string, status: number) {
    if (adminBusy !== null) return;
    setAdminBusy("beatmap");
    setAdminStatus({ tone: "info", text: adminBusyLabel("beatmap") });
    try {
      const res = await fetch(`/api/admin/beatmaps/${md5}/status`, {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ status }),
      });
      const data = await readResponseJson<{
        beatmap?: BeatmapRow;
        error?: string;
      }>(res);
      if (!res.ok) {
        if (isExpiredSessionStatus(res.status)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(
            res.status,
            "Failed to update beatmap status",
            data?.error,
          ),
        });
        return;
      }
      if (!data?.beatmap) {
        setAdminStatus({
          tone: "error",
          text: "Beatmap update returned an invalid response",
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `Updated ${data.beatmap.title} status`,
      });
      refreshView();
      await loadStaffData(token);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while updating beatmap status. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleSyncAllBeatmaps() {
    if (adminBusy !== null) return;
    setAdminBusy("sync");
    setAdminStatus({ tone: "info", text: adminBusyLabel("sync") });
    try {
      const res = await fetch("/api/beatmaps/sync", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      });
      const data = await readResponseJson<{
        synced?: number;
        error?: string;
      }>(res);
      if (!res.ok) {
        if (isExpiredSessionStatus(res.status)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(res.status, "Sync failed", data?.error),
        });
        return;
      }
      if (typeof data?.synced !== "number") {
        setAdminStatus({
          tone: "error",
          text: "Beatmap sync returned an invalid response",
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `Synced ${data.synced} beatmap(s) from Bancho`,
      });
      refreshView();
      await loadStaffData(token);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while syncing beatmaps. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  return (
    <>
      <SiteHeader
        stats={stats}
        serverOnline={serverOnline}
        lastUpdated={lastUpdated}
        activeView={activeView}
        selectedPlayerId={selectedPlayerId}
        currentUser={currentUser}
        mode={mode}
        rx={rx}
        refreshing={refreshing}
        boardError={boardError}
        dashboardWarnings={dashboardWarnings}
        dismissedAnnouncement={dismissedAnnouncement}
        avatar={avatar}
        onCloseProfile={closeProfile}
        onNavigate={(view) => {
          setActiveView(view);
          setSelectedPlayerId(null);
          syncUrl(view, null);
        }}
        onOpenProfile={openProfile}
        onRefresh={refreshView}
        onLogout={handleLogout}
        onDismissAnnouncement={setDismissedAnnouncement}
      >
      <div className="layout">
        <main className="main-col">
          {activeView === "beatmap" && mapMd5 ? (
            <BeatmapView
              key={[mapMd5, profileMode, profileRx, refreshRevision].join("-")}
              md5={mapMd5}
              mode={profileMode}
              rx={profileRx}
              onMode={(m, relax) => openMap(mapMd5, m, relax)}
              onOpenDifficulty={(diffMd5, diffMode) =>
                openMap(diffMd5, diffMode, diffMode === 0 && profileRx)
              }
              onPlayer={id => openProfile(id, profileMode, profileRx)}
              viewerToken={currentUser ? token : ""}
              onBack={() => window.history.state?.fromScore ? window.history.back() : closeProfile()}
            />
          ) : activeView === "profile" && selectedPlayerId ? (
            <ProfileView
              profile={profileState.profile}
              onOpenMap={openMap}
              avatar={avatar}
              ownerToken={currentUser && currentUser.id === profileState.profile?.user.id ? token : ""}
              onAvatar={(id, url) => setAvatarUrls(prev => ({ ...prev, [id]: url }))}
              loading={profileState.loading}
              error={profileState.error}
              mode={profileMode}
              rx={profileRx}
              onModeChange={changeProfileMode}
              onClose={closeProfile}
              onRetry={() => void profileRequests.retry()}
              viewerToken={currentUser ? token : ""}
              viewerId={currentUser?.id ?? null}
              onProfileUpdated={(user) => {
                setCurrentUser((prev) => (prev ? { ...prev, ...user } : prev));
                if (selectedPlayerId) {
                  void profileRequests.load(selectedPlayerId, profileMode, {
                    force: true,
                    rx: profileRx,
                  });
                }
              }}
              onAccountDeleted={() => {
                clearSession();
                closeProfile();
              }}
            />
          ) : activeView === "beatmaps" ? (
            <BeatmapBrowser
              refreshRevision={refreshRevision}
              onOpenMap={(md5, mapMode) => openMap(md5, mapMode, false)}
            />
          ) : activeView === "clans" ? (
            <ClansView
              token={currentUser ? token : ""}
              currentUserId={currentUser?.id ?? null}
              refreshRevision={refreshRevision}
              onOpenPlayer={(id) => openProfile(id, 0, false)}
            />
          ) : activeView === "multiplayer" ? (
            <MultiplayerView
              refreshRevision={refreshRevision}
              onOpenPlayer={(id) => openProfile(id, 0, false)}
              onOpenMap={(md5, mapMode) => openMap(md5, mapMode, false)}
            />
          ) : activeView === "connect" ? (
            <>
              <ConnectGuideCard
                command={devserverCmd}
                isStaff={isStaff}
                isOwner={isOwner}
                expandedDefault
              />
              <CommunityPanel stats={stats} />
            </>
          ) : (
            <LeaderboardCard
              mode={mode}
              rx={rx}
              leaderboardCountry={leaderboardCountry}
              leaderboard={leaderboard}
              recentActivity={recentActivity}
              loadingBoard={loadingBoard}
              recentUnavailable={recentUnavailable}
              avatar={avatar}
              onSelectRuleset={(nextMode, nextRx) => {
                // Invalidate the previous request before React runs the next effect.
                dashboardRequestId.current++;
                setLoadedTab(null);
                setMode(nextMode);
                setRx(nextRx);
                syncUrl("overview", null, nextMode, nextRx);
              }}
              onCountryChange={(next) => {
                setLeaderboardCountry(next);
                if (typeof window !== "undefined") {
                  const url = new URL(window.location.href);
                  if (next) url.searchParams.set("country", next);
                  else url.searchParams.delete("country");
                  window.history.replaceState(window.history.state, "", url);
                }
              }}
              onOpenProfile={openProfile}
              onOpenMap={openMap}
            />
          )}

          {isStaff && (
            <StaffPanel
              isOwner={isOwner}
              currentUserId={currentUser?.id ?? null}
              adminUsers={adminUsers}
              auditLog={auditLog}
              onRestrictChange={handleRestrictChange}
              beatmaps={beatmaps}
              adminStatus={adminStatus}
              adminBusy={adminBusy}
              onRoleChange={handleRoleChange}
              onBeatmapStatusChange={handleBeatmapStatusChange}
              onSyncAllBeatmaps={handleSyncAllBeatmaps}
              invites={invites}
              issuedResetToken={issuedResetToken}
              onCreateInvite={handleCreateInvite}
              onRevokeInvite={handleRevokeInvite}
              onIssueResetToken={handleIssueResetToken}
              onDismissResetToken={() => setIssuedResetToken(null)}
              token={token}
              currentAnnouncement={stats?.live_announcement}
              onAnnouncementChanged={() => { fetch("/api/stats").then(r=>r.json()).then(setStats).catch(()=>{}); }}
              onQueueResolved={() => {
                if (token) void loadStaffData(token);
                fetch("/api/stats").then(r=>r.json()).then(setStats).catch(()=>{});
              }}
            />
          )}
        </main>

        <aside className="side-col">
          {!currentUser && (
            <AuthCard
              authTab={authTab}
              username={username}
              email={email}
              password={password}
              country={country}
              inviteCode={inviteCode}
              showResetForm={showResetForm}
              resetToken={resetToken}
              resetNewPassword={resetNewPassword}
              authBusy={authBusy}
              statusMsg={statusMsg}
              stats={stats}
              onTabChange={(tab) => {
                setAuthTab(tab);
                setStatusMsg(null);
              }}
              onUsernameChange={setUsername}
              onEmailChange={setEmail}
              onPasswordChange={setPassword}
              onCountryChange={setCountry}
              onInviteCodeChange={setInviteCode}
              onToggleResetForm={() => setShowResetForm((v) => !v)}
              onResetTokenChange={setResetToken}
              onResetNewPasswordChange={setResetNewPassword}
              onResetSuccess={() => {
                setResetToken("");
                setResetNewPassword("");
                setShowResetForm(false);
              }}
              onStatusMsg={setStatusMsg}
              onSubmit={handleAuthSubmit}
            />
          )}

          {activeView !== "connect" && (
            <ConnectGuideCard command={devserverCmd} isStaff={isStaff} isOwner={isOwner} />
          )}

          <OnlinePlayersCard
            online={online}
            mode={mode}
            avatar={avatar}
            onOpenProfile={(uid, m) => openProfile(uid, m)}
          />

          {currentUser && (
            <FriendsPanel
              token={token}
              avatar={avatar}
              refreshRevision={refreshRevision}
              onOpenPlayer={(uid) => openProfile(uid, mode, rx)}
            />
          )}
          {activeView !== "connect" && <CommunityPanel stats={stats} />}
          <LiveScoreFeed />
        </aside>
      </div>
      </SiteHeader>
    </>
  );
}
