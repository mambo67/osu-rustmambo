import { useRef, useState } from "react";
import { avatarError, changeAvatar } from "../api";
import type { UserProfile } from "../types";
import {
  formatEligibleAccuracy,
  formatLeaderboardRank,
  formatScoreNumber,
  formatUtcTimestamp,
  resolveRulesetTab,
  RULESET_TABS,
} from "../utils";
import { CountryChip, RoleBadge } from "./Badges";
import { ScoreCard } from "./ScoreCard";

interface ProfileViewProps {
  onOpenMap: (md5: string, mode: number, rx: boolean) => void;
  avatar: (id: number) => string;
  ownerToken: string;
  onAvatar: (id: number, url: string) => void;
  profile: UserProfile | null;
  loading: boolean;
  error: string | null;
  mode: number;
  rx?: boolean;
  onModeChange: (mode: number, rx?: boolean) => void;
  onClose: () => void;
  onRetry: () => void;
}

export function ProfileView({
  profile,
  avatar,
  onAvatar,
  ownerToken,
  onOpenMap,
  loading,
  error,
  mode,
  rx = false,
  onModeChange,
  onClose,
  onRetry,
}: ProfileViewProps) {
  const activeTab = resolveRulesetTab(mode, rx);

  if (!error && (loading || !profile)) {
    return (
      <section className="card">
        <div className="skeleton skeleton-title" />
        <div className="skeleton-grid">
          <div className="skeleton skeleton-box" />
          <div className="skeleton skeleton-box" />
          <div className="skeleton skeleton-box" />
        </div>
        <div className="skeleton skeleton-row" />
        <div className="skeleton skeleton-row" />
      </section>
    );
  }

  if (error) {
    return (
      <section className="card">
        <div className="msg err" style={{ marginBottom: 12 }}>
          Failed to load player profile: {error}
        </div>
        <div style={{ display: "flex", gap: 8 }}>
          <button type="button" className="btn primary" onClick={onRetry}>
            Retry
          </button>
          <button type="button" className="btn" onClick={onClose}>
            Back to Leaderboard
          </button>
        </div>
      </section>
    );
  }

  if (!profile) return null;

  const rankedScore = profile.stats?.ranked_score ?? 0;
  const totalScore = profile.stats?.total_score ?? 0;
  const pp = profile.stats?.pp ?? 0;
  const playcount = profile.stats?.playcount ?? 0;
  const rankDisplay = formatLeaderboardRank(
    profile.global_rank,
    rankedScore,
    pp,
    profile.ranking_eligible,
  );
  const accDisplay = formatEligibleAccuracy(
    profile.stats?.accuracy,
    rankedScore,
    pp,
    profile.global_rank,
    profile.ranking_eligible,
  );

  return (
    <section className="card profile-panel">
      <div className="profile-hero">
        <div className="profile-header">
          <div className="profile-identity">
            <img
              className="avatar-lg"
              src={avatar(profile.user.id)}
              alt={`${profile.user.username} avatar`}
              width={68}
              height={68}
            />
            <div>
              <div className="profile-title-row">
                <CountryChip code={profile.user.country} />
                <h2 className="profile-username">{profile.user.username}</h2>
                <RoleBadge role={profile.user.role} />
                <span className={`presence-pill ${profile.online ? "online" : "offline"}`}>
                  {profile.online ? "Online on Bancho" : "Offline"}
                </span>
              </div>
              <div className="muted">
                Member since {formatUtcTimestamp(profile.user.created_at)}
              </div>
              {ownerToken && (
                <AvatarControls key={profile.user.id} id={profile.user.id} token={ownerToken} onAvatar={onAvatar} />
              )}
            </div>
          </div>

          <button type="button" className="btn" onClick={onClose}>
            Back to Leaderboard
          </button>
        </div>
      </div>

      <div
        className="tabs"
        style={{ marginTop: 14 }}
        role="tablist"
        aria-label="Profile game mode selector"
      >
        {RULESET_TABS.map((t) => {
          const isSelected = mode === t.mode && rx === t.rx;
          return (
            <button
              type="button"
              role="tab"
              aria-selected={isSelected}
              key={t.key}
              className={`btn ${isSelected ? "active" : ""}`}
              onClick={() => onModeChange(t.mode, t.rx)}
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
          <strong>{activeTab.label}:</strong> Separate Relax leaderboard, stats, and PP ranking.
          Plays require <code>osu!standard + RX</code> with valid cursor reachability simulation (
          <code>cursor_simulated</code>) on a Ranked or Approved beatmap.
        </div>
      )}

      {activeTab.experimental && (
        <div className="notice-banner" style={{ marginBottom: 14 }}>
          <strong>
            {activeTab.label} ({activeTab.statusTag}):
          </strong>{" "}
          Full frame-by-frame replay simulation is active for <code>osu!standard</code> only (
          <code>simulated_verified</code>); replays in this mode use structural LZMA verification (
          <code>structural_only</code>) and clean plays on Ranked/Approved maps may count toward
          this Beta leaderboard.
        </div>
      )}

      <div className="profile-stats-grid">
        <div className="mini-stat">
          <span className="muted">Global Rank</span>
          <strong>{rankDisplay}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">Performance</span>
          <strong>{pp > 0 ? `${pp.toFixed(pp < 10 ? 2 : 0)}pp` : "0pp"}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">Accuracy</span>
          <strong>{accDisplay}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">Play Count</span>
          <strong>{formatScoreNumber(playcount)}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">Ranked Score</span>
          <strong>{formatScoreNumber(rankedScore)}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">Total Score</span>
          <strong>{formatScoreNumber(totalScore)}</strong>
        </div>
      </div>

      <div className="profile-section">
        <div className="section-head">
          <h3>Top Plays (Ranking-Eligible)</h3>
          <span className="muted">{profile.top_scores.length} play(s)</span>
        </div>
        {profile.top_scores.length === 0 ? (
          <div className="empty-state">
            {activeTab.isRelax ? (
              <>
                No ranking-eligible Relax scores yet. Plays must use <code>osu!standard + RX</code>{" "}
                and pass cursor simulation (<code>cursor_simulated</code>) on a Ranked or Approved beatmap.
              </>
            ) : (
              <>
                No ranking-eligible scores in {activeTab.label} yet. Legacy <code>unverified</code>{" "}
                and Relax <code>cursor_simulated</code> plays appear in Recent History or the{" "}
                <code>osu!standard (RX)</code> tab.
              </>
            )}
          </div>
        ) : (
          <div className="score-list">
            {profile.top_scores.map((s) => (
              <ScoreCard key={s.id} score={s} onOpenMap={onOpenMap} />
            ))}
          </div>
        )}
      </div>

      <div className="profile-section">
        <div className="section-head">
          <h3>Recent History</h3>
          <span className="muted">{profile.recent_scores.length} recent play(s)</span>
        </div>
        {profile.recent_scores.length === 0 ? (
          <div className="empty-state">No recent plays recorded in {activeTab.label}.</div>
        ) : (
          <div className="score-list">
            {profile.recent_scores.map((s) => (
              <ScoreCard key={s.id} score={s} onOpenMap={onOpenMap} />
            ))}
          </div>
        )}
      </div>
    </section>
  );
}

function AvatarControls({ id, token, onAvatar }: {
  id: number;
  token: string;
  onAvatar: ProfileViewProps["onAvatar"];
}) {
  const input = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");
  const [error, setError] = useState("");

  async function update(file: File | null) {
    const invalid = file && avatarError(file);
    setStatus("");
    setError(invalid ?? "");
    if (invalid) return;
    setBusy(true);
    setStatus(file ? "Uploading…" : "Resetting…");
    const result = await changeAvatar(token, file);
    setBusy(false);
    if (!result.ok) {
      setStatus("");
      setError(result.error.message);
      return;
    }
    onAvatar(id, result.data.avatar_url ?? "/a/" + id + "?v=" + Date.now());
    setStatus(file ? "Avatar updated." : "Avatar reset.");
  }

  return (
    <div className="avatar-controls">
      <input hidden ref={input} type="file" accept=".png,.jpg,.jpeg,.webp" onChange={e => {
        const file = e.target.files?.[0];
        e.target.value = "";
        if (file) void update(file);
      }} />
      <button className="btn" disabled={busy} onClick={() => input.current?.click()}>Change Avatar</button>
      <button className="btn" disabled={busy} onClick={() => void update(null)}>Reset Avatar</button>
      <span className="muted" role="status">{status}</span>
      {error && <span className="msg err" role="alert">{error}</span>}
    </div>
  );
}
