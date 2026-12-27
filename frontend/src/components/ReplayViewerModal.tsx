import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";
import { renderReplayFrame, type ReplayViewerData } from "../replayCanvas";
import { formatMods } from "../utils";

const MODE_NAMES: Record<number, string> = {
  0: "osu!standard",
  1: "osu!taiko",
  2: "osu!catch",
  3: "osu!mania",
};

export function ReplayViewerModal({
  scoreId,
  token,
  onClose,
}: {
  scoreId: number;
  token?: string;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [data, setData] = useState<ReplayViewerData | null>(null);
  const [error, setError] = useState("");
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState(1);
  const [time, setTime] = useState(0);

  useEffect(() => {
    const h: Record<string, string> = {};
    if (token) h.Authorization = `Bearer ${token}`;
    fetch(`/api/replays/${scoreId}/data`, { headers: h })
      .then((r) => (r.ok ? r.json() : Promise.reject(new Error(t("replayUnavailable")))))
      .then(setData)
      .catch((e) => setError(String(e.message || e)));
  }, [scoreId, token, t]);

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [onClose]);

  const duration = data?.frames.length ? data.frames[data.frames.length - 1][0] : 0;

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

  const modeName = MODE_NAMES[data?.score.mode ?? 0] ?? "osu!standard";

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
            </div>
            <canvas ref={canvasRef} style={{ width: "100%", maxWidth: 512, aspectRatio: "4/3" }} />
            <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap", marginTop: 8 }}>
              <button type="button" className="btn" onClick={() => setPlaying((p) => !p)}>
                {playing ? t("pause") : t("play")}
              </button>
              <select
                aria-label="Speed"
                value={speed}
                onChange={(e) => setSpeed(Number(e.target.value))}
              >
                {[0.5, 1, 1.5, 2].map((s) => (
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
              />
              <span>
                {(time / 1000).toFixed(1)}s / {(duration / 1000).toFixed(1)}s
              </span>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
