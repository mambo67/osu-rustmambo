import { FormEvent, useCallback, useEffect, useState } from "react";

import { CountryChip, RoleBadge } from "./components/Badges";
import { CommunityPanel } from "./components/CommunityPanel";
import { ConnectGuideCard } from "./components/ConnectGuideCard";
import { ProfileView } from "./components/ProfileView";
import { ScoreCard } from "./components/ScoreCard";
import { StaffPanel } from "./components/StaffPanel";
import type {
  AuthUser,
  BeatmapRow,
  LeaderboardRow,
  OnlinePlayer,
  RecentScoreActivity,
  RoleName,
  ServerStats,
  UserProfile,
} from "./types";
import {
  buildDevserverCommand,
  formatEligibleAccuracy,
  formatLeaderboardRank,
  formatScoreNumber,
  hasRankedActivity,
  MODES,
} from "./utils";

type ViewTab = "overview" | "profile" | "connect";

function readInitialRoute(): { tab: ViewTab; playerId: number | null } {
  if (typeof window === "undefined") return { tab: "overview", playerId: null };
  const params = new URLSearchParams(window.location.search);
  const playerParam = params.get("player");
  if (playerParam) {
    const id = Number(playerParam);
    if (Number.isInteger(id) && id > 0) {
      return { tab: "profile", playerId: id };
    }
  }
  if (params.get("view") === "connect") {
    return { tab: "connect", playerId: null };
  }
  return { tab: "overview", playerId: null };
}

export default function App() {
  const initialRoute = readInitialRoute();

  const [activeView, setActiveView] = useState<ViewTab>(initialRoute.tab);
  const [selectedPlayerId, setSelectedPlayerId] = useState<number | null>(
    initialRoute.playerId,
  );

  const [stats, setStats] = useState<ServerStats | null>(null);
  const [serverOnline, setServerOnline] = useState<boolean | null>(null);
  const [lastUpdated, setLastUpdated] = useState<string | null>(null);
  const [mode, setMode] = useState(0);

  const [leaderboard, setLeaderboard] = useState<LeaderboardRow[]>([]);
  const [online, setOnline] = useState<OnlinePlayer[]>([]);
  const [recentActivity, setRecentActivity] = useState<RecentScoreActivity[]>([]);
  const [loadingBoard, setLoadingBoard] = useState<boolean>(true);
  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [boardError, setBoardError] = useState<string | null>(null);

  const [profile, setProfile] = useState<UserProfile | null>(null);
  const [profileLoading, setProfileLoading] = useState<boolean>(false);
  const [profileError, setProfileError] = useState<string | null>(null);

  const [token, setToken] = useState<string>(() => localStorage.getItem("osu_aio_token") || "");
  const [currentUser, setCurrentUser] = useState<AuthUser | null>(null);
  const [authTab, setAuthTab] = useState<"login" | "register">("login");

  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [country, setCountry] = useState("TH");
  const [authBusy, setAuthBusy] = useState(false);
  const [statusMsg, setStatusMsg] = useState<{ ok: boolean; text: string } | null>(null);

  const [adminUsers, setAdminUsers] = useState<AuthUser[]>([]);
  const [beatmaps, setBeatmaps] = useState<BeatmapRow[]>([]);
  const [adminMsg, setAdminMsg] = useState<string | null>(null);

  const isStaff = currentUser?.role === "owner" || currentUser?.role === "admin";
  const isOwner = currentUser?.role === "owner";
  const activeMode = MODES.find((m) => m.id === mode) ?? MODES[0];

  const devserverCmd = buildDevserverCommand(
    stats?.domain,
    typeof window !== "undefined" ? window.location.host : undefined,
  );

  function syncUrl(tab: ViewTab, playerId: number | null) {
    if (typeof window === "undefined") return;
    const url = new URL(window.location.href);
    url.searchParams.delete("player");
    url.searchParams.delete("view");
    if (tab === "profile" && playerId) {
      url.searchParams.set("player", String(playerId));
    } else if (tab === "connect") {
      url.searchParams.set("view", "connect");
    }
    window.history.pushState({}, "", url.toString());
  }

  const refreshData = useCallback(async (selectedMode: number, silent = false) => {
    if (!silent) {
      setRefreshing(true);
    }
    setBoardError(null);
    try {
      const [hRes, sRes, lRes, oRes, rRes] = await Promise.all([
        fetch("/api/health"),
        fetch("/api/stats"),
        fetch(`/api/leaderboard?mode=${selectedMode}&limit=50`),
        fetch("/api/online"),
        fetch("/api/scores/recent?limit=5"),
      ]);

      setServerOnline(hRes.ok);
      if (!sRes.ok || !lRes.ok || !oRes.ok) {
        throw new Error(`API returned status ${sRes.status}/${lRes.status}/${oRes.status}`);
      }

      const [sJson, lJson, oJson, rJson] = await Promise.all([
        sRes.json(),
        lRes.json(),
        oRes.json(),
        rRes.ok ? rRes.json() : Promise.resolve([]),
      ]);

      setStats(sJson);
      setLeaderboard(lJson);
      setOnline(oJson);
      setRecentActivity(rJson);
      setLastUpdated(new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" }));
    } catch (err) {
      setServerOnline(false);
      setBoardError(err instanceof Error ? err.message : "Unable to reach server API");
    } finally {
      setLoadingBoard(false);
      setRefreshing(false);
    }
  }, []);

  const loadMe = useCallback(async (activeToken: string) => {
    if (!activeToken) {
      setCurrentUser(null);
      return;
    }
    try {
      const res = await fetch("/api/auth/me", {
        headers: { Authorization: `Bearer ${activeToken}` },
      });
      if (res.ok) {
        const data = await res.json();
        setCurrentUser(data.user);
      } else {
        localStorage.removeItem("osu_aio_token");
        setToken("");
        setCurrentUser(null);
      }
    } catch {
      // Keep token on transient network outage
    }
  }, []);

  const loadStaffData = useCallback(async (activeToken: string) => {
    if (!activeToken) return;
    try {
      const [uRes, bRes] = await Promise.all([
        fetch("/api/admin/users", {
          headers: { Authorization: `Bearer ${activeToken}` },
        }),
        fetch("/api/beatmaps"),
      ]);
      if (uRes.ok) setAdminUsers(await uRes.json());
      if (bRes.ok) setBeatmaps(await bRes.json());
    } catch {
      // Ignore transient staff panel error
    }
  }, []);

  const fetchProfile = useCallback(async (userId: number, selectedMode: number) => {
    setProfileLoading(true);
    setProfileError(null);
    try {
      const res = await fetch(`/api/users/${userId}?mode=${selectedMode}`);
      if (!res.ok) {
        const body = await res.json().catch(() => ({}));
        throw new Error(body.error || `HTTP ${res.status}`);
      }
      setProfile(await res.json());
    } catch (err) {
      setProfileError(err instanceof Error ? err.message : "Failed to load profile");
    } finally {
      setProfileLoading(false);
    }
  }, []);

  function openProfile(userId: number, selectedMode = mode) {
    setSelectedPlayerId(userId);
    setActiveView("profile");
    syncUrl("profile", userId);
    fetchProfile(userId, selectedMode);
  }

  function closeProfile() {
    setActiveView("overview");
    setSelectedPlayerId(null);
    setProfile(null);
    setProfileError(null);
    syncUrl("overview", null);
  }

  useEffect(() => {
    refreshData(mode);
    if (selectedPlayerId) {
      fetchProfile(selectedPlayerId, mode);
    }
  }, [mode, selectedPlayerId, refreshData, fetchProfile]);

  useEffect(() => {
    const id = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        refreshData(mode, true);
      }
    }, 30_000);
    return () => window.clearInterval(id);
  }, [mode, refreshData]);

  useEffect(() => {
    const onPopState = () => {
      const r = readInitialRoute();
      setActiveView(r.tab);
      setSelectedPlayerId(r.playerId);
      if (!r.playerId) {
        setProfile(null);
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
          ? { username, email, password, country }
          : { username, password };

      const res = await fetch(endpoint, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      });
      const data = await res.json();
      if (!res.ok) {
        setStatusMsg({ ok: false, text: data.error || "Authentication failed" });
        return;
      }

      if (data.token) {
        localStorage.setItem("osu_aio_token", data.token);
        setToken(data.token);
        setCurrentUser(data.user);
      }
      setStatusMsg({
        ok: true,
        text: data.message || `Logged in as ${data.user?.username ?? username}`,
      });
      setUsername("");
      setEmail("");
      setPassword("");
      refreshData(mode, true);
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
    localStorage.removeItem("osu_aio_token");
    setToken("");
    setCurrentUser(null);
    setAdminMsg(null);
  }

  async function handleRoleChange(userId: number, role: RoleName) {
    setAdminMsg(null);
    const res = await fetch(`/api/admin/users/${userId}/role`, {
      method: "PATCH",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({ role }),
    });
    const data = await res.json();
    if (!res.ok) {
      setAdminMsg(data.error || "Failed to update role");
      return;
    }
    setAdminMsg(`Updated ${data.user.username} to ${data.user.role.toUpperCase()}`);
    await Promise.all([loadStaffData(token), refreshData(mode, true), loadMe(token)]);
  }

  async function handleBeatmapStatusChange(md5: string, status: number) {
    setAdminMsg(null);
    const res = await fetch(`/api/admin/beatmaps/${md5}/status`, {
      method: "PATCH",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${token}`,
      },
      body: JSON.stringify({ status }),
    });
    const data = await res.json();
    if (!res.ok) {
      setAdminMsg(data.error || "Failed to update beatmap status");
      return;
    }
    setAdminMsg(`Updated ${data.beatmap.title} status`);
    loadStaffData(token);
  }

  async function handleSyncAllBeatmaps() {
    setAdminMsg("Syncing beatmaps with Bancho...");
    const res = await fetch("/api/beatmaps/sync", {
      method: "POST",
      headers: { Authorization: `Bearer ${token}` },
    });
    const data = await res.json();
    if (!res.ok) {
      setAdminMsg(data.error || "Sync failed");
      return;
    }
    setAdminMsg(`Synced ${data.synced} beatmap(s) from Bancho`);
    loadStaffData(token);
  }

  return (
    <div className="container">
      <header className="topbar">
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
              <h1 style={{ margin: 0, fontSize: 22 }}>{stats?.server_name ?? "osu!RustMambo"}</h1>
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
                    ? "Server Online"
                    : "Server Offline"}
              </span>
            </div>
            <div className="muted">
              All-in-One Rust osu!stable Community Portal &bull; Replay Simulation &amp; rosu-pp
            </div>
          </div>
        </div>

        <nav className="nav-actions" aria-label="Primary navigation">
          <button
            type="button"
            className={`btn ${activeView === "overview" ? "active" : ""}`}
            onClick={() => {
              closeProfile();
            }}
          >
            Leaderboard
          </button>
          <button
            type="button"
            className={`btn ${activeView === "connect" ? "active" : ""}`}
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
              className={`btn ${
                activeView === "profile" && selectedPlayerId === currentUser.id ? "active" : ""
              }`}
              onClick={() => openProfile(currentUser.id, mode)}
            >
              {currentUser.username}
              <RoleBadge role={currentUser.role} />
            </button>
          )}
          <button
            type="button"
            className="btn"
            onClick={() => refreshData(mode)}
            disabled={refreshing}
          >
            {refreshing ? "Refreshing..." : "Refresh"}
          </button>
          {currentUser && (
            <button type="button" className="btn" onClick={handleLogout}>
              Logout
            </button>
          )}
        </nav>
      </header>

      <section className="status-section" aria-label="Server status overview">
        <div className="grid-stats">
          <div className="card stat-card">
            <div className="muted">Server Status</div>
            <div className="stat-value stat-status">
              <span
                className={`status-indicator ${
                  serverOnline === null ? "pending" : serverOnline ? "online" : "offline"
                }`}
              >
                {serverOnline === null ? "..." : serverOnline ? "Online" : "Offline"}
              </span>
            </div>
            <div className="stat-sub muted">
              {lastUpdated ? `Updated ${lastUpdated}` : "Polling every 30s"}
            </div>
          </div>
          <div className="card stat-card">
            <div className="muted">Online Players</div>
            <div className="stat-value">{stats ? formatScoreNumber(stats.online_users) : "--"}</div>
            <div className="stat-sub muted">Active on Bancho</div>
          </div>
          <div className="card stat-card">
            <div className="muted">Registered Users</div>
            <div className="stat-value">
              {stats ? formatScoreNumber(stats.registered_users) : "--"}
            </div>
            <div className="stat-sub muted">Verified accounts</div>
          </div>
          <div className="card stat-card">
            <div className="muted">Submitted Scores</div>
            <div className="stat-value">{stats ? formatScoreNumber(stats.total_scores) : "--"}</div>
            <div className="stat-sub muted">All recorded plays</div>
          </div>
          <div className="card stat-card">
            <div className="muted">Cached Beatmaps</div>
            <div className="stat-value">
              {stats ? formatScoreNumber(stats.total_beatmaps) : "--"}
            </div>
            <div className="stat-sub muted">Mirrored .osu files</div>
          </div>
        </div>

        {boardError && (
          <div className="msg err error-banner" role="alert">
            <span>Could not refresh server data: {boardError}</span>
            <button type="button" className="btn btn-sm" onClick={() => refreshData(mode)}>
              Retry
            </button>
          </div>
        )}
      </section>

      <div className="layout">
        <main className="main-col">
          {activeView === "profile" && selectedPlayerId ? (
            <ProfileView
              profile={profile}
              loading={profileLoading}
              error={profileError}
              mode={mode}
              onModeChange={setMode}
              onClose={closeProfile}
              onRetry={() => fetchProfile(selectedPlayerId, mode)}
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
                    <h2 style={{ margin: 0, fontSize: 18 }}>Global Leaderboard</h2>
                    <div className="muted">
                      Ranked strictly from verified ranking-eligible plays
                    </div>
                  </div>
                </div>

                <div className="tabs" role="tablist" aria-label="Game mode selector">
                  {MODES.map((m) => (
                    <button
                      type="button"
                      role="tab"
                      aria-selected={mode === m.id}
                      key={m.id}
                      className={`btn ${mode === m.id ? "active" : ""}`}
                      onClick={() => setMode(m.id)}
                    >
                      {m.label}
                      {m.experimental && <span className="mode-beta-pill">{m.statusTag}</span>}
                    </button>
                  ))}
                </div>

                {activeMode.experimental && (
                  <div className="notice-banner" style={{ marginBottom: 14 }}>
                    <strong>{activeMode.label} ({activeMode.statusTag}):</strong> Full replay
                    simulation applies to <code>osu!standard</code> only. Verification in this mode
                    currently checks LZMA/.osr structure (<code>structural_only</code>) and should
                    not be treated as fully anti-cheat verified.
                  </div>
                )}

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
                                No ranked players in {activeMode.label} yet — register an account
                                and submit a score!
                              </div>
                            </td>
                          </tr>
                        ) : (
                          leaderboard.map((row) => {
                            const eligible = hasRankedActivity(row.ranked_score, row.pp);
                            return (
                              <tr key={row.user_id} className={eligible ? "" : "row-unranked"}>
                                <td>
                                  <span className={eligible ? "rank-num" : "unranked-pill"}>
                                    {formatLeaderboardRank(row.rank, row.ranked_score, row.pp)}
                                  </span>
                                </td>
                                <td>
                                  <div className="player-cell">
                                    <img
                                      className="avatar-xs"
                                      src={`/a/${row.user_id}`}
                                      alt=""
                                      width={24}
                                      height={24}
                                    />
                                    <CountryChip code={row.country} />
                                    <button
                                      type="button"
                                      className="link-btn"
                                      onClick={() => openProfile(row.user_id, mode)}
                                    >
                                      <strong>{row.username}</strong>
                                    </button>
                                    <RoleBadge role={row.role} />
                                  </div>
                                </td>
                                <td>
                                  {eligible
                                    ? `${row.pp.toFixed(row.pp < 10 ? 2 : 0)}pp`
                                    : "--"}
                                </td>
                                <td>
                                  {formatEligibleAccuracy(
                                    row.accuracy,
                                    row.ranked_score,
                                    row.pp,
                                  )}
                                </td>
                                <td className="hide-mobile">
                                  {eligible ? formatScoreNumber(row.ranked_score) : "--"}
                                </td>
                                <td>{formatScoreNumber(row.playcount)}</td>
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
                    <h2 style={{ margin: 0, fontSize: 18 }}>Recent Eligible Scores</h2>
                    <div className="muted">
                      Latest 5 verified public plays across the server
                    </div>
                  </div>
                </div>

                {loadingBoard ? (
                  <div className="skeleton-stack" aria-label="Loading recent scores">
                    <div className="skeleton skeleton-row" />
                    <div className="skeleton skeleton-row" />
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
                        key={item.id}
                        score={item}
                        onOpenPlayer={(uid) => openProfile(uid, item.mode)}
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
              adminUsers={adminUsers}
              beatmaps={beatmaps}
              adminMsg={adminMsg}
              onRoleChange={handleRoleChange}
              onBeatmapStatusChange={handleBeatmapStatusChange}
              onSyncAllBeatmaps={handleSyncAllBeatmaps}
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
                  placeholder="Password"
                  autoComplete={authTab === "register" ? "new-password" : "current-password"}
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  required
                />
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
                        src={`/a/${p.user_id}`}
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

          {activeView !== "connect" && <CommunityPanel stats={stats} />}
        </aside>
      </div>
    </div>
  );
}
