import { FormEvent, useEffect, useState } from "react";

type RoleName = "owner" | "admin" | "mod" | "bat" | "supporter" | "player";

interface AuthUser {
  id: number;
  username: string;
  email: string;
  country: string;
  privileges: number;
  role: RoleName;
}

interface ServerStats {
  server_name: string;
  online_users: number;
  registered_users: number;
  total_scores: number;
  total_beatmaps: number;
  registration_enabled: boolean;
}

interface LeaderboardRow {
  rank: number;
  user_id: number;
  username: string;
  country: string;
  role: RoleName;
  pp: number;
  accuracy: number;
  playcount: number;
}

interface OnlinePlayer {
  user_id: number;
  username: string;
  country: string;
  role: RoleName;
  info_text: string;
  pp: number;
}

interface UserScoreEntry {
  id: number;
  beatmap_md5: string;
  beatmap_title: string;
  beatmap_version: string;
  score: number;
  max_combo: number;
  mods: number;
  grade: string;
  accuracy: number;
  pp: number;
  created_at: string;
}

interface UserProfile {
  user: AuthUser & { created_at: string };
  global_rank: number;
  online: boolean;
  stats: {
    pp: number;
    accuracy: number;
    playcount: number;
    ranked_score: number;
    total_score: number;
  } | null;
  top_scores: UserScoreEntry[];
  recent_scores: UserScoreEntry[];
}

interface BeatmapRow {
  id: number;
  set_id: number;
  md5: string;
  title: string;
  artist: string;
  version: string;
  status: number;
  stars: number;
}

const MODES = [
  { id: 0, label: "osu!" },
  { id: 1, label: "osu!taiko" },
  { id: 2, label: "osu!catch" },
  { id: 3, label: "osu!mania" },
];

const ROLES: RoleName[] = ["owner", "admin", "mod", "bat", "supporter", "player"];

const BEATMAP_STATUSES = [
  { value: 0, label: "Pending" },
  { value: 2, label: "Ranked" },
  { value: 3, label: "Approved" },
  { value: 4, label: "Qualified" },
  { value: 5, label: "Loved" },
];

function RoleBadge({ role }: { role?: string }) {
  if (!role || role === "player") return null;
  return <span className={`role-badge role-${role}`}>{role}</span>;
}

export default function App() {
  const [stats, setStats] = useState<ServerStats | null>(null);
  const [mode, setMode] = useState(0);
  const [leaderboard, setLeaderboard] = useState<LeaderboardRow[]>([]);
  const [online, setOnline] = useState<OnlinePlayer[]>([]);
  const [profile, setProfile] = useState<UserProfile | null>(null);

  const [token, setToken] = useState<string>(() => localStorage.getItem("osu_aio_token") || "");
  const [currentUser, setCurrentUser] = useState<AuthUser | null>(null);
  const [authTab, setAuthTab] = useState<"login" | "register">("login");

  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [country, setCountry] = useState("TH");
  const [statusMsg, setStatusMsg] = useState<{ ok: boolean; text: string } | null>(null);

  const [adminUsers, setAdminUsers] = useState<AuthUser[]>([]);
  const [beatmaps, setBeatmaps] = useState<BeatmapRow[]>([]);
  const [adminMsg, setAdminMsg] = useState<string | null>(null);

  const isStaff = currentUser?.role === "owner" || currentUser?.role === "admin";
  const isOwner = currentUser?.role === "owner";

  async function refreshData(selectedMode: number) {
    try {
      const [sRes, lRes, oRes] = await Promise.all([
        fetch("/api/stats"),
        fetch(`/api/leaderboard?mode=${selectedMode}&limit=50`),
        fetch("/api/online"),
      ]);
      if (sRes.ok) setStats(await sRes.json());
      if (lRes.ok) setLeaderboard(await lRes.json());
      if (oRes.ok) setOnline(await oRes.json());
    } catch {
      // Ignore transient network errors during dev startup.
    }
  }

  async function loadMe(activeToken: string) {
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
      // Ignore transient error.
    }
  }

  async function loadStaffData(activeToken: string) {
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
      // Ignore transient error.
    }
  }

  async function openProfile(userId: number, selectedMode: number) {
    try {
      const res = await fetch(`/api/users/${userId}?mode=${selectedMode}`);
      if (res.ok) {
        setProfile(await res.json());
      }
    } catch {
      // Ignore transient errors.
    }
  }

  useEffect(() => {
    refreshData(mode);
    if (profile) {
      openProfile(profile.user.id, mode);
    }
  }, [mode]);

  useEffect(() => {
    loadMe(token);
  }, [token]);

  useEffect(() => {
    if (isStaff && token) {
      loadStaffData(token);
    } else {
      setAdminUsers([]);
      setBeatmaps([]);
    }
  }, [isStaff, token]);

  async function handleAuthSubmit(e: FormEvent) {
    e.preventDefault();
    setStatusMsg(null);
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
    refreshData(mode);
  }

  async function handleLogout() {
    if (token) {
      await fetch("/api/auth/logout", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      });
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
    await Promise.all([loadStaffData(token), refreshData(mode), loadMe(token)]);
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
      <header className="header">
        <div className="brand">
          <div className="logo">osu!</div>
          <div>
            <h1 style={{ margin: 0, fontSize: 22 }}>{stats?.server_name ?? "osu!RustMambo"}</h1>
            <div className="muted">
              All-in-One Rust osu!stable Server (Bancho + Score Submission + rosu-pp + SQLite)
            </div>
          </div>
        </div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          {currentUser && (
            <div className="muted" style={{ marginRight: 8 }}>
              Signed in as <strong style={{ color: "var(--text)" }}>{currentUser.username}</strong>
              <RoleBadge role={currentUser.role} />
            </div>
          )}
          <button className="btn" onClick={() => refreshData(mode)}>
            Refresh
          </button>
          {currentUser && (
            <button className="btn" onClick={handleLogout}>
              Logout
            </button>
          )}
        </div>
      </header>

      <section className="grid-stats">
        <div className="card">
          <div className="muted">Online Players</div>
          <div className="stat-value">{stats?.online_users ?? 0}</div>
        </div>
        <div className="card">
          <div className="muted">Registered Users</div>
          <div className="stat-value">{stats?.registered_users ?? 0}</div>
        </div>
        <div className="card">
          <div className="muted">Submitted Scores</div>
          <div className="stat-value">{stats?.total_scores ?? 0}</div>
        </div>
        <div className="card">
          <div className="muted">Cached Beatmaps</div>
          <div className="stat-value">{stats?.total_beatmaps ?? 0}</div>
        </div>
      </section>

      <div className="layout">
        <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
          <section className="card">
            <div className="tabs">
              {MODES.map((m) => (
                <button
                  key={m.id}
                  className={`btn ${mode === m.id ? "active" : ""}`}
                  onClick={() => setMode(m.id)}
                >
                  {m.label}
                </button>
              ))}
            </div>

            <table>
              <thead>
                <tr>
                  <th>#</th>
                  <th>Player</th>
                  <th>PP</th>
                  <th>Acc</th>
                  <th>Plays</th>
                </tr>
              </thead>
              <tbody>
                {leaderboard.length === 0 ? (
                  <tr>
                    <td colSpan={5} className="muted">
                      No players yet — register an account on the right!
                    </td>
                  </tr>
                ) : (
                  leaderboard.map((row) => (
                    <tr key={row.user_id}>
                      <td>#{row.rank}</td>
                      <td>
                        <button
                          className="link-btn"
                          onClick={() => openProfile(row.user_id, mode)}
                        >
                          [{row.country}] {row.username}
                        </button>
                        <RoleBadge role={row.role} />
                      </td>
                      <td>{Math.round(row.pp)}pp</td>
                      <td>{row.accuracy.toFixed(2)}%</td>
                      <td>{row.playcount}</td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </section>

          {profile && (
            <section className="card">
              <div className="header" style={{ marginBottom: 12 }}>
                <div>
                  <h2 style={{ margin: 0, fontSize: 18 }}>
                    [{profile.user.country}] {profile.user.username}
                    <RoleBadge role={profile.user.role} />{" "}
                    <span className="muted">(#{profile.global_rank})</span>
                  </h2>
                  <div className="muted">
                    {profile.online ? "Online on Bancho" : "Offline"} •{" "}
                    {Math.round(profile.stats?.pp ?? 0)}pp •{" "}
                    {(profile.stats?.accuracy ?? 100).toFixed(2)}% acc •{" "}
                    {profile.stats?.playcount ?? 0} plays
                  </div>
                </div>
                <button className="btn" onClick={() => setProfile(null)}>
                  Close
                </button>
              </div>

              <h3 style={{ margin: "12px 0 8px", fontSize: 15 }}>Top Plays</h3>
              {profile.top_scores.length === 0 ? (
                <div className="muted">No ranked scores submitted in this mode yet.</div>
              ) : (
                <table>
                  <thead>
                    <tr>
                      <th>Beatmap</th>
                      <th>Grade</th>
                      <th>Combo</th>
                      <th>Acc</th>
                      <th>PP</th>
                    </tr>
                  </thead>
                  <tbody>
                    {profile.top_scores.map((s) => (
                      <tr key={s.id}>
                        <td>
                          {s.beatmap_title} [{s.beatmap_version}]
                        </td>
                        <td>{s.grade}</td>
                        <td>{s.max_combo}x</td>
                        <td>{s.accuracy.toFixed(2)}%</td>
                        <td>{Math.round(s.pp)}pp</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </section>
          )}

          {isStaff && (
            <section className="card">
              <div className="header" style={{ marginBottom: 12 }}>
                <div>
                  <h2 style={{ margin: 0, fontSize: 18 }}>
                    {isOwner ? "Owner Control Panel" : "Staff Admin Panel"}
                  </h2>
                  <div className="muted">
                    Manage player roles, beatmap ranked statuses, and Bancho sync
                  </div>
                </div>
                <button className="btn primary" onClick={handleSyncAllBeatmaps}>
                  Sync Beatmaps
                </button>
              </div>

              {adminMsg && (
                <div className="msg ok" style={{ marginBottom: 12 }}>
                  {adminMsg}
                </div>
              )}

              <h3 style={{ margin: "12px 0 8px", fontSize: 15 }}>Users & Roles</h3>
              <table>
                <thead>
                  <tr>
                    <th>ID</th>
                    <th>Username</th>
                    <th>Role</th>
                  </tr>
                </thead>
                <tbody>
                  {adminUsers.map((u) => (
                    <tr key={u.id}>
                      <td>#{u.id}</td>
                      <td>
                        [{u.country}] {u.username}
                        <RoleBadge role={u.role} />
                      </td>
                      <td>
                        {isOwner ? (
                          <select
                            value={u.role}
                            onChange={(e) =>
                              handleRoleChange(u.id, e.target.value as RoleName)
                            }
                          >
                            {ROLES.map((r) => (
                              <option key={r} value={r}>
                                {r.toUpperCase()}
                              </option>
                            ))}
                          </select>
                        ) : (
                          u.role.toUpperCase()
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>

              <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>Cached Beatmaps</h3>
              {beatmaps.length === 0 ? (
                <div className="muted">No beatmaps cached yet.</div>
              ) : (
                <table>
                  <thead>
                    <tr>
                      <th>Beatmap</th>
                      <th>Stars</th>
                      <th>Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {beatmaps.map((b) => (
                      <tr key={b.md5}>
                        <td>
                          {b.artist} - {b.title} [{b.version}]
                        </td>
                        <td>{b.stars.toFixed(2)}★</td>
                        <td>
                          <select
                            value={b.status}
                            onChange={(e) =>
                              handleBeatmapStatusChange(b.md5, Number(e.target.value))
                            }
                          >
                            {BEATMAP_STATUSES.map((st) => (
                              <option key={st.value} value={st.value}>
                                {st.label}
                              </option>
                            ))}
                          </select>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </section>
          )}
        </div>

        <aside style={{ display: "flex", flexDirection: "column", gap: 18 }}>
          {!currentUser && (
            <section className="card">
              <div className="tabs">
                <button
                  className={`btn ${authTab === "login" ? "active" : ""}`}
                  onClick={() => {
                    setAuthTab("login");
                    setStatusMsg(null);
                  }}
                >
                  Login
                </button>
                <button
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
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  required
                />
                {authTab === "register" && (
                  <input
                    type="email"
                    placeholder="Email"
                    value={email}
                    onChange={(e) => setEmail(e.target.value)}
                    required
                  />
                )}
                <input
                  type="password"
                  placeholder="Password"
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
                <button className="btn primary" type="submit">
                  {authTab === "login" ? "Login" : "Create Account"}
                </button>
                {statusMsg && (
                  <div className={`msg ${statusMsg.ok ? "ok" : "err"}`}>{statusMsg.text}</div>
                )}
              </form>
            </section>
          )}

          <section className="card">
            <h2 style={{ marginTop: 0, fontSize: 18 }}>Connect osu!stable</h2>
            <p className="muted" style={{ marginBottom: 8 }}>
              Launch <code>osu!.exe</code> with the devserver flag:
            </p>
            <code>osu!.exe -devserver {window.location.host}</code>
            {isStaff && (
              <p className="muted" style={{ marginTop: 10, marginBottom: 0 }}>
                Bancho chat: <code>!help</code>, <code>!sync</code>, <code>!rank ranked</code>
                {isOwner ? (
                  <>
                    , <code>!setrole &lt;user&gt; &lt;role&gt;</code>
                  </>
                ) : null}
              </p>
            )}
          </section>

          <section className="card">
            <h2 style={{ marginTop: 0, fontSize: 18 }}>Online Now ({online.length})</h2>
            {online.length === 0 ? (
              <div className="muted">No players connected to Bancho.</div>
            ) : (
              <ul style={{ margin: 0, paddingLeft: 18 }}>
                {online.map((p) => (
                  <li key={p.user_id}>
                    <button
                      className="link-btn"
                      onClick={() => openProfile(p.user_id, mode)}
                    >
                      <strong>{p.username}</strong>
                    </button>
                    <RoleBadge role={p.role} /> — {p.info_text || "Idle"}
                  </li>
                ))}
              </ul>
            )}
          </section>
        </aside>
      </div>
    </div>
  );
}
