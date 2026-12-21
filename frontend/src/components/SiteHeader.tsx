import type { ReactNode } from "react";
import { RoleBadge } from "./Badges";
import { PlayerSearch } from "./PlayerSearch";
import type { AuthUser, ServerStats } from "../types";
import { formatScoreNumber } from "../utils";
import { useI18n } from "../i18n";

export type ViewTab =
  | "beatmap"
  | "beatmaps"
  | "overview"
  | "profile"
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
  const { lang, setLang, t } = useI18n();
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
                    ? t("checking")
                    : serverOnline
                      ? t("online")
                      : t("offline")}
                </span>
              </div>
              <div className="muted brand-subtitle">
                osu!stable Private Server &bull; Replay Simulation &amp; rosu-pp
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
            <span className="lang-toggle" style={{ display: "inline-flex", gap: 4 }}>
              <button
                type="button"
                className={`btn btn-sm ${lang === "en" ? "active" : ""}`}
                onClick={() => setLang("en")}
                aria-pressed={lang === "en"}
              >
                EN
              </button>
              <button
                type="button"
                className={`btn btn-sm ${lang === "th" ? "active" : ""}`}
                onClick={() => setLang("th")}
                aria-pressed={lang === "th"}
              >
                ไทย
              </button>
            </span>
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
