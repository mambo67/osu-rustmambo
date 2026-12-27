import { useEffect, useState } from "react";
import { searchBeatmaps } from "../api";
import { useI18n } from "../i18n";
import type { BeatmapSearchItem, BeatmapSearchSort } from "../types";
import {
  beatmapCoverUrl,
  beatmapStatusClass,
  formatScoreNumber,
  starRatingClass,
} from "../utils";
import { PreviewButton } from "./PreviewButton";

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
const SORTS: BeatmapSearchSort[] = [
  "default",
  "stars_desc",
  "stars_asc",
  "bpm_desc",
  "title_asc",
];

interface BrowserFilters {
  text: string;
  mode: string;
  status: string;
  minStars: string;
  maxStars: string;
  sort: BeatmapSearchSort;
  hasScores: boolean;
  offset: number;
}

const EMPTY_FILTERS: BrowserFilters = {
  text: "",
  mode: "",
  status: "",
  minStars: "",
  maxStars: "",
  sort: "default",
  hasScores: false,
  offset: 0,
};

/** Reads the browser filters back from the `?view=beatmaps` URL params. */
function filtersFromUrl(): BrowserFilters {
  if (typeof window === "undefined") return EMPTY_FILTERS;
  const params = new URLSearchParams(window.location.search);
  const sort = params.get("sort") as BeatmapSearchSort | null;
  const offset = Number(params.get("offset") ?? "0");
  return {
    text: params.get("q") ?? "",
    mode: params.get("mode") ?? "",
    status: params.get("status") ?? "",
    minStars: params.get("min_stars") ?? "",
    maxStars: params.get("max_stars") ?? "",
    sort: sort && SORTS.includes(sort) ? sort : "default",
    hasScores: params.get("has_scores") === "1" || params.get("has_scores") === "true",
    offset: Number.isInteger(offset) && offset > 0 ? offset : 0,
  };
}

function parseStars(value: string): number | undefined {
  if (!value.trim()) return undefined;
  const parsed = Number(value);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : Number.NaN;
}

export function BeatmapBrowser({ onOpenMap, refreshRevision }: Props) {
  const { t } = useI18n();
  const [initial] = useState(filtersFromUrl);
  const [text, setText] = useState(initial.text);
  const [mode, setMode] = useState(initial.mode);
  const [status, setStatus] = useState(initial.status);
  const [minStars, setMinStars] = useState(initial.minStars);
  const [maxStars, setMaxStars] = useState(initial.maxStars);
  const [sort, setSort] = useState<BeatmapSearchSort>(initial.sort);
  const [hasScores, setHasScores] = useState(initial.hasScores);
  const [offset, setOffset] = useState(initial.offset);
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

  // Keep the URL in sync (replaceState, no history spam) so a filtered
  // browser view can be shared and survives back/forward navigation.
  useEffect(() => {
    if (typeof window === "undefined") return;
    const url = new URL(window.location.href);
    if (url.searchParams.get("view") !== "beatmaps") return;
    const setOrDelete = (key: string, value: string) => {
      if (value) url.searchParams.set(key, value);
      else url.searchParams.delete(key);
    };
    setOrDelete("q", text.trim());
    setOrDelete("mode", mode);
    setOrDelete("status", status);
    setOrDelete("min_stars", minStars.trim());
    setOrDelete("max_stars", maxStars.trim());
    setOrDelete("sort", sort === "default" ? "" : sort);
    setOrDelete("has_scores", hasScores ? "1" : "");
    setOrDelete("offset", offset > 0 ? String(offset) : "");
    window.history.replaceState(window.history.state, "", url);
  }, [text, mode, status, minStars, maxStars, sort, hasScores, offset]);

  // Restore filters on back/forward.
  useEffect(() => {
    const onPopState = () => {
      const restored = filtersFromUrl();
      setText(restored.text);
      setMode(restored.mode);
      setStatus(restored.status);
      setMinStars(restored.minStars);
      setMaxStars(restored.maxStars);
      setSort(restored.sort);
      setHasScores(restored.hasScores);
      setOffset(restored.offset);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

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
          hasScores,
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
  }, [text, mode, status, minStars, maxStars, sort, hasScores, offset, attempt, refreshRevision, rangeError]);

  const resetPage = () => setOffset(0);
  const firstShown = total === 0 ? 0 : offset + 1;
  const lastShown = offset + items.length;

  const filtersActive =
    text.trim() !== "" ||
    mode !== "" ||
    status !== "" ||
    minStars.trim() !== "" ||
    maxStars.trim() !== "" ||
    sort !== "default" ||
    hasScores;
  const resetFilters = () => {
    setText("");
    setMode("");
    setStatus("");
    setMinStars("");
    setMaxStars("");
    setSort("default");
    setHasScores(false);
    setOffset(0);
  };
  const starRangeActive = (lo: string, hi: string) =>
    minStars === lo && maxStars === hi;
  const toggleStarRange = (lo: string, hi: string) => {
    if (starRangeActive(lo, hi)) {
      setMinStars("");
      setMaxStars("");
    } else {
      setMinStars(lo);
      setMaxStars(hi);
    }
    resetPage();
  };
  const chips: Array<{ label: string; active: boolean; onClick: () => void }> = [
    {
      label: t("hasScores"),
      active: hasScores,
      onClick: () => {
        setHasScores((value) => !value);
        resetPage();
      },
    },
    {
      label: "osu!",
      active: mode === "0",
      onClick: () => {
        setMode(mode === "0" ? "" : "0");
        resetPage();
      },
    },
    {
      label: "Ranked",
      active: status === "2",
      onClick: () => {
        setStatus(status === "2" ? "" : "2");
        resetPage();
      },
    },
    {
      label: "3★–5★",
      active: starRangeActive("3", "5"),
      onClick: () => toggleStarRange("3", "5"),
    },
    {
      label: "5★–7★",
      active: starRangeActive("5", "7"),
      onClick: () => toggleStarRange("5", "7"),
    },
    {
      label: "7★+",
      active: starRangeActive("7", ""),
      onClick: () => toggleStarRange("7", ""),
    },
  ];

  return (
    <section className="card beatmap-browser" aria-label="Beatmaps browser">
      <div className="section-head">
        <div>
          <h2 style={{ margin: 0, fontSize: 18 }}>{t("beatmaps")}</h2>
          <div className="muted">{t("beatmapsSub")}</div>
        </div>
        <span className="muted" role="status">
          {loading ? "Searching…" : `${formatScoreNumber(total)} beatmap${total === 1 ? "" : "s"}`}
        </span>
      </div>

      <div className="quick-chips" aria-label="Quick filters">
        {chips.map((chip) => (
          <button
            key={chip.label}
            type="button"
            className={`quick-chip${chip.active ? " active" : ""}`}
            aria-pressed={chip.active}
            onClick={chip.onClick}
          >
            {chip.label}
          </button>
        ))}
        {filtersActive && (
          <button type="button" className="quick-chip quick-chip-reset" onClick={resetFilters}>
            {t("reset")}
          </button>
        )}
      </div>

      <div className="beatmap-filters" role="search">
        <label className="beatmap-filter-search">
          <span className="muted">{t("search")}</span>
          <input
            type="search"
            autoComplete="off"
            aria-label="Search beatmaps"
            placeholder={t("searchBeatmapsPlaceholder")}
            value={text}
            onChange={e => {
              setText(e.target.value);
              resetPage();
            }}
          />
        </label>
        <label>
          <span className="muted">{t("mode")}</span>
          <select
            aria-label="Beatmap mode"
            value={mode}
            onChange={e => {
              setMode(e.target.value);
              resetPage();
            }}
          >
            <option value="">{t("allModes")}</option>
            {MODE_LABELS.map((label, id) => (
              <option key={id} value={id}>{label}</option>
            ))}
          </select>
        </label>
        <label>
          <span className="muted">{t("status")}</span>
          <select
            aria-label="Beatmap status"
            value={status}
            onChange={e => {
              setStatus(e.target.value);
              resetPage();
            }}
          >
            <option value="">{t("allStatuses")}</option>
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
          <span className="muted">{t("sort")}</span>
          <select
            aria-label="Sort beatmaps"
            value={sort}
            onChange={e => {
              setSort(e.target.value as BeatmapSearchSort);
              resetPage();
            }}
          >
            <option value="default">{t("sortDefault")}</option>
            <option value="stars_desc">{t("sortStarsDesc")}</option>
            <option value="stars_asc">{t("sortStarsAsc")}</option>
            <option value="bpm_desc">{t("sortBpmDesc")}</option>
            <option value="title_asc">{t("sortTitleAsc")}</option>
          </select>
        </label>
      </div>

      {rangeError ? (
        <div className="msg err" role="alert">{rangeError}</div>
      ) : error ? (
        <div className="msg err error-banner" role="alert">
          <span>Beatmap search unavailable: {error}</span>
          <button type="button" className="btn btn-sm" onClick={() => setAttempt(n => n + 1)}>
            {t("retry")}
          </button>
        </div>
      ) : loading && items.length === 0 ? (
        <p className="muted" role="status">{t("loadingBeatmaps")}</p>
      ) : items.length === 0 ? (
        <div className="empty-state">{t("noBeatmapsMatch")}</div>
      ) : (
        <div className="beatmap-list">
          {items.map(map => {
            const cover = beatmapCoverUrl(map.set_id, "card");
            return (
              <article
                key={map.md5}
                className="beatmap-card"
                role="button"
                tabIndex={0}
                aria-label={`${map.artist} - ${map.title} [${map.version}]`}
                style={
                  cover
                    ? {
                        backgroundImage: `linear-gradient(90deg, rgba(24, 27, 31, 0.94) 0%, rgba(24, 27, 31, 0.86) 55%, rgba(24, 27, 31, 0.72) 100%), url("${cover}")`,
                      }
                    : undefined
                }
                onClick={() => onOpenMap(map.md5, map.mode)}
                onKeyDown={e => {
                  if (e.target === e.currentTarget && (e.key === "Enter" || e.key === " ")) {
                    e.preventDefault();
                    onOpenMap(map.md5, map.mode);
                  }
                }}
              >
                <span className="beatmap-card-main">
                  <span className="beatmap-card-title-row">
                    {map.set_id > 0 && <PreviewButton setId={map.set_id} />}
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
              </article>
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
          {t("prev")}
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
          {t("next")}
        </button>
      </div>
    </section>
  );
}
