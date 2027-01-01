import mascot from "../assets/mambo-chibi.webp";
import type { ReactNode } from "react";
import { RoleBadge } from "./Badges";
import { PlayerSearch } from "./PlayerSearch";
import type { AuthUser, ServerStats } from "../types";
import { formatScoreNumber } from "../utils";
import { t } from "../i18n";

export type ViewTab =
  | "beatmap"
  | "beatmaps"
  | "overview"
  | "profile"
  | "commands"
  | "connect"
  | "clans"
  | "multiplayer";

interface SiteHeaderProps {
  stats: ServerStats | null;
  serverOnline: boolean | null;
  lastUpdated: string | null;
  activeView: ViewTab;
  selectedPlayerId: number | null;
  currentUser: AuthUser | null;
  mode: number;
  rx: boolean;
  refreshing: boolean;
  boardError: string | null;
  dashboardWarnings: string[];
  dismissedAnnouncement: string;
  avatar: (id: number) => string;
  onCloseProfile: () => void;
  onNavigate: (view: ViewTab) => void;
  onOpenProfile: (userId: number, selectedMode?: number, selectedRx?: boolean) => void;
  onRefresh: () => void;
  onLogout: () => void;
  onDismissAnnouncement: (text: string) => void;
  children?: ReactNode;
}

export function SiteHeader({
  stats,
  serverOnline,
  lastUpdated,
  activeView,
  selectedPlayerId,
  currentUser,
  mode,
  rx,
  refreshing,
  boardError,
  dashboardWarnings,
  dismissedAnnouncement,
  avatar,
  onCloseProfile,
  onNavigate,
  onOpenProfile,
  onRefresh,
  onLogout,
  onDismissAnnouncement,
  children,
}: SiteHeaderProps) {
  const liveAnnouncement = stats?.live_announcement?.trim() ?? "";

  return (
    <>
      <header className="site-nav">
        <div className="topbar">
          <div className="brand">
            <button
              type="button"
              className="logo logo-btn"
              onClick={onCloseProfile}
              title="Go to homepage"
            >
              <img src={mascot} alt="RustMambo home" width="1200" height="1200" />
            </button>
            <div>
              <div className="brand-title-row">
                <h1 className="brand-title">{stats?.server_name ?? "RustMambo"}</h1>
                <span
                  className={`health-pill ${
                    serverOnline === null ? "pending" : serverOnline ? "online" : "offline"
                  }`}
                  title="Live HTTP API status (/api/health)"
                >
                  <span className="health-dot" />
                  {serverOnline === null
                    ? t("checking")
                    : serverOnline
                      ? t("online")
                      : t("offline")}
                </span>
              </div>

            </div>
          </div>

          <PlayerSearch avatar={avatar} onSelect={(id) => onOpenProfile(id, 0, false)} />
          <nav className="nav-actions" aria-label="Primary navigation">
            <button
              type="button"
              className={`btn nav-btn ${activeView === "overview" ? "active" : ""}`}
              onClick={onCloseProfile}
            >
              {t("leaderboard")}
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "beatmaps" || activeView === "beatmap" ? "active" : ""}`}
              onClick={() => onNavigate("beatmaps")}
            >
              {t("beatmaps")}
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "clans" ? "active" : ""}`}
              onClick={() => onNavigate("clans")}
            >
              {t("clans")}
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "multiplayer" ? "active" : ""}`}
              onClick={() => onNavigate("multiplayer")}
            >
              {t("multiplayer")}
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "commands" ? "active" : ""}`}
              onClick={() => onNavigate("commands")}
            >
              Commands
            </button>
            <button
              type="button"
              className={`btn nav-btn ${activeView === "connect" ? "active" : ""}`}
              onClick={() => onNavigate("connect")}
            >
              {t("howToConnect")}
            </button>
            {currentUser && (
              <button
                type="button"
                className={`btn nav-btn ${
                  activeView === "profile" && selectedPlayerId === currentUser.id ? "active" : ""
                }`}
                onClick={() => onOpenProfile(currentUser.id, mode, rx)}
              >
                <img className="avatar-xs" src={avatar(currentUser.id)} alt="" />
                {currentUser.username}
                <RoleBadge role={currentUser.role} />
              </button>
            )}
            <button
              type="button"
              className="btn nav-btn"
              onClick={onRefresh}
              disabled={refreshing}
            >
              {refreshing ? t("refreshing") : t("refresh")}
            </button>
            {currentUser && (
              <button type="button" className="btn nav-btn" onClick={onLogout}>
                {t("logout")}
              </button>
            )}
          </nav>
        </div>
      </header>

      <div className="container">
        {liveAnnouncement && liveAnnouncement !== dismissedAnnouncement && (
          <div className="announcement-banner" role="status" aria-live="polite">
            <span className="announcement-text">{liveAnnouncement}</span>
            <button
              type="button"
              className="announcement-dismiss"
              aria-label="Dismiss announcement"
              onClick={() => onDismissAnnouncement(liveAnnouncement)}
            >
              ×
            </button>
          </div>
        )}
        {activeView === "overview" && (
          <section className="mambo-hero" aria-label="Matikanetannhauser">
            <div className="mambo-copy">
              <div className="race-label"><span aria-hidden="true">✦</span> Matikanetannhauser</div>
              <h2>Ei, ei, <em>mun!</em></h2>
              <p>Pick your beatmap and chase a new personal best.</p>
              <div className="hero-buttons">
                <button className="btn start-playing" onClick={() => onNavigate("connect")}>
                  <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" d="M3 2Q3 0 5 1L15 8 5 15Q3 16 3 14Z"/></svg>
                  Start playing
                </button>
                <button className="btn browse-maps" onClick={() => onNavigate("beatmaps")}>
                  Browse beatmaps <span aria-hidden="true">→</span>
                </button>
              </div>
            </div>
          </section>
        )}
        <section className="status-section" aria-label="Server status overview">
          <div className="server-strip">
            <div className="strip-item">
              <svg className="stat-icon" aria-hidden="true" viewBox="0 0 24 24"><path d="M2 12h5l3-8 4 16 3-8h5"/></svg>
              <span className="strip-label">Server</span>
              <strong
                className={`status-indicator ${
                  serverOnline === null ? "pending" : serverOnline ? "online" : "offline"
                }`}
              >
                {serverOnline === null ? "..." : serverOnline ? t("online") : t("offline")}
              </strong>
              <span className="strip-sub muted">
                {lastUpdated ? `Updated ${lastUpdated}` : t("checking")}
              </span>
            </div>
            <div className="strip-item">
              <svg className="stat-icon" aria-hidden="true" viewBox="0 0 24 24"><path d="M8 8a6 6 0 0 0 0 8m8-8a6 6 0 0 1 0 8M5 5a10 10 0 0 0 0 14M19 5a10 10 0 0 1 0 14M10 12a2 2 0 1 0 4 0 2 2 0 1 0-4 0"/></svg>
              <span className="strip-label">Online now</span>
              <strong className="num">{stats ? formatScoreNumber(stats.online_users) : "--"}</strong>
            </div>
            <div className="strip-item">
              <svg className="stat-icon" aria-hidden="true" viewBox="0 0 24 24"><path d="M6 8a4 4 0 1 0 8 0 4 4 0 1 0-8 0M2 20v-1a6 5 0 0 1 6-5h4a6 5 0 0 1 6 5v1M17 5a4 4 0 0 1 0 7m2 3q3 1 3 5"/></svg>
              <span className="strip-label">Players</span>
              <strong className="num">{stats ? formatScoreNumber(stats.registered_users) : "--"}</strong>
            </div>
            <div className="strip-item">
              <svg className="stat-icon" aria-hidden="true" viewBox="0 0 24 24"><path d="M7 3h10v6a5 5 0 0 1-10 0ZM7 5H3q0 7 5 7m9-7h4q0 7-5 7m-4 2v6m-5 1h10"/></svg>
              <span className="strip-label">Scores</span>
              <strong className="num">{stats ? formatScoreNumber(stats.total_scores) : "--"}</strong>
            </div>
            <div className="strip-item">
              <svg className="stat-icon" aria-hidden="true" viewBox="0 0 24 24"><path d="M9 17V5l12-2v12M9 9l12-2M9 17a3.5 3 0 1 1-7 0 3.5 3 0 1 1 7 0M21 15a3.5 3 0 1 1-7 0 3.5 3 0 1 1 7 0"/></svg>
              <span className="strip-label">Beatmaps</span>
              <strong className="num">{stats ? formatScoreNumber(stats.total_beatmaps) : "--"}</strong>
            </div>
          </div>

          {boardError && (
            <div className="msg err error-banner" role="alert">
              <span>{boardError}</span>
              <button type="button" className="btn btn-sm" onClick={onRefresh}>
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
        {children}
      </div>
    </>
  );
}
