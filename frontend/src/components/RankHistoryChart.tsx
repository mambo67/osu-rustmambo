import { useState } from "react";
import type { RankHistoryPoint } from "../types";

type Metric = "rank" | "pp";

const WIDTH = 640;
const HEIGHT = 220;
const PAD = { top: 16, right: 16, bottom: 28, left: 48 };

/** Pure inline SVG rank/PP history graph (no chart library). */
export function RankHistoryChart({ points }: { points: RankHistoryPoint[] }) {
  const [metric, setMetric] = useState<Metric>("rank");
  const [hover, setHover] = useState<RankHistoryPoint | null>(null);

  const usable = points.filter(
    (p) => metric === "pp" || (p.global_rank !== null && p.global_rank > 0),
  );
  const values = usable.map((p) => (metric === "rank" ? (p.global_rank as number) : p.pp));
  const min = values.length ? Math.min(...values) : 0;
  const max = values.length ? Math.max(...values) : 1;
  const span = max - min || 1;
  const innerW = WIDTH - PAD.left - PAD.right;
  const innerH = HEIGHT - PAD.top - PAD.bottom;

  const x = (i: number) =>
    usable.length <= 1 ? PAD.left + innerW / 2 : PAD.left + (i / (usable.length - 1)) * innerW;
  const y = (v: number) => {
    const ratio = (v - min) / span;
    // Rank axis is inverted so #1 sits at the top, like osu!.
    return metric === "rank"
      ? PAD.top + ratio * innerH
      : PAD.top + (1 - ratio) * innerH;
  };
  const coords = usable.map((p, i) => [x(i), y(values[i])] as const);
  const line = coords.map(([cx, cy]) => `${cx},${cy}`).join(" ");
  const area =
    coords.length > 1
      ? `M ${coords[0][0]} ${PAD.top + innerH} ` +
        coords.map(([cx, cy]) => `L ${cx} ${cy}`).join(" ") +
        ` L ${coords[coords.length - 1][0]} ${PAD.top + innerH} Z`
      : "";
  const formatValue = (v: number) =>
    metric === "rank" ? `#${Math.round(v)}` : `${v.toFixed(v < 10 ? 2 : 0)}pp`;

  return (
    <div className="rank-history">
      <div className="section-head">
        <h3>Rank / PP History</h3>
        <div className="tabs" role="tablist" aria-label="History metric">
          {(["rank", "pp"] as Metric[]).map((m) => (
            <button
              key={m}
              type="button"
              role="tab"
              aria-selected={metric === m}
              className={`btn btn-sm ${metric === m ? "active" : ""}`}
              onClick={() => setMetric(m)}
            >
              {m === "rank" ? "Rank" : "PP"}
            </button>
          ))}
        </div>
      </div>
      {usable.length === 0 ? (
        <div className="empty-state">
          No rank history yet. Daily snapshots appear here after ranking-eligible plays.
        </div>
      ) : (
        <>
          <svg
            className="rank-history-svg"
            viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
            role="img"
            aria-label={`${metric === "rank" ? "Rank" : "PP"} history graph`}
          >
            <defs>
              <linearGradient id="rank-history-fill" x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="currentColor" stopOpacity="0.35" />
                <stop offset="100%" stopColor="currentColor" stopOpacity="0.02" />
              </linearGradient>
            </defs>
            <text x={PAD.left - 8} y={PAD.top + 4} textAnchor="end" className="rank-history-axis">
              {formatValue(metric === "rank" ? min : max)}
            </text>
            <text
              x={PAD.left - 8}
              y={PAD.top + innerH}
              textAnchor="end"
              className="rank-history-axis"
            >
              {formatValue(metric === "rank" ? max : min)}
            </text>
            <text x={PAD.left} y={HEIGHT - 8} className="rank-history-axis">
              {usable[0].day}
            </text>
            {usable.length > 1 && (
              <text x={WIDTH - PAD.right} y={HEIGHT - 8} textAnchor="end" className="rank-history-axis">
                {usable[usable.length - 1].day}
              </text>
            )}
            {area && <path d={area} fill="url(#rank-history-fill)" stroke="none" />}
            {coords.length > 1 && (
              <polyline points={line} fill="none" stroke="currentColor" strokeWidth="2" />
            )}
            {usable.map((p, i) => (
              <circle
                key={p.day}
                cx={coords[i][0]}
                cy={coords[i][1]}
                r="4"
                className="rank-history-point"
                tabIndex={0}
                onMouseEnter={() => setHover(p)}
                onMouseLeave={() => setHover(null)}
                onFocus={() => setHover(p)}
                onBlur={() => setHover(null)}
              >
                <title>
                  {p.day}: {p.global_rank ? `#${p.global_rank}` : "Unranked"} · {p.pp.toFixed(0)}pp
                </title>
              </circle>
            ))}
          </svg>
          <div className="muted rank-history-caption" role="status">
            {hover
              ? `${hover.day}: ${hover.global_rank ? `#${hover.global_rank}` : "Unranked"} · ${hover.pp.toFixed(0)}pp · ${hover.accuracy.toFixed(2)}%`
              : usable.length === 1
                ? `First snapshot on ${usable[0].day} — the graph fills in as more days are recorded.`
                : `${usable.length} daily snapshot(s), last 90 days.`}
          </div>
        </>
      )}
    </div>
  );
}
