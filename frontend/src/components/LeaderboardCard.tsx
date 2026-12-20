import { ClanTag, CountryChip, RoleBadge } from "./Badges";
import { ScoreCard } from "./ScoreCard";
import type { LeaderboardRow, RecentScoreActivity } from "../types";
import {
  formatEligibleAccuracy,
  formatLeaderboardRank,
  formatScoreNumber,
  hasRankedActivity,
  resolveRulesetTab,
  RULESET_TABS,
} from "../utils";

const POPULAR_COUNTRIES = [
  "TH", "US", "JP", "KR", "CN", "TW", "SG", "MY", "ID", "PH", "VN",
  "GB", "DE", "FR", "PL", "RU", "BR", "CA", "AU", "NZ",
];

interface LeaderboardCardProps {
  mode: number;
  rx: boolean;
  leaderboardCountry: string;
  leaderboard: LeaderboardRow[];
  recentActivity: RecentScoreActivity[];
  loadingBoard: boolean;
  recentUnavailable: boolean;
  avatar: (id: number) => string;
  onSelectRuleset: (mode: number, rx: boolean) => void;
  onCountryChange: (country: string) => void;
  onOpenProfile: (userId: number, selectedMode: number, selectedRx: boolean) => void;
  onOpenMap: (md5: string, mapMode: number, mapRx: boolean) => void;
}

export function LeaderboardCard({
  mode,
  rx,
  leaderboardCountry,
  leaderboard,
  recentActivity,
  loadingBoard,
  recentUnavailable,
  avatar,
  onSelectRuleset,
  onCountryChange,
  onOpenProfile,
  onOpenMap,
}: LeaderboardCardProps) {
  const activeTab = resolveRulesetTab(mode, rx);

  return (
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
                  onSelectRuleset(t.mode, t.rx);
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
              onChange={(e) => onCountryChange(e.target.value)}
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
              onClick={() => onCountryChange("")}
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
                              onClick={() => onOpenProfile(row.user_id, mode, rx)}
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
                onOpenMap={onOpenMap}
                key={item.id}
                score={item}
                onOpenPlayer={(uid) => onOpenProfile(uid, item.mode, activeTab.isRelax)}
              />
            ))}
          </div>
        )}
      </section>
    </>
  );
}
