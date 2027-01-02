import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { t } from "../i18n";
import { renderReplayFrame, type ReplayViewerData } from "../replayCanvas";
import { computeLiveKps, computeReplayStats } from "../replayStats";
import { formatMods } from "../utils";

const MODE_NAMES: Record<number, string> = {
  0: "osu!standard",
  1: "osu!taiko",
  2: "osu!catch",
  3: "osu!mania",
};

const SPEEDS = [0.5, 1, 1.5, 2];

const KEY_LABELS: Record<number, string[]> = {
  0: ["M1", "M2", "K1", "K2"],
  1: ["L-Don", "L-Kat", "R-Don", "R-Kat"],
  2: ["DASH"],
  3: ["K1", "K2", "K3", "K4"],
};

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA" || target.isContentEditable;
}

export function ReplayViewerModal({
  scoreId,
  token,
  initialShowStats = false,
  onClose,
}: {
  scoreId: number;
  token?: string;
  initialShowStats?: boolean;
  onClose: () => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [data, setData] = useState<ReplayViewerData | null>(null);
  const [error, setError] = useState("");
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState(1);
  const [time, setTime] = useState(0);
  const [showStats, setShowStats] = useState(initialShowStats);

  useEffect(() => {
    const controller = new AbortController();
    setData(null);
    setError("");
    setPlaying(false);
    setTime(0);
    setShowStats(initialShowStats);

    const h: Record<string, string> = {};
    if (token) h.Authorization = `Bearer ${token}`;
    fetch(`/api/replays/${scoreId}/data`, { headers: h, signal: controller.signal })
      .then((r) => (r.ok ? r.json() : Promise.reject(new Error(t("replayUnavailable")))))
      .then((payload) => {
        if (!controller.signal.aborted) setData(payload);
      })
      .catch((e) => {
        if (controller.signal.aborted || e?.name === "AbortError") return;
        setError(String(e.message || e));
      });

    return () => controller.abort();
  }, [scoreId, token, initialShowStats]);

  const duration = data?.frames.length ? data.frames[data.frames.length - 1][0] : 0;
  const mode = data?.score.mode ?? 0;

  // Bind shortcuts before the newly loaded timeline can receive its first key.
  useLayoutEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onClose();
        return;
      }
      if (!data || isEditableTarget(e.target)) return;
      if (e.key === " " || e.code === "Space") {
        e.preventDefault();
        setPlaying((p) => !p);
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        const delta = e.shiftKey ? 1000 : 5000;
        setTime((prev) => Math.max(0, prev - delta));
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        const delta = e.shiftKey ? 1000 : 5000;
        setTime((prev) => Math.min(duration, prev + delta));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setSpeed((cur) => SPEEDS[Math.min(SPEEDS.length - 1, SPEEDS.indexOf(cur) + 1)] ?? cur);
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        setSpeed((cur) => SPEEDS[Math.max(0, SPEEDS.indexOf(cur) - 1)] ?? cur);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose, data, duration]);

  useEffect(() => {
    if (!playing) return;
    let raf = 0;
    let last = performance.now();
    const tick = (now: number) => {
      const dt = (now - last) * speed;
      last = now;
      setTime((prev) => {
        const next = prev + dt;
        if (next >= duration) {
          setPlaying(false);
          return duration;
        }
        return next;
      });
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [playing, speed, duration]);

  useEffect(() => {
    const cv = canvasRef.current;
    if (!cv || !data) return;
    const dpr = window.devicePixelRatio || 1;
    cv.width = 512 * dpr;
    cv.height = 384 * dpr;
    const ctx = cv.getContext("2d");
    if (!ctx) return;
    ctx.scale(dpr, dpr);
    renderReplayFrame(ctx, data, time);
  }, [data, time]);

  const stats = useMemo(() => (data ? computeReplayStats(data) : null), [data]);
  const liveKps = useMemo(
    () => (data ? computeLiveKps(data.frames, time, mode) : 0),
    [data, time, mode],
  );

  const modeName = MODE_NAMES[mode] ?? "osu!standard";
  const keyLabels = KEY_LABELS[mode] ?? KEY_LABELS[0];
  const maxBucketCount = stats
    ? Math.max(1, ...stats.histogram.map((b) => b.count))
    : 1;

  return (
    <div
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="card" role="dialog" aria-label="Replay viewer">
        <div className="section-head">
          <h3>{t("replayViewer")}</h3>
          <button type="button" className="btn" onClick={onClose}>
            {t("close")}
          </button>
        </div>
        {error ? (
          <div role="alert">{error}</div>
        ) : !data ? (
          <p>{t("loadingReplay")}</p>
        ) : (
          <>
            <div
              className="muted"
              style={{ display: "flex", gap: 8, flexWrap: "wrap", marginBottom: 8, fontSize: 13 }}
            >
              {data.score.username && <strong>{data.score.username}</strong>}
              <span>{modeName}</span>
              <span>{formatMods(data.beatmap.mods)}</span>
              {typeof data.score.accuracy === "number" && (
                <span>{data.score.accuracy.toFixed(2)}%</span>
              )}
              {typeof data.score.max_combo === "number" && (
                <span>{data.score.max_combo}x</span>
              )}
              {data.truncated && (
                <span className="eligibility-pill">{t("replayTruncated")}</span>
              )}
              {stats?.timewarpSuspect && (
                <span className="eligibility-pill" style={{ borderColor: "#f59e0b", color: "#fbbf24" }}>
                  Fast cadence
                </span>
              )}
            </div>
            <canvas ref={canvasRef} style={{ width: "100%", maxWidth: 512, aspectRatio: "4/3" }} />
            <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap", marginTop: 8 }}>
              <button
                type="button"
                className="btn"
                aria-label="Seek back 5 seconds"
                onClick={() => setTime((prev) => Math.max(0, prev - 5000))}
              >
                -5s
              </button>
              <button type="button" className="btn" onClick={() => setPlaying((p) => !p)}>
                {playing ? t("pause") : t("play")}
              </button>
              <button
                type="button"
                className="btn"
                aria-label="Seek forward 5 seconds"
                onClick={() => setTime((prev) => Math.min(duration, prev + 5000))}
              >
                +5s
              </button>
              <select
                aria-label="Speed"
                value={speed}
                onChange={(e) => setSpeed(Number(e.target.value))}
                style={{ width: "auto", minWidth: 72 }}
              >
                {SPEEDS.map((s) => (
                  <option key={s} value={s}>
                    {s}x
                  </option>
                ))}
              </select>
              <input
                aria-label="Timeline"
                type="range"
                min={0}
                max={duration}
                value={time}
                onChange={(e) => setTime(Number(e.target.value))}
                style={{ flex: "1 1 160px", minHeight: "auto", padding: 0 }}
              />
              <span>
                {(time / 1000).toFixed(1)}s / {(duration / 1000).toFixed(1)}s
              </span>
            </div>

            {stats && (
              <div
                style={{
                  display: "flex",
                  gap: 10,
                  flexWrap: "wrap",
                  alignItems: "center",
                  marginTop: 8,
                  fontSize: 12,
                }}
                className="muted"
              >
                <span>
                  KPS: <strong>{liveKps.toFixed(1)}</strong> (peak {stats.peakKps})
                </span>
                <span>
                  Median dt:{" "}
                  <strong>{stats.medianDtMs !== null ? `${stats.medianDtMs.toFixed(1)}ms` : "-"}</strong>
                </span>
                <span>
                  Min dt:{" "}
                  <strong>
                    {stats.minPositiveDtMs !== null ? `${stats.minPositiveDtMs.toFixed(1)}ms` : "-"}
                  </strong>
                </span>
                {stats.approxUr !== null && (
                  <span>
                    UR: <strong>{stats.approxUr.toFixed(1)}</strong>
                  </span>
                )}
                <span>
                  Keys:{" "}
                  {keyLabels
                    .map((label, i) => `${label}:${stats.keyCounts[i] ?? 0}`)
                    .join(" ")}
                </span>
                <button
                  type="button"
                  className="btn"
                  style={{ marginLeft: "auto", fontSize: 11, padding: "3px 8px" }}
                  aria-expanded={showStats}
                  onClick={() => setShowStats((v) => !v)}
                >
                  {showStats ? "Hide frametime" : "Frametime stats"}
                </button>
              </div>
            )}

            {stats && showStats && (
              <div
                data-testid="frametime-panel"
                style={{
                  marginTop: 10,
                  padding: 10,
                  borderRadius: 6,
                  background: "var(--bg)",
                  border: "1px solid var(--border)",
                  fontSize: 11.5,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", marginBottom: 6 }}>
                  <strong>Frametime distribution ({stats.frameCount} frames)</strong>
                  <span className="muted">
                    dt=0: {stats.zeroDtCount} · Press count: {stats.totalKeyPresses}
                  </span>
                </div>
                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: `repeat(${stats.histogram.length}, minmax(0, 1fr))`,
                    gap: 4,
                    alignItems: "end",
                    height: 68,
                  }}
                >
                  {stats.histogram.map((b) => {
                    const heightPct = b.count > 0 ? Math.max(8, (b.count / maxBucketCount) * 100) : 0;
                    const barColor = b.suspicious && b.count > 0 ? "#f59e0b" : "var(--accent)";
                    return (
                      <div
                        key={b.label}
                        title={`${b.label}ms: ${b.count} frames (${(b.ratio * 100).toFixed(1)}%)`}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          alignItems: "center",
                          gap: 2,
                          height: "100%",
                          justifyContent: "flex-end",
                        }}
                      >
                        <div
                          style={{
                            width: "100%",
                            height: `${heightPct}%`,
                            minHeight: b.count > 0 ? 3 : 0,
                            borderRadius: "3px 3px 0 0",
                            background: barColor,
                          }}
                        />
                        <span className="muted" style={{ fontSize: 10, whiteSpace: "nowrap" }}>
                          {b.label}
                        </span>
                      </div>
                    );
                  })}
                </div>
                <div className="muted" style={{ marginTop: 6, fontSize: 10.5 }}>
                  Shortcuts: Space play/pause · ←/→ seek ±5s (Shift ±1s) · ↑/↓ speed · Esc close
                </div>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
