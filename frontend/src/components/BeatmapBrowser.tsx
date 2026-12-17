import { useEffect, useState } from "react";
import { searchBeatmaps } from "../api";
import type { BeatmapSearchItem, BeatmapSearchSort } from "../types";
import {
  beatmapCoverUrl,
  beatmapStatusClass,
  formatScoreNumber,
  starRatingClass,
} from "../utils";

interface Props {
  onOpenMap: (md5: string, mode: number) => void;
  refreshRevision: number;
}

const PAGE_SIZE = 24;
const MODE_LABELS = ["osu!", "Taiko", "Catch", "Mania"];
const STATUS_LABELS: Record<number, string> = {
  0: "Pending",
  2: "Ranked",
  3: "Approved",
  4: "Qualified",
  5: "Loved",
};

function parseStars(value: string): number | undefined {
  if (!value.trim()) return undefined;
  const parsed = Number(value);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : Number.NaN;
}

export function BeatmapBrowser({ onOpenMap, refreshRevision }: Props) {
  const [text, setText] = useState("");
  const [mode, setMode] = useState("");
  const [status, setStatus] = useState("");
  const [minStars, setMinStars] = useState("");
  const [maxStars, setMaxStars] = useState("");
  const [sort, setSort] = useState<BeatmapSearchSort>("default");
  const [offset, setOffset] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [items, setItems] = useState<BeatmapSearchItem[]>([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  const min = parseStars(minStars);
  const max = parseStars(maxStars);
  const rangeError =
    Number.isNaN(min) || Number.isNaN(max)
      ? "Star range must be a number of 0 or more."
      : min !== undefined && max !== undefined && min > max
        ? "Minimum stars must not exceed maximum stars."
        : "";

  useEffect(() => {
    if (rangeError) {
      setLoading(false);
      return;
    }
    const controller = new AbortController();
    setLoading(true);
    const timer = window.setTimeout(async () => {
      const result = await searchBeatmaps(
        {
          q: text,
          mode: mode === "" ? undefined : Number(mode),
          status: status === "" ? undefined : Number(status),
          minStars: min,
          maxStars: max,
          sort,
          limit: PAGE_SIZE,
          offset,
        },
        { signal: controller.signal },
      );
      if (controller.signal.aborted) return;
      setLoading(false);
      if (result.ok) {
        setItems(Array.isArray(result.data.items) ? result.data.items : []);
        setTotal(typeof result.data.total === "number" ? result.data.total : 0);
        setError("");
      } else if (result.error.kind !== "aborted") {
        setError(result.error.message);
      }
    }, 250);
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
    // min/max are derived from the star inputs on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text, mode, status, minStars, maxStars, sort, offset, attempt, refreshRevision, rangeError]);

  const resetPage = () => setOffset(0);
  const firstShown = total === 0 ? 0 : offset + 1;
  const lastShown = offset + items.length;

  return (
    <section className="card beatmap-browser" aria-label="Beatmaps browser">
      <div className="section-head">
        <div>
          <h2 style={{ margin: 0, fontSize: 18 }}>Beatmaps</h2>
          <div className="muted">
            Browse beatmaps cached on this server and open their leaderboards.
          </div>
        </div>
        <span className="muted" role="status">
          {loading ? "Searching…" : `${formatScoreNumber(total)} beatmap${total === 1 ? "" : "s"}`}
        </span>
      </div>

      <div className="beatmap-filters" role="search">
        <label className="beatmap-filter-search">
          <span className="muted">Search</span>
          <input
            type="search"
            autoComplete="off"
            aria-label="Search beatmaps"
            placeholder="Title, artist, difficulty or mapper…"
            value={text}
            onChange={e => {
              setText(e.target.value);
              resetPage();
            }}
          />
        </label>
        <label>
          <span className="muted">Mode</span>
          <select
            aria-label="Beatmap mode"
            value={mode}
            onChange={e => {
              setMode(e.target.value);
              resetPage();
            }}
          >
            <option value="">All modes</option>
            {MODE_LABELS.map((label, id) => (
              <option key={id} value={id}>{label}</option>
            ))}
          </select>
        </label>
        <label>
          <span className="muted">Status</span>
          <select
            aria-label="Beatmap status"
            value={status}
            onChange={e => {
              setStatus(e.target.value);
              resetPage();
            }}
          >
            <option value="">All statuses</option>
            {Object.entries(STATUS_LABELS).map(([value, label]) => (
              <option key={value} value={value}>{label}</option>
            ))}
          </select>
        </label>
        <label>
          <span className="muted">Min ★</span>
          <input
            type="number"
            min="0"
            step="0.1"
            inputMode="decimal"
            aria-label="Minimum stars"
            placeholder="0.0"
            value={minStars}
            onChange={e => {
              setMinStars(e.target.value);
              resetPage();
            }}
          />
        </label>
        <label>
          <span className="muted">Max ★</span>
          <input
            type="number"
            min="0"
            step="0.1"
            inputMode="decimal"
            aria-label="Maximum stars"
            placeholder="Any"
            value={maxStars}
            onChange={e => {
              setMaxStars(e.target.value);
              resetPage();
            }}
          />
        </label>
        <label>
          <span className="muted">Sort</span>
          <select
            aria-label="Sort beatmaps"
            value={sort}
            onChange={e => {
              setSort(e.target.value as BeatmapSearchSort);
              resetPage();
            }}
          >
            <option value="default">Ranked first</option>
            <option value="stars_desc">Highest ★</option>
            <option value="stars_asc">Lowest ★</option>
            <option value="bpm_desc">Highest BPM</option>
            <option value="title_asc">Title A–Z</option>
          </select>
        </label>
      </div>

      {rangeError ? (
        <div className="msg err" role="alert">{rangeError}</div>
      ) : error ? (
        <div className="msg err error-banner" role="alert">
          <span>Beatmap search unavailable: {error}</span>
          <button type="button" className="btn btn-sm" onClick={() => setAttempt(n => n + 1)}>
            Retry
          </button>
        </div>
      ) : loading && items.length === 0 ? (
        <p className="muted" role="status">Loading beatmaps…</p>
      ) : items.length === 0 ? (
        <div className="empty-state">
          No cached beatmaps match these filters yet.
        </div>
      ) : (
        <div className="beatmap-list">
          {items.map(map => {
            const cover = beatmapCoverUrl(map.set_id, "card");
            return (
              <button
                key={map.md5}
                type="button"
                className="beatmap-card"
                style={
                  cover
                    ? {
                        backgroundImage: `linear-gradient(90deg, rgba(24, 27, 31, 0.94) 0%, rgba(24, 27, 31, 0.86) 55%, rgba(24, 27, 31, 0.72) 100%), url("${cover}")`,
                      }
                    : undefined
                }
                onClick={() => onOpenMap(map.md5, map.mode)}
              >
                <span className="beatmap-card-main">
                  <span className="beatmap-card-title-row">
                    <span className={`map-status ${beatmapStatusClass(map.status)}`}>
                      {STATUS_LABELS[map.status] ?? "Unranked"}
                    </span>
                    <span className={`star-pill ${starRatingClass(map.stars)}`}>
                      ★ {map.stars.toFixed(2)}
                    </span>
                    <span className="beatmap-mode-tag">
                      {MODE_LABELS[map.mode] ?? `Mode ${map.mode}`}
                    </span>
                  </span>
                  <strong>{map.artist} - {map.title} [{map.version}]</strong>
                  <span className="muted">Mapped by {map.creator}</span>
                </span>
                <span className="beatmap-card-meta">
                  <span>{Math.round(map.bpm)} BPM</span>
                  <span>{formatScoreNumber(map.max_combo)}× max combo</span>
                  <span className="beatmap-score-count">
                    {formatScoreNumber(map.score_count)} score{map.score_count === 1 ? "" : "s"} on this server
                  </span>
                </span>
              </button>
            );
          })}
        </div>
      )}

      <div className="beatmap-pagination">
        <button
          type="button"
          className="btn btn-sm"
          disabled={offset === 0 || loading}
          onClick={() => setOffset(value => Math.max(0, value - PAGE_SIZE))}
        >
          ← Prev
        </button>
        <span className="muted" role="status">
          {total === 0 ? "0 of 0" : `${firstShown}–${lastShown} of ${formatScoreNumber(total)}`}
        </span>
        <button
          type="button"
          className="btn btn-sm"
          disabled={offset + PAGE_SIZE >= total || loading}
          onClick={() => setOffset(value => value + PAGE_SIZE)}
        >
          Next →
        </button>
      </div>
    </section>
  );
}
