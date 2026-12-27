import { useEffect, useState } from "react";
import { loadBeatmap } from "../api";
import { useI18n } from "../i18n";
import type { BeatmapBoard } from "../types";
import {
  RULESET_TABS,
  beatmapCoverUrl,
  beatmapStatusClass,
  formatMods,
  formatScoreNumber,
  resolveRulesetTab,
  starRatingClass,
} from "../utils";
import { CountryChip, GradeBadge, VerificationBadge } from "./Badges";
import { PreviewButton } from "./PreviewButton";
import { ScoreDetailModal } from "./ScoreDetailModal";

const MODE_LABELS = ["osu!", "Taiko", "Catch", "Mania"];

interface Props {
  md5: string;
  mode: number;
  rx: boolean;
  onMode: (mode: number, rx: boolean) => void;
  onOpenDifficulty?: (md5: string, mode: number) => void;
  onPlayer: (id: number) => void;
  onBack: () => void;
  viewerToken?: string;
}

export function BeatmapView({ md5, mode, rx, onMode, onOpenDifficulty, onPlayer, onBack, viewerToken }: Props) {
  const { t } = useI18n();
  const [data, setData] = useState<BeatmapBoard | null>(null);
  const [error, setError] = useState("");
  const [notCached, setNotCached] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [detailScoreId, setDetailScoreId] = useState<number | null>(null);
  const [rankTarget, setRankTarget] = useState(2);
  const [rankNote, setRankNote] = useState("");
  const [rankMsg, setRankMsg] = useState("");
  const [rankSent, setRankSent] = useState(false);
  const tab = resolveRulesetTab(mode, rx);
  useEffect(() => {
    const controller = new AbortController();
    setData(null);
    setError("");
    setNotCached(false);
    setRankSent(false);
    setRankMsg("");
    void loadBeatmap(md5, mode, rx, { signal: controller.signal }).then(result => {
      if (controller.signal.aborted) return;
      if (result.ok) setData(result.data);
      // A 404 means this server has no cached metadata for the map (it was
      // never synced, or it is an unsubmitted map). That is an expected
      // state, not a server failure, so it gets its own friendly card
      // instead of the generic error box. The public endpoint deliberately
      // does not fetch from a mirror on demand.
      else if (result.error.status === 404) setNotCached(true);
      else setError(result.error.message);
    });
    return () => controller.abort();
  }, [md5, mode, rx, attempt]);

  const map = data?.beatmap;
  const heroCover = map ? beatmapCoverUrl(map.set_id, "cover") : null;
  if (notCached) {
    return (
      <section className="card map-board">
        <div className="section-head">
          <h2>{t("beatmapLeaderboard")}</h2>
          <button className="btn" onClick={onBack}>{t("back")}</button>
        </div>
        <div className="empty-state map-not-cached" role="status">
          <h3>Beatmap Metadata Not Cached / Unsubmitted</h3>
          <p>
            This server does not have metadata for this beatmap yet. It may not
            have been synced, or it may be an unsubmitted map that only exists
            in a player's client.
          </p>
          <p className="muted">
            MD5: <code className="map-md5">{md5}</code>
          </p>
          <div className="map-not-cached-actions">
            <button className="btn" onClick={onBack}>← Back</button>
            <button className="btn" onClick={() => setAttempt(n => n + 1)}>Retry</button>
          </div>
        </div>
      </section>
    );
  }
  return (
    <section className="card map-board">
      <div className="section-head">
        <h2>{t("beatmapLeaderboard")}</h2>
        <button className="btn" onClick={onBack}>{t("back")}</button>
      </div>
      {map && (
        <div
          className="map-details map-hero"
          style={
            heroCover
              ? {
                  backgroundImage: `linear-gradient(180deg, rgba(23, 26, 28, 0.45) 0%, rgba(23, 26, 28, 0.94) 100%), url("${heroCover}")`,
                }
              : undefined
          }
        >
          <h3>{map.artist} – {map.title} [{map.version}]</h3>
          {data?.difficulties && data.difficulties.length > 1 && (
            <div className="difficulty-switcher" aria-label="Difficulties">
              {data.difficulties.map(diff => {
                const mixedModes = data.difficulties!.some(d => d.mode !== data.difficulties![0].mode);
                const active = diff.md5 === md5;
                return (
                  <button
                    key={diff.md5}
                    type="button"
                    className={`difficulty-btn ${starRatingClass(diff.stars)}${active ? " active" : ""}`}
                    aria-pressed={active}
                    onClick={() => onOpenDifficulty?.(diff.md5, diff.mode)}
                  >
                    ★ {diff.stars.toFixed(2)} {diff.version}
                    {mixedModes && (
                      <span className="difficulty-mode">
                        {MODE_LABELS[diff.mode] ?? `Mode ${diff.mode}`}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          )}
          <div className="map-hero-badges">
            {map.set_id > 0 && <PreviewButton setId={map.set_id} />}
            <span className={`map-status ${beatmapStatusClass(map.status)}`}>
              {["Pending", "Pending", "Ranked", "Approved", "Qualified", "Loved"][map.status] ?? "Unranked"}
            </span>
            <span className={`star-pill ${starRatingClass(map.stars)}`}>★ {map.stars.toFixed(2)}</span>
            <span>{t("mappedBy")} {map.creator}</span>
            <span>{Math.round(map.bpm)} BPM</span>
            <span>{formatScoreNumber(map.max_combo)}× max combo</span>
            {map.set_id > 0 && (
              <a className="btn btn-sm" href={`/d/${map.set_id}`}>
                {t("downloadOsz")}
              </a>
            )}
          </div>
        </div>
      )}
      {viewerToken && map && ![2, 3].includes(map.status) && (
        <div className="profile-section">
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
            {(data?.pending_rank_request || rankSent) ? (
              <span className="map-status">{t("rankRequestPending")}</span>
            ) : (
              <>
                <select
                  aria-label="Rank request target"
                  value={rankTarget}
                  onChange={e => setRankTarget(Number(e.target.value))}
                >
                  <option value={2}>Ranked</option>
                  <option value={5}>Loved</option>
                </select>
                <input
                  aria-label="Rank request note"
                  maxLength={140}
                  value={rankNote}
                  onChange={e => setRankNote(e.target.value)}
                  placeholder={t("noteOptional")}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={async () => {
                    const r = await fetch(`/api/beatmaps/${md5}/rank-request`, {
                      method: "POST",
                      headers: {
                        "Content-Type": "application/json",
                        Authorization: `Bearer ${viewerToken}`,
                      },
                      body: JSON.stringify({ target_status: rankTarget, note: rankNote }),
                    });
                    if (r.ok) {
                      setRankSent(true);
                      setRankMsg("Rank request submitted.");
                    } else {
                      const err = await r.json().catch(() => null);
                      setRankMsg(err?.error || "Rank request failed.");
                    }
                  }}
                >
                  {t("requestRank")}
                </button>
              </>
            )}
            {rankMsg && <span className="muted">{rankMsg}</span>}
          </div>
        </div>
      )}
      <div className="tabs" aria-label="Beatmap ruleset">
        {RULESET_TABS.map(t => <button key={t.key} aria-pressed={tab.key === t.key}
          className={"btn " + (tab.key === t.key ? "active" : "")} onClick={() => onMode(t.mode, t.rx)}>
          {t.mode === 0 ? (t.rx ? "RX (Standard)" : "Vanilla") : t.label}
        </button>)}
      </div>
      {tab.experimental && <p className="notice-banner">{tab.statusTag} · Structural replay checks only.</p>}
      {map && [4,5].includes(map.status) && <p className="muted">Map scores only. These plays do not count toward global ranking.</p>}
      {error ? <div role="alert">{error} <button className="btn" onClick={() => setAttempt(n => n+1)}>{t("retry")}</button></div>
        : !data ? <p role="status">{t("loadingBeatmap")}</p>
        : !data.scores.length ? <div className="empty-state">No scores yet for {tab.label}.</div>
        : <div className="map-scroll" tabIndex={0} role="region" aria-label="Beatmap scores">
          <table>
            <thead><tr>{[t("rank"),t("player"),t("grade"),t("score"),t("accuracy"),t("combo"),t("mods"),"PP",t("verification"),t("replay"),t("details")].map((h, i) => <th key={i}>{h}</th>)}</tr></thead>
            <tbody>{data.scores.map(s => <tr key={s.score_id}>
              <td>#{s.rank}</td>
              <td><CountryChip code={s.country} /> <button className="link-btn" onClick={() => onPlayer(s.user_id)}>{s.username}</button></td>
              <td><GradeBadge grade={s.grade} /></td>
              <td>{formatScoreNumber(s.score)}</td><td>{s.accuracy.toFixed(2)}%</td>
              <td>{s.max_combo}×</td><td>{formatMods(s.mods)}</td><td>{s.pp.toFixed(2)}</td>
              <td><VerificationBadge status={s.verification_status} /></td>
              <td>{s.has_replay ? <a className="btn btn-sm" href={"/api/replays/" + s.score_id} download={s.score_id + ".osr"}>↓ .osr</a> : "—"}</td>
              <td><button type="button" className="btn btn-sm" onClick={() => setDetailScoreId(s.score_id)}>{t("details")}</button></td>
            </tr>)}</tbody>
          </table>
        </div>}
      {detailScoreId !== null && (
        <ScoreDetailModal
          scoreId={detailScoreId}
          onClose={() => setDetailScoreId(null)}
          onOpenPlayer={onPlayer}
        />
      )}
    </section>
  );
}
