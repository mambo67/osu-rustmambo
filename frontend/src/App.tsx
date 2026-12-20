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
import { ClanTag, CountryChip, RoleBadge } from "./components/Badges";
import { ClansView } from "./components/ClansView";
import { MultiplayerView } from "./components/MultiplayerView";
import { CommunityPanel } from "./components/CommunityPanel";
import { ConnectGuideCard } from "./components/ConnectGuideCard";
import { BeatmapBrowser } from "./components/BeatmapBrowser";
import { BeatmapView } from "./components/BeatmapView";
import { PlayerSearch } from "./components/PlayerSearch";
import { FriendsPanel } from "./components/FriendsPanel";
import { ProfileView } from "./components/ProfileView";
import { ScoreCard } from "./components/ScoreCard";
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
import {
  buildDevserverCommand,
  formatEligibleAccuracy,
  formatLeaderboardRank,
  formatScoreNumber,
  hasRankedActivity,
  resolveRulesetTab,
  RULESET_TABS,
} from "./utils";

type ViewTab = "beatmap" | "beatmaps" | "overview" | "profile" | "connect" | "clans" | "multiplayer";

interface InitialRoute {
  tab: ViewTab;
  md5?: string;
  playerId: number | null;
  mode: number;
  rx: boolean;
  country: string;
}

const POPULAR_COUNTRIES = [
  "TH", "JP", "US", "KR", "CN", "TW", "ID", "PH", "MY", "SG",
  "VN", "GB", "DE", "FR", "BR", "RU", "AU", "CA",
];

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
      <header className="site-nav">
        <div className="topbar">
          <div className="brand">
            <button
              type="button"
              className="logo logo-btn"
              onClick={() => {
                closeProfile();
              }}
              title="Go to homepage"
            >
              osu!
            </button>
            <div>
              <div className="brand-title-row">
                <h1 className="brand-title">{stats?.server_name ?? "osu!RustMambo"}</h1>
                <span
                  className={`health-pill ${
                    serverOnline === null ? "pending" : serverOnline ? "online" : "offline"
                  }`}
                  title="Live HTTP API status (/api/health)"
                >
                  <span className="health-dot" />
                  {serverOnline === null
                    ? "Checking..."
                    : serverOnline
                      ? "Online"
                      : "Offline"}
                </span>
              </div>
              <div className="muted brand-subtitle">
                osu!stable Private Server &bull; Replay Simulation &amp; rosu-pp
              </div>
            </div>
          </div>

          <PlayerSearch avatar={avatar} onSelect={id => openProfile(id, 0, false)} />
          <nav className="nav-actions" aria-label="Primary navigation">
            <button
              type="button"
              className={`btn nav-btn ${activeView === "overview" ? "active" : ""}`}
              onClick={() => {
                closeProfile();
              }}
            >
              Leaderboard
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "beatmaps" || activeView === "beatmap" ? "active" : ""}`}
              onClick={() => {
                setActiveView("beatmaps");
                setSelectedPlayerId(null);
                syncUrl("beatmaps", null);
              }}
            >
              Beatmaps
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "clans" ? "active" : ""}`}
              onClick={() => {
                setActiveView("clans");
                setSelectedPlayerId(null);
                syncUrl("clans", null);
              }}
            >
              Clans
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "multiplayer" ? "active" : ""}`}
              onClick={() => {
                setActiveView("multiplayer");
                setSelectedPlayerId(null);
                syncUrl("multiplayer", null);
              }}
            >
              Multiplayer
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "connect" ? "active" : ""}`}
              onClick={() => {
                setActiveView("connect");
                setSelectedPlayerId(null);
                syncUrl("connect", null);
              }}
            >
              How to Connect
            </button>
            {currentUser && (
              <button
                type="button"
                className={`btn nav-btn ${
                  activeView === "profile" && selectedPlayerId === currentUser.id ? "active" : ""
                }`}
                onClick={() => openProfile(currentUser.id, mode, rx)}
              >
                <img className="avatar-xs" src={avatar(currentUser.id)} alt="" />
                {currentUser.username}
                <RoleBadge role={currentUser.role} />
              </button>
            )}
            <button
              type="button"
              className="btn nav-btn"
              onClick={refreshView}
              disabled={refreshing}
            >
              {refreshing ? "Refreshing..." : "Refresh"}
            </button>
            {currentUser && (
              <button type="button" className="btn nav-btn" onClick={handleLogout}>
                Logout
              </button>
            )}
          </nav>
        </div>
      </header>

      <div className="container">
        {(() => {
          const liveAnnouncement = stats?.live_announcement?.trim() ?? "";
          if (!liveAnnouncement || liveAnnouncement === dismissedAnnouncement) {
            return null;
          }
          return (
            <div className="announcement-banner" role="status" aria-live="polite">
              <span className="announcement-text">{liveAnnouncement}</span>
              <button
                type="button"
                className="announcement-dismiss"
                aria-label="Dismiss announcement"
                onClick={() => setDismissedAnnouncement(liveAnnouncement)}
              >
                ×
              </button>
            </div>
          );
        })()}
        <section className="status-section" aria-label="Server status overview">
          <div className="server-strip">
            <div className="strip-item">
              <span className="strip-label">Server</span>
              <strong
                className={`status-indicator ${
                  serverOnline === null ? "pending" : serverOnline ? "online" : "offline"
                }`}
              >
                {serverOnline === null ? "..." : serverOnline ? "Online" : "Offline"}
              </strong>
              <span className="strip-sub muted">
                {lastUpdated ? `Updated ${lastUpdated}` : "30s poll"}
              </span>
            </div>
            <div className="strip-item">
              <span className="strip-label">Online</span>
              <strong className="num">{stats ? formatScoreNumber(stats.online_users) : "--"}</strong>
              <span className="strip-sub muted">Bancho</span>
            </div>
            <div className="strip-item">
              <span className="strip-label">Players</span>
              <strong className="num">{stats ? formatScoreNumber(stats.registered_users) : "--"}</strong>
              <span className="strip-sub muted">Registered</span>
            </div>
            <div className="strip-item">
              <span className="strip-label">Scores</span>
              <strong className="num">{stats ? formatScoreNumber(stats.total_scores) : "--"}</strong>
              <span className="strip-sub muted">Submitted</span>
            </div>
            <div className="strip-item">
              <span className="strip-label">Beatmaps</span>
              <strong className="num">{stats ? formatScoreNumber(stats.total_beatmaps) : "--"}</strong>
              <span className="strip-sub muted">Cached</span>
            </div>
          </div>

        {boardError && (
          <div className="msg err error-banner" role="alert">
            <span>{boardError}</span>
            <button type="button" className="btn btn-sm" onClick={refreshView}>
              Retry
            </button>
          </div>
        )}

        {dashboardWarnings.length > 0 && (
          <div className="notice-banner partial-warning" role="status">
            <strong>Some server data is unavailable:</strong>
            <ul>
              {dashboardWarnings.map((warning) => (
                <li key={warning}>{warning}</li>
              ))}
            </ul>
          </div>
        )}
      </section>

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
            <>
              <section className="card">
                <div className="section-head" style={{ marginBottom: 12 }}>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18 }}>
                      {activeTab.isRelax ? "osu!standard (RX) Leaderboard" : "Global Leaderboard"}
                    </h2>
                    <div className="muted">
                      {activeTab.isRelax
                        ? "Isolated Relax PP & score ranking from cursor-simulated RX plays"
                        : "Ranked strictly from verified ranking-eligible plays"}
                    </div>
                  </div>
                </div>

                <div className="tabs" role="tablist" aria-label="Game mode selector">
                  {RULESET_TABS.map((t) => {
                    const isSelected = mode === t.mode && rx === t.rx;
                    return (
                      <button
                        type="button"
                        role="tab"
                        aria-selected={isSelected}
                        key={t.key}
                        className={`btn ${isSelected ? "active" : ""} ${t.isRelax ? "tab-rx" : ""}`}
                        onClick={() => {
                          if (isSelected) return;
                          // Invalidate the previous request before React runs the next effect.
                          dashboardRequestId.current++;
                          setLoadedTab(null);
                          setMode(t.mode);
                          setRx(t.rx);
                          syncUrl("overview", null, t.mode, t.rx);
                        }}
                      >
                        {t.label}
                        {t.isRelax && <span className="mode-relax-pill">{t.statusTag}</span>}
                        {t.experimental && <span className="mode-beta-pill">{t.statusTag}</span>}
                      </button>
                    );
                  })}
                </div>

                {activeTab.isRelax && (
                  <div className="notice-banner" style={{ marginBottom: 14 }}>
                    <strong>{activeTab.label}:</strong> Standalone Relax leaderboard separated from
                    Vanilla stats. Scores require <code>MOD_RELAX</code> with valid cursor
                    reachability simulation (<code>cursor_simulated</code>) and are weighted using{" "}
                    <code>rosu-pp</code> Relax PP.
                  </div>
                )}

                {activeTab.experimental && (
                  <div className="notice-banner" style={{ marginBottom: 14 }}>
                    <strong>
                      {activeTab.label} ({activeTab.statusTag}):
                    </strong>{" "}
                    Full replay simulation applies to <code>osu!standard</code> only (
                    <code>simulated_verified</code>), while Relax uses <code>cursor_simulated</code>{" "}
                    on the RX board. Verification in this mode currently checks LZMA/.osr structure
                    (<code>structural_only</code>): plays are saved in history as unranked and do
                    not count toward competitive leaderboards until frame simulation is added.
                  </div>
                )}

                <div className="leaderboard-filter">
                  <label>
                    <span className="muted">Country</span>
                    <select
                      aria-label="Leaderboard country"
                      value={leaderboardCountry}
                      onChange={(e) => {
                        const next = e.target.value;
                        setLeaderboardCountry(next);
                        if (typeof window !== "undefined") {
                          const url = new URL(window.location.href);
                          if (next) url.searchParams.set("country", next);
                          else url.searchParams.delete("country");
                          window.history.replaceState(window.history.state, "", url);
                        }
                      }}
                    >
                      <option value="">All Countries</option>
                      {[
                        ...new Set([
                          ...POPULAR_COUNTRIES,
                          ...leaderboard.map((row) => row.country?.toUpperCase()),
                          leaderboardCountry,
                        ]),
                      ]
                        .filter((code): code is string =>
                          Boolean(code && /^[A-Z]{2}$/.test(code) && code !== "XX"),
                        )
                        .sort()
                        .map((code) => (
                          <option key={code} value={code}>
                            {code}
                          </option>
                        ))}
                    </select>
                  </label>
                  {leaderboardCountry && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => {
                        setLeaderboardCountry("");
                        if (typeof window !== "undefined") {
                          const url = new URL(window.location.href);
                          url.searchParams.delete("country");
                          window.history.replaceState(window.history.state, "", url);
                        }
                      }}
                    >
                      Reset
                    </button>
                  )}
                </div>

                {loadingBoard ? (
                  <div className="skeleton-stack" aria-label="Loading leaderboard">
                    <div className="skeleton skeleton-row" />
                    <div className="skeleton skeleton-row" />
                    <div className="skeleton skeleton-row" />
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table>
                      <thead>
                        <tr>
                          <th>#</th>
                          <th>Player</th>
                          <th>PP</th>
                          <th>Acc</th>
                          <th className="hide-mobile">Ranked Score</th>
                          <th>Plays</th>
                        </tr>
                      </thead>
                      <tbody>
                        {leaderboard.length === 0 ? (
                          <tr>
                            <td colSpan={6}>
                              <div className="empty-state">
                                No ranked players in {activeTab.label} yet — register an account
                                and submit a score!
                              </div>
                            </td>
                          </tr>
                        ) : (
                          leaderboard.map((row) => {
                            const eligible = hasRankedActivity(
                              row.ranked_score,
                              row.pp,
                              row.rank,
                              row.ranking_eligible,
                            );
                            const rankClass =
                              eligible && row.rank && row.rank <= 3 ? `rank-${row.rank}` : "";
                            return (
                              <tr key={row.user_id} className={eligible ? "" : "row-unranked"}>
                                <td>
                                  <span className={eligible ? `rank-num ${rankClass}` : "unranked-pill"}>
                                    {formatLeaderboardRank(
                                      row.rank,
                                      row.ranked_score,
                                      row.pp,
                                      row.ranking_eligible,
                                    )}
                                  </span>
                                </td>
                                <td>
                                  <div className="player-cell">
                                    <img
                                      className="avatar-xs"
                                      src={avatar(row.user_id)}
                                      alt=""
                                      width={24}
                                      height={24}
                                    />
                                    <CountryChip code={row.country} />
                                    <ClanTag tag={row.clan_tag} />
                                    <button
                                      type="button"
                                      className="link-btn"
                                      onClick={() => openProfile(row.user_id, mode, rx)}
                                    >
                                      <strong>{row.username}</strong>
                                    </button>
                                    <RoleBadge role={row.role} />
                                  </div>
                                </td>
                                <td className="num">
                                  {eligible
                                    ? `${row.pp.toFixed(row.pp < 10 ? 2 : 0)}pp`
                                    : "--"}
                                </td>
                                <td className="num">
                                  {formatEligibleAccuracy(
                                    row.accuracy,
                                    row.ranked_score,
                                    row.pp,
                                    row.rank,
                                    row.ranking_eligible,
                                  )}
                                </td>
                                <td className="hide-mobile num">
                                  {eligible ? formatScoreNumber(row.ranked_score) : "--"}
                                </td>
                                <td className="num">{formatScoreNumber(row.playcount)}</td>
                              </tr>
                            );
                          })
                        )}
                      </tbody>
                    </table>
                  </div>
                )}
              </section>

              <section className="card">
                <div className="section-head" style={{ marginBottom: 12 }}>
                  <div>
                    <h2 style={{ margin: 0, fontSize: 18 }}>
                      {activeTab.isRelax
                        ? "Recent Eligible Relax Scores"
                        : "Recent Eligible Scores"}
                    </h2>
                    <div className="muted">
                      {activeTab.isRelax
                        ? "Latest 5 cursor-simulated osu!standard (RX) plays across the server"
                        : "Latest 5 verified public plays across the server"}
                    </div>
                  </div>
                </div>

                {loadingBoard ? (
                  <div className="skeleton-stack" aria-label="Loading recent scores">
                    <div className="skeleton skeleton-row" />
                    <div className="skeleton skeleton-row" />
                  </div>
                ) : recentUnavailable ? (
                  <div className="empty-state">
                    Recent scores are unavailable on this server version. Leaderboard and player
                    profiles remain available.
                  </div>
                ) : recentActivity.length === 0 ? (
                  <div className="empty-state">
                    No ranking-eligible plays have been submitted yet. Connect osu!stable and set
                    the first verified score!
                  </div>
                ) : (
                  <div className="score-list">
                    {recentActivity.map((item) => (
                      <ScoreCard
                        onOpenMap={openMap}
                        key={item.id}
                        score={item}
                        onOpenPlayer={(uid) => openProfile(uid, item.mode, activeTab.isRelax)}
                      />
                    ))}
                  </div>
                )}
              </section>
            </>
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
            <section className="card">
              <div className="tabs">
                <button
                  type="button"
                  className={`btn ${authTab === "login" ? "active" : ""}`}
                  onClick={() => {
                    setAuthTab("login");
                    setStatusMsg(null);
                  }}
                >
                  Login
                </button>
                <button
                  type="button"
                  className={`btn ${authTab === "register" ? "active" : ""}`}
                  onClick={() => {
                    setAuthTab("register");
                    setStatusMsg(null);
                  }}
                >
                  Register
                </button>
              </div>

              <form className="form" onSubmit={handleAuthSubmit}>
                <input
                  placeholder="Username"
                  autoComplete="username"
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  required
                />
                {authTab === "register" && (
                  <input
                    type="email"
                    placeholder="Email"
                    autoComplete="email"
                    value={email}
                    onChange={(e) => setEmail(e.target.value)}
                    required
                  />
                )}
                <input
                  type="password"
                  placeholder={
                    authTab === "register" ? "Password (at least 8 characters)" : "Password"
                  }
                  minLength={authTab === "register" ? 8 : undefined}
                  autoComplete={authTab === "register" ? "new-password" : "current-password"}
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  required
                />
                {authTab === "register" && stats?.require_invite && (
                  <input
                    placeholder="Invite Code"
                    value={inviteCode}
                    onChange={(e) => setInviteCode(e.target.value)}
                    required
                  />
                )}
                {authTab === "register" && (
                  <input
                    placeholder="Country (e.g. TH)"
                    maxLength={2}
                    value={country}
                    onChange={(e) => setCountry(e.target.value.toUpperCase())}
                  />
                )}
                <button className="btn primary" type="submit" disabled={authBusy}>
                  {authBusy
                    ? "Submitting..."
                    : authTab === "login"
                      ? "Login"
                      : "Create Account"}
                </button>
                {statusMsg && (
                  <div className={`msg ${statusMsg.ok ? "ok" : "err"}`}>{statusMsg.text}</div>
                )}
              </form>
              {authTab === "login" && (
                <div style={{ marginTop: 10 }}>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setShowResetForm((v) => !v)}
                  >
                    {showResetForm ? "Hide password reset" : "Reset password with token"}
                  </button>
                  {showResetForm && (
                    <form
                      className="form"
                      style={{ marginTop: 8 }}
                      onSubmit={async (e) => {
                        e.preventDefault();
                        const res = await fetch("/api/auth/reset-password", {
                          method: "POST",
                          headers: { "Content-Type": "application/json" },
                          body: JSON.stringify({
                            token: resetToken,
                            new_password: resetNewPassword,
                          }),
                        });
                        const data = await readResponseJson<{ error?: string }>(res);
                        if (res.ok) {
                          setResetToken("");
                          setResetNewPassword("");
                          setShowResetForm(false);
                          setStatusMsg({ ok: true, text: "Password reset. Please log in." });
                        } else {
                          setStatusMsg({
                            ok: false,
                            text: data?.error ?? "Reset failed.",
                          });
                        }
                      }}
                    >
                      <input
                        placeholder="Reset token"
                        value={resetToken}
                        onChange={(e) => setResetToken(e.target.value)}
                        required
                      />
                      <input
                        type="password"
                        placeholder="New password (8–128 chars)"
                        value={resetNewPassword}
                        onChange={(e) => setResetNewPassword(e.target.value)}
                        required
                      />
                      <button className="btn" type="submit">
                        Apply new password
                      </button>
                    </form>
                  )}
                </div>
              )}
            </section>
          )}

          {activeView !== "connect" && (
            <ConnectGuideCard command={devserverCmd} isStaff={isStaff} isOwner={isOwner} />
          )}

          <section className="card">
            <div className="section-head" style={{ marginBottom: 10 }}>
              <h2 style={{ margin: 0, fontSize: 18 }}>Online Players ({online.length})</h2>
            </div>
            {online.length === 0 ? (
              <div className="empty-state">
                No players are currently connected on Bancho. Server is online and ready for{" "}
                <code>osu!stable</code> logins.
              </div>
            ) : (
              <ul className="online-list">
                {online.map((p) => (
                  <li key={p.user_id} className="online-item">
                    <div className="player-cell">
                      <img
                        className="avatar-xs"
                        src={avatar(p.user_id)}
                        alt=""
                        width={22}
                        height={22}
                      />
                      <CountryChip code={p.country} />
                      <button
                        type="button"
                        className="link-btn"
                        onClick={() => openProfile(p.user_id, mode)}
                      >
                        <strong>{p.username}</strong>
                      </button>
                      <RoleBadge role={p.role} />
                    </div>
                    <span className="muted">{p.info_text || "Idle"}</span>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {currentUser && (
            <FriendsPanel
              token={token}
              avatar={avatar}
              refreshRevision={refreshRevision}
              onOpenPlayer={(uid) => openProfile(uid, mode, rx)}
            />
          )}
          {activeView !== "connect" && <CommunityPanel stats={stats} />}
        </aside>
      </div>
    </div>
    </>
  );
}
