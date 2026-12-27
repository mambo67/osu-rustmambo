import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";
import {
  avatarError,
  bannerError,
  changeAvatar,
  changeBanner,
  fetchFriends,
  setFriend,
} from "../api";
import type { AuthUser, UserProfile } from "../types";
import {
  formatEligibleAccuracy,
  formatLeaderboardRank,
  formatScoreNumber,
  formatUtcTimestamp,
  resolveRulesetTab,
  RULESET_TABS,
} from "../utils";
import { AccountSettings } from "./AccountSettings";
import { ClanTag, CountryChip, RoleBadge } from "./Badges";
import { RankHistoryChart } from "./RankHistoryChart";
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
  viewerToken?: string;
  viewerId?: number | null;
  onProfileUpdated?: (user: AuthUser) => void;
  onAccountDeleted?: () => void;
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
  viewerToken = "",
  viewerId = null,
  onProfileUpdated,
  onAccountDeleted,
}: ProfileViewProps) {
  const { t } = useI18n();
  const activeTab = resolveRulesetTab(mode, rx);
  // Local banner override after upload/reset, keyed to the viewed profile so
  // navigating to another player never shows the previous player's banner.
  const [bannerOverride, setBannerOverride] = useState<{
    userId: number;
    url: string | null;
  } | null>(null);
  useEffect(() => {
    setBannerOverride(null);
  }, [profile?.user.id]);
  const [showSettings, setShowSettings] = useState(false);
  const [friendState, setFriendState] = useState<{
    userId: number;
    friend: boolean;
    mutual: boolean;
  } | null>(null);
  const [friendBusy, setFriendBusy] = useState(false);
  const profileId = profile?.user.id;
  useEffect(() => {
    setShowSettings(false);
    setFriendState(null);
    if (!viewerToken || !profileId || viewerId === profileId) return;
    let cancelled = false;
    void fetchFriends(viewerToken).then((result) => {
      if (cancelled || !result.ok) return;
      const entry = result.data.find((f) => f.id === profileId);
      // Do not overwrite a toggle that landed while this fetch was in flight.
      setFriendState((prev) =>
        prev?.userId === profileId
          ? prev
          : {
              userId: profileId,
              friend: Boolean(entry),
              mutual: Boolean(entry?.mutual),
            },
      );
    });
    return () => {
      cancelled = true;
    };
  }, [viewerToken, viewerId, profileId]);

  async function toggleFriend() {
    if (!viewerToken || !profileId || friendBusy) return;
    const add = !(friendState?.friend ?? false);
    setFriendBusy(true);
    const result = await setFriend(viewerToken, profileId, add);
    setFriendBusy(false);
    if (result.ok) {
      setFriendState({
        userId: profileId,
        friend: result.data.friend,
        mutual: result.data.mutual,
      });
    }
  }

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
            {t("retry")}
          </button>
          <button type="button" className="btn" onClick={onClose}>
            {t("backToLeaderboard")}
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

  const bannerUrl =
    bannerOverride && bannerOverride.userId === profile.user.id
      ? bannerOverride.url
      : profile.has_banner
        ? `/b/${profile.user.id}`
        : null;
  const gradeCounts = profile.grade_counts ?? { ssh: 0, ss: 0, sh: 0, s: 0, a: 0 };
  const countryRankDisplay =
    profile.country_rank && profile.country_rank > 0
      ? `#${profile.country_rank} ${profile.user.country}`
      : "Unranked";

  return (
    <section className="card profile-panel">
      <div
        className={`profile-hero${bannerUrl ? " has-banner" : ""}`}
        style={
          bannerUrl
            ? {
                backgroundImage: `linear-gradient(180deg, rgba(23, 26, 28, 0.35) 0%, rgba(23, 26, 28, 0.92) 100%), url("${bannerUrl}")`,
              }
            : undefined
        }
      >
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
                <ClanTag tag={profile.clan?.tag} />
                <h2 className="profile-username">{profile.user.username}</h2>
                <RoleBadge role={profile.user.role} />
                {profile.user.restricted && (
                  <span className="mp-team mp-team-red">Restricted</span>
                )}
                <span className={`presence-pill ${profile.online ? "online" : "offline"}`}>
                  {profile.online ? t("onlineOnBancho") : t("offline")}
                </span>
              </div>
              <div className="muted">
                {t("memberSince")} {formatUtcTimestamp(profile.user.created_at)}
              </div>
              {viewerToken && viewerId !== null && viewerId !== profile.user.id && (
                <div className="friend-actions">
                  {friendState?.friend ? (
                    <>
                      <span className="btn friend-state" aria-label="Friend status">
                        ✓ {t("friends")}
                      </span>
                      {friendState.mutual && <span className="mutual-pill">{t("mutual")}</span>}
                      <button
                        type="button"
                        className="btn"
                        disabled={friendBusy}
                        onClick={() => void toggleFriend()}
                      >
                        {t("removeFriend")}
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      className="btn primary"
                      disabled={friendBusy}
                      onClick={() => void toggleFriend()}
                    >
                      {t("addFriend")}
                    </button>
                  )}
                </div>
              )}
              {ownerToken && (
                <>
                  <AvatarControls key={profile.user.id} id={profile.user.id} token={ownerToken} onAvatar={onAvatar} />
                  <BannerControls
                    key={`banner-${profile.user.id}`}
                    id={profile.user.id}
                    token={ownerToken}
                    onBanner={(url) =>
                      setBannerOverride({ userId: profile.user.id, url })
                    }
                  />
                </>
              )}
            </div>
          </div>

          <button type="button" className="btn" onClick={onClose}>
            {t("backToLeaderboard")}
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
          <code>structural_only</code>) and remain unranked in play history without affecting
          competitive leaderboards.
        </div>
      )}

      <div className="profile-stats-grid">
        <div className="mini-stat">
          <span className="muted">{t("globalRank")}</span>
          <strong>{rankDisplay}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">{t("countryRank")}</span>
          <strong>{countryRankDisplay}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">{t("performance")}</span>
          <strong>{pp > 0 ? `${pp.toFixed(pp < 10 ? 2 : 0)}pp` : "0pp"}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">{t("accuracy")}</span>
          <strong>{accDisplay}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">{t("playCount")}</span>
          <strong>{formatScoreNumber(playcount)}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">{t("rankedScore")}</span>
          <strong>{formatScoreNumber(rankedScore)}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">{t("totalScore")}</span>
          <strong>{formatScoreNumber(totalScore)}</strong>
        </div>
        <div className="mini-stat">
          <span className="muted">{t("firstPlaces")}</span>
          <strong>{formatScoreNumber(profile.first_place_count ?? 0)}</strong>
        </div>
      </div>

      <div className="grade-counts" aria-label="Grade counts">
        {(
          [
            ["SSH", gradeCounts.ssh, "grade-ss"],
            ["SS", gradeCounts.ss, "grade-ss"],
            ["SH", gradeCounts.sh, "grade-s"],
            ["S", gradeCounts.s, "grade-s"],
            ["A", gradeCounts.a, "grade-a"],
          ] as Array<[string, number, string]>
        ).map(([label, count, tone]) => (
          <span key={label} className="grade-count">
            <span className={`grade-badge ${tone}`}>{label}</span>
            <strong>{formatScoreNumber(count)}</strong>
          </span>
        ))}
      </div>

      {profile.user.bio && profile.user.bio.trim() !== "" && (
        <div className="profile-section about-me">
          <div className="section-head">
            <h3>{t("aboutMe")}</h3>
          </div>
          <p className="bio-text">{profile.user.bio}</p>
        </div>
      )}

      <div className="profile-section medals-section">
        <div className="section-head">
          <h3>{t("medals")}</h3>
          <span className="muted">{(profile.medals ?? []).length} unlocked</span>
        </div>
        {(profile.medals ?? []).length === 0 ? (
          <div className="empty-state">{t("noMedals")}</div>
        ) : (
          <ul className="medal-grid">
            {(profile.medals ?? []).map((medal) => (
              <li key={medal.id} className="medal-card">
                <span className="medal-icon" aria-hidden="true">
                  ★
                </span>
                <div>
                  <strong>{medal.name}</strong>
                  <div className="muted">{medal.description}</div>
                  <div className="muted medal-meta">
                    {medal.category} &bull; {formatUtcTimestamp(medal.unlocked_at)}
                  </div>
                </div>
              </li>
            ))}
          </ul>
        )}
      </div>

      <div className="profile-section">
        <RankHistoryChart points={profile.rank_history ?? []} />
      </div>

      {ownerToken && (
        <div className="profile-section">
          <button
            type="button"
            className="btn"
            aria-expanded={showSettings}
            onClick={() => setShowSettings((v) => !v)}
          >
            {t("account")}
          </button>
          {showSettings && (
            <AccountSettings
              key={profile.user.id}
              token={ownerToken}
              initialBio={profile.user.bio ?? ""}
              initialCountry={profile.user.country}
              onUpdated={(user) => onProfileUpdated?.(user)}
              onDeleted={onAccountDeleted}
            />
          )}
        </div>
      )}

      <div className="profile-section">
        <div className="section-head">
          <h3>{t("topPlays")}</h3>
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
              <ScoreCard
                key={s.id}
                score={s}
                onOpenMap={onOpenMap}
                onOpenPlayer={() => {}}
              />
            ))}
          </div>
        )}
      </div>

      <div className="profile-section">
        <div className="section-head"><h3>{t("firstPlacePlays")}</h3><span className="muted">{t("firstPlaces")}: {profile.first_place_count ?? 0}</span></div>
        {!profile.first_places?.length ? <div className="empty-state">{t("noFirstPlaces")}</div> :
          <div className="score-list">{profile.first_places.map((s) => <ScoreCard key={s.id} score={s} onOpenMap={onOpenMap} onOpenPlayer={() => {}} />)}</div>}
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
              <ScoreCard key={s.id} score={s} onOpenMap={onOpenMap} onOpenPlayer={() => {}} />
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

function BannerControls({ id, token, onBanner }: {
  id: number;
  token: string;
  onBanner: (url: string | null) => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");
  const [error, setError] = useState("");

  async function update(file: File | null) {
    const invalid = file && bannerError(file);
    setStatus("");
    setError(invalid ?? "");
    if (invalid) return;
    setBusy(true);
    setStatus(file ? "Uploading…" : "Resetting…");
    const result = await changeBanner(token, file);
    setBusy(false);
    if (!result.ok) {
      setStatus("");
      setError(result.error.message);
      return;
    }
    onBanner(file ? result.data.banner_url ?? `/b/${id}?v=${Date.now()}` : null);
    setStatus(file ? "Banner updated." : "Banner reset.");
  }

  return (
    <div className="avatar-controls banner-controls">
      <input hidden ref={input} type="file" accept=".png,.jpg,.jpeg,.webp" onChange={e => {
        const file = e.target.files?.[0];
        e.target.value = "";
        if (file) void update(file);
      }} />
      <button className="btn" disabled={busy} onClick={() => input.current?.click()}>Upload Banner</button>
      <button className="btn" disabled={busy} onClick={() => void update(null)}>Reset Banner</button>
      <span className="muted" role="status">{status}</span>
      {error && <span className="msg err" role="alert">{error}</span>}
    </div>
  );
}
