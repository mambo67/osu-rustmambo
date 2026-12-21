import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";

interface Obj {
  x: number;
  y: number;
  time: number;
  type: string;
  curve?: [number, number][];
  end_time?: number | null;
}

interface Data {
  score: { id: number; username?: string };
  beatmap: {
    circle_radius: number;
    approach_time_ms: number;
    mods: number;
    hit_objects: Obj[];
  };
  frames: [number, number, number, number][];
  truncated?: boolean;
}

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
  const [data, setData] = useState<Data | null>(null);
  const [error, setError] = useState("");
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState(1);
  const [time, setTime] = useState(0);

  useEffect(() => {
    const h: Record<string, string> = {};
    if (token) h.Authorization = `Bearer ${token}`;
    fetch(`/api/replays/${scoreId}/data`, { headers: h })
      .then((r) => (r.ok ? r.json() : Promise.reject(new Error("Replay unavailable"))))
      .then(setData)
      .catch((e) => setError(String(e.message || e)));
  }, [scoreId, token]);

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
    ctx.fillStyle = "#111";
    ctx.fillRect(0, 0, 512, 384);

    // osu!stable HR replays already store vertically flipped cursor coordinates,
    // so only .osu hit objects and slider curves should be flipped here.
    const hr = (data.beatmap.mods & 16) !== 0;
    const flipObjY = (y: number) => (hr ? 384 - y : y);
    const approach = data.beatmap.approach_time_ms;
    const radius = data.beatmap.circle_radius;

    let num = 0;
    for (const o of data.beatmap.hit_objects) {
      num++;
      const endTime = o.end_time ?? o.time;
      if (time < o.time - approach || time > endTime + 300) continue;
      const fade = Math.max(0, 1 - Math.abs(time - o.time) / approach);
      ctx.globalAlpha = 0.3 + 0.7 * fade;
      ctx.strokeStyle = "#fff";
      ctx.lineWidth = 2;
      if (o.type === "slider" && o.curve?.length) {
        ctx.beginPath();
        ctx.moveTo(o.x, flipObjY(o.y));
        for (const [x, y] of o.curve) ctx.lineTo(x, flipObjY(y));
        ctx.lineWidth = radius * 1.6;
        ctx.strokeStyle = "rgba(120,180,255,.6)";
        ctx.stroke();
      }
      if (o.type === "spinner") {
        ctx.beginPath();
        ctx.arc(256, 192, 80, 0, Math.PI * 2);
        ctx.stroke();
      }
      ctx.beginPath();
      ctx.arc(o.x, flipObjY(o.y), radius, 0, Math.PI * 2);
      ctx.strokeStyle = "#fff";
      ctx.lineWidth = 2;
      ctx.stroke();
      if (time <= o.time) {
        const ar = radius + (1 - Math.min(1, Math.max(0, (time - (o.time - approach)) / approach))) * radius * 3;
        ctx.beginPath();
        ctx.arc(o.x, flipObjY(o.y), ar, 0, Math.PI * 2);
        ctx.strokeStyle = "rgba(255,255,255,.5)";
        ctx.stroke();
      }
      ctx.fillStyle = "#fff";
      ctx.font = "16px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(String(num), o.x, flipObjY(o.y) + 5);
    }

    ctx.globalAlpha = 1;
    const frames = data.frames;
    let idx = frames.findIndex((f) => f[0] > time);
    if (idx < 0) idx = frames.length;
    ctx.strokeStyle = "rgba(255,200,80,.7)";
    ctx.beginPath();
    for (let i = Math.max(0, idx - 30); i < idx; i++) {
      const f = frames[i];
      if (i === Math.max(0, idx - 30)) ctx.moveTo(f[1], f[2]);
      else ctx.lineTo(f[1], f[2]);
    }
    ctx.stroke();

    const cur = frames[Math.max(0, idx - 1)];
    if (cur) {
      ctx.fillStyle = "#ffd54f";
      ctx.beginPath();
      ctx.arc(cur[1], cur[2], 6, 0, Math.PI * 2);
      ctx.fill();
      const keys = ["M1", "M2", "K1", "K2"];
      keys.forEach((k, i) => {
        ctx.fillStyle = cur[3] & (1 << i) ? "#4caf50" : "#444";
        ctx.fillRect(400 + i * 26, 350, 22, 22);
        ctx.fillStyle = "#fff";
        ctx.font = "10px sans-serif";
        ctx.fillText(k, 411 + i * 26, 364);
      });
    }
  }, [data, time]);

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
          <p>Loading replay…</p>
        ) : (
          <>
            <canvas ref={canvasRef} style={{ width: "100%", maxWidth: 512, aspectRatio: "4/3" }} />
            <div>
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
