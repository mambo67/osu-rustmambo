import { useEffect, useState } from "react";
import { fetchScoreDetail } from "../api";
import type { ScoreDetail } from "../types";
import {
  beatmapCoverUrl,
  formatMods,
  formatScoreNumber,
  formatUtcTimestamp,
} from "../utils";
import { CountryChip, GradeBadge, VerificationBadge } from "./Badges";
import { ReplayViewerModal } from "./ReplayViewerModal";
import { useI18n } from "../i18n";

interface Props {
  scoreId: number;
  onClose: () => void;
  onOpenMap?: (md5: string, mode: number, rx: boolean) => void;
  onOpenPlayer?: (userId: number) => void;
}

const HIT_ROWS = [
  ["300", "count_300", "hit-300"],
  ["100", "count_100", "hit-100"],
  ["50", "count_50", "hit-50"],
  ["Miss", "count_miss", "hit-miss"],
] as const;

export function ScoreDetailModal({ scoreId, onClose, onOpenMap, onOpenPlayer }: Props) {
  const { t } = useI18n();
  const [detail, setDetail] = useState<ScoreDetail | null>(null);
  const [error, setError] = useState("");
  const [watching, setWatching] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    void fetchScoreDetail(scoreId, { signal: controller.signal }).then((result) => {
      if (controller.signal.aborted) return;
      if (result.ok) setDetail(result.data);
      else setError(result.error.message);
    });
    return () => controller.abort();
  }, [scoreId]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const cover = detail?.beatmap_set_id ? beatmapCoverUrl(detail.beatmap_set_id, "cover") : null;
  const totalHits = detail
    ? detail.count_300 + detail.count_100 + detail.count_50 + detail.count_miss
    : 0;

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal-card" role="dialog" aria-modal="true" aria-label="Score details">
        <div className="section-head">
          <h3>{t("scoreDetails")}</h3>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            {t("close")}
          </button>
        </div>
        {error ? (
          <div className="msg err" role="alert">
            Failed to load score: {error}
          </div>
        ) : !detail ? (
          <p role="status">{t("loadingScore")}</p>
        ) : (
          <>
            {cover && <img className="score-detail-cover" src={cover} alt="" loading="lazy" />}
            <div className="score-detail-title">
              <GradeBadge grade={detail.grade} />
              <div>
                <strong>
                  {detail.beatmap_artist ? `${detail.beatmap_artist} - ` : ""}
                  {detail.beatmap_title}{" "}
                  <span className="muted">[{detail.beatmap_version}]</span>
                </strong>
                <div className="muted">
                  <CountryChip code={detail.country} /> {detail.username}
                  {detail.beatmap_stars !== null && ` · ★ ${detail.beatmap_stars.toFixed(2)}`}
                  {detail.rx ? " · RX" : ""}
                </div>
              </div>
            </div>
            <div className="profile-stats-grid">
              <div className="mini-stat">
                <span className="muted">PP</span>
                <strong>{detail.pp.toFixed(detail.pp < 10 ? 2 : 0)}pp</strong>
              </div>
              <div className="mini-stat">
                <span className="muted">{t("accuracy")}</span>
                <strong>{detail.accuracy.toFixed(2)}%</strong>
              </div>
              <div className="mini-stat">
                <span className="muted">{t("combo")}</span>
                <strong>
                  {detail.max_combo}x
                  {detail.beatmap_max_combo ? ` / ${detail.beatmap_max_combo}x` : ""}
                </strong>
              </div>
              <div className="mini-stat">
                <span className="muted">{t("score")}</span>
                <strong>{formatScoreNumber(detail.score)}</strong>
              </div>
              <div className="mini-stat">
                <span className="muted">{t("mods")}</span>
                <strong>{formatMods(detail.mods)}</strong>
              </div>
              <div className="mini-stat">
                <span className="muted">{t("played")}</span>
                <strong>{formatUtcTimestamp(detail.created_at)}</strong>
              </div>
            </div>
            <div className="hit-bars" aria-label="Hit counts">
              {HIT_ROWS.map(([label, key, tone]) => (
                <div key={key} className="hit-bar-row">
                  <span className="hit-bar-label">{label}</span>
                  <span className="hit-bar-track">
                    <span
                      className={`hit-bar-fill ${tone}`}
                      style={{
                        width: `${totalHits > 0 ? (detail[key] / totalHits) * 100 : 0}%`,
                      }}
                    />
                  </span>
                  <strong>{formatScoreNumber(detail[key])}</strong>
                </div>
              ))}
            </div>
            <div className="score-detail-meta">
              <VerificationBadge status={detail.verification_status} />
              {!detail.ranking_eligible && <span className="eligibility-pill">{t("unranked")}</span>}
            </div>
            <div className="modal-actions">
              {onOpenMap && (
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    onClose();
                    onOpenMap(detail.beatmap_md5, detail.mode, detail.rx);
                  }}
                >
                  {t("openBeatmap")}
                </button>
              )}
              {onOpenPlayer && (
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    onClose();
                    onOpenPlayer(detail.user_id);
                  }}
                >
                  {t("openPlayer")}
                </button>
              )}
              {detail.has_replay && (
                <a
                  className="btn"
                  href={`/api/replays/${detail.id}`}
                  download={`osu-rustmambo-replay-${detail.id}.osr`}
                >
                  {t("downloadOsr")}
                </a>
              )}
              {detail.has_replay && (
                <button type="button" className="btn" onClick={() => setWatching(true)}>
                  {t("watchReplay")}
                </button>
              )}
            </div>
          </>
        )}
      </div>
      {watching && <ReplayViewerModal scoreId={scoreId} onClose={() => setWatching(false)} />}
    </div>
  );
}
