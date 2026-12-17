import { useState } from "react";
import type { RecentScoreActivity, UserScoreEntry } from "../types";
import {
  beatmapCoverUrl,
  formatMods,
  formatScoreNumber,
  formatUtcTimestamp,
} from "../utils";
import { ClanTag, CountryChip, GradeBadge, VerificationBadge } from "./Badges";
import { ScoreDetailModal } from "./ScoreDetailModal";

type ScoreLike = UserScoreEntry | RecentScoreActivity;

interface ScoreCardProps {
  score: ScoreLike;
  onOpenMap: (md5: string, mode: number, rx: boolean) => void;
  onOpenPlayer?: (userId: number) => void;
}

function isActivity(score: ScoreLike): score is RecentScoreActivity {
  return "username" in score && "user_id" in score;
}

export function ScoreCard({ score, onOpenPlayer, onOpenMap }: ScoreCardProps) {
  const modsLabel = formatMods(score.mods);
  const [coverFailed, setCoverFailed] = useState(false);
  const [showDetail, setShowDetail] = useState(false);
  const cover =
    score.beatmap_set_id && score.beatmap_set_id > 0 && !coverFailed
      ? beatmapCoverUrl(score.beatmap_set_id, "list")
      : null;

  return (
    <article className="score-card">
      <div className="score-card-left">
        {cover ? (
          <img
            className="score-cover"
            src={cover}
            alt=""
            loading="lazy"
            width={72}
            height={40}
            onError={() => setCoverFailed(true)}
          />
        ) : (
          <span className="score-cover score-cover-fallback" aria-hidden="true" />
        )}
        <GradeBadge grade={score.grade} />
        <div className="score-card-info">
          <button
            type="button"
            className="link-btn score-card-title"
            onClick={() => onOpenMap(score.beatmap_md5, score.mode, score.mode === 0 && (score.mods & 128) !== 0)}
          >
            {score.beatmap_title}{" "}
            <span className="muted">[{score.beatmap_version}]</span>
          </button>
          <div className="score-card-meta">
            {isActivity(score) && (
              <span className="score-player-inline">
                <CountryChip code={score.country} />
                <ClanTag tag={score.clan_tag} />
                {onOpenPlayer ? (
                  <button
                    type="button"
                    className="link-btn"
                    onClick={() => onOpenPlayer(score.user_id)}
                  >
                    <strong>{score.username}</strong>
                  </button>
                ) : (
                  <strong>{score.username}</strong>
                )}
              </span>
            )}
            <span>{formatScoreNumber(score.score)} pts</span>
            <span>{score.max_combo}x</span>
            <span className="mods-pill">{modsLabel}</span>
            <VerificationBadge status={score.verification_status} />
            {!score.ranking_eligible && (
              <span
                className="eligibility-pill"
                title="Does not count toward competitive ranking in this ruleset"
              >
                Unranked
              </span>
            )}
            <span className="muted">{formatUtcTimestamp(score.created_at)}</span>
          </div>
        </div>
      </div>

      <div className="score-card-right">
        <div className="score-metrics">
          <strong className="score-pp">
            {score.ranking_eligible || score.pp > 0
              ? `${score.pp.toFixed(score.pp < 10 ? 2 : 0)}pp`
              : "0pp"}
          </strong>
          <span className="muted">{score.accuracy.toFixed(2)}%</span>
        </div>
        <button type="button" className="btn btn-sm" onClick={() => setShowDetail(true)}>
          Details
        </button>
        {score.has_replay && (
          <a
            className="btn btn-sm"
            href={`/api/replays/${score.id}`}
            download={`osu-rustmambo-replay-${score.id}.osr`}
            title="Download .osr replay file"
          >
            .osr
          </a>
        )}
      </div>
      {showDetail && (
        <ScoreDetailModal
          scoreId={score.id}
          onClose={() => setShowDetail(false)}
          onOpenMap={onOpenMap}
          onOpenPlayer={onOpenPlayer}
        />
      )}
    </article>
  );
}
