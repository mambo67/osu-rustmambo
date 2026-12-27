export interface ReplayHitObject {
  x: number;
  y: number;
  time: number;
  type: string;
  curve?: [number, number][];
  end_time?: number | null;
  hit_sound?: number;
}

export interface ReplayViewerData {
  score: {
    id: number;
    username?: string;
    mode?: number;
    mods?: number;
    score?: number;
    max_combo?: number;
    accuracy?: number;
    rank?: string;
  };
  beatmap: {
    cs?: number;
    circle_radius: number;
    approach_time_ms: number;
    key_count?: number;
    catcher_width?: number;
    mods: number;
    hit_objects: ReplayHitObject[];
  };
  frames: [number, number, number, number][];
  truncated?: boolean;
}

const WIDTH = 512;
const HEIGHT = 384;

function frameIndexAt(frames: [number, number, number, number][], time: number): number {
  let idx = frames.findIndex((f) => f[0] > time);
  if (idx < 0) idx = frames.length;
  return idx;
}

function renderStandard(
  ctx: CanvasRenderingContext2D,
  data: ReplayViewerData,
  time: number,
): void {
  // osu!stable HR replays already store vertically flipped cursor coordinates,
  // so only .osu hit objects and slider curves should be flipped here.
  const hr = (data.beatmap.mods & 16) !== 0;
  const flipObjY = (y: number) => (hr ? HEIGHT - y : y);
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
      const ar =
        radius +
        (1 - Math.min(1, Math.max(0, (time - (o.time - approach)) / approach))) * radius * 3;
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
  const idx = frameIndexAt(frames, time);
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
      ctx.textAlign = "center";
      ctx.fillText(k, 411 + i * 26, 364);
    });
  }
}

function renderTaiko(
  ctx: CanvasRenderingContext2D,
  data: ReplayViewerData,
  time: number,
): void {
  const trackTop = 112;
  const trackHeight = 160;
  const centerY = 192;
  const receptorX = 110;
  const scrollMs = 1400;
  const xOf = (t: number) => receptorX + ((t - time) / scrollMs) * (WIDTH - receptorX);

  ctx.fillStyle = "#1b1f27";
  ctx.fillRect(0, trackTop, WIDTH, trackHeight);
  ctx.strokeStyle = "rgba(255,255,255,.18)";
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(0, trackTop);
  ctx.lineTo(WIDTH, trackTop);
  ctx.moveTo(0, trackTop + trackHeight);
  ctx.lineTo(WIDTH, trackTop + trackHeight);
  ctx.stroke();

  // Judgment receptor
  ctx.beginPath();
  ctx.arc(receptorX, centerY, 28, 0, Math.PI * 2);
  ctx.fillStyle = "rgba(255,255,255,.08)";
  ctx.fill();
  ctx.strokeStyle = "rgba(255,255,255,.65)";
  ctx.lineWidth = 3;
  ctx.stroke();

  for (const o of data.beatmap.hit_objects) {
    const endTime = o.end_time ?? o.time;
    if (endTime < time - 150 || o.time > time + scrollMs) continue;
    const x = xOf(o.time);
    if (o.type === "slider") {
      const endX = xOf(o.end_time ?? o.time + 300);
      const barW = Math.max(12, endX - x);
      ctx.fillStyle = "#f5b942";
      ctx.fillRect(x, centerY - 18, barW, 36);
      ctx.strokeStyle = "#fff";
      ctx.lineWidth = 2;
      ctx.strokeRect(x, centerY - 18, barW, 36);
    } else if (o.type === "spinner") {
      if (time >= o.time - 200 && time <= endTime + 200) {
        ctx.beginPath();
        ctx.arc(256, centerY, 56, 0, Math.PI * 2);
        ctx.fillStyle = "rgba(180,120,255,.35)";
        ctx.fill();
        ctx.strokeStyle = "#ffd54f";
        ctx.lineWidth = 4;
        ctx.stroke();
      }
    } else {
      const hs = o.hit_sound ?? 0;
      const isKat = (hs & 10) !== 0;
      const isFinisher = (hs & 4) !== 0;
      const r = isFinisher ? 26 : 18;
      ctx.beginPath();
      ctx.arc(x, centerY, r, 0, Math.PI * 2);
      ctx.fillStyle = isKat ? "#438ed8" : "#eb452c";
      ctx.fill();
      ctx.strokeStyle = "#fff";
      ctx.lineWidth = 2.5;
      ctx.stroke();
    }
  }

  // Official osu! legacy TaikoReplayFrame button bits:
  // Don = Left1 (1) | Left2 (4), Kat = Right1 (2) | Right2 (8).
  const idx = frameIndexAt(data.frames, time);
  const cur = data.frames[Math.max(0, idx - 1)];
  const keyBits = cur ? cur[3] : 0;
  const indicators: Array<[string, number, string]> = [
    ["L-Kat", 2, "#438ed8"],
    ["L-Don", 1, "#eb452c"],
    ["R-Don", 4, "#eb452c"],
    ["R-Kat", 8, "#438ed8"],
  ];
  indicators.forEach(([label, bit, color], i) => {
    const bx = 312 + i * 48;
    const by = 342;
    const active = (keyBits & bit) !== 0;
    ctx.fillStyle = active ? color : "#333";
    ctx.fillRect(bx, by, 44, 26);
    ctx.strokeStyle = active ? "#fff" : "#555";
    ctx.lineWidth = 1.5;
    ctx.strokeRect(bx, by, 44, 26);
    ctx.fillStyle = "#fff";
    ctx.font = "10px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText(label, bx + 22, by + 16);
  });
}

function renderCatch(
  ctx: CanvasRenderingContext2D,
  data: ReplayViewerData,
  time: number,
): void {
  const catcherY = 336;
  const cs = data.beatmap.cs ?? 5;
  const catcherWidth =
    data.beatmap.catcher_width ??
    106.75 * Math.abs(1 - 0.7 * ((cs - 5) / 5)) * 0.8;
  const fallMs = data.beatmap.approach_time_ms || 800;
  const yOf = (t: number) => catcherY - ((t - time) / fallMs) * 316;

  // Catcher trail
  const idx = frameIndexAt(data.frames, time);
  const cur = data.frames[Math.max(0, idx - 1)];
  ctx.strokeStyle = "rgba(79,195,247,.5)";
  ctx.lineWidth = 2;
  ctx.beginPath();
  const start = Math.max(0, idx - 15);
  for (let i = start; i < idx; i++) {
    const f = data.frames[i];
    if (i === start) ctx.moveTo(f[1], catcherY + 6);
    else ctx.lineTo(f[1], catcherY + 6);
  }
  ctx.stroke();

  // Falling fruits
  for (const o of data.beatmap.hit_objects) {
    const endTime = o.end_time ?? o.time;
    if (endTime < time - 120 || o.time > time + fallMs) continue;
    if (o.type === "spinner") {
      if (time >= o.time - fallMs && time <= endTime + 100) {
        const y = Math.max(40, Math.min(280, yOf(o.time)));
        ctx.fillStyle = "rgba(255,213,79,.45)";
        ctx.fillRect(196, y - 6, 120, 12);
        ctx.strokeStyle = "#ffd54f";
        ctx.lineWidth = 1.5;
        ctx.strokeRect(196, y - 6, 120, 12);
      }
      continue;
    }
    const y = yOf(o.time);
    ctx.beginPath();
    ctx.arc(o.x, y, 14, 0, Math.PI * 2);
    ctx.fillStyle = o.type === "slider" ? "#ff9800" : "#66bb6a";
    ctx.fill();
    ctx.strokeStyle = "#fff";
    ctx.lineWidth = 2;
    ctx.stroke();

    if (o.type === "slider" && o.curve?.length) {
      const span = Math.max(1, endTime - o.time);
      o.curve.forEach(([cx, _cy], ci) => {
        const dt = (span * (ci + 1)) / (o.curve!.length + 1);
        const dy = yOf(o.time + dt);
        if (dy < -10 || dy > HEIGHT + 10) return;
        ctx.beginPath();
        ctx.arc(cx, dy, 6, 0, Math.PI * 2);
        ctx.fillStyle = "#ffe082";
        ctx.fill();
      });
    }
  }

  // Catcher plate
  const cx = cur ? cur[1] : 256;
  const dashing = cur ? (cur[3] & 1) !== 0 : false;
  ctx.fillStyle = dashing ? "#ff5252" : "#4fc3f7";
  ctx.fillRect(cx - catcherWidth / 2, catcherY, catcherWidth, 12);
  ctx.strokeStyle = "#fff";
  ctx.lineWidth = 1.5;
  ctx.strokeRect(cx - catcherWidth / 2, catcherY, catcherWidth, 12);

  // DASH badge
  ctx.fillStyle = dashing ? "#ff5252" : "#333";
  ctx.fillRect(444, 350, 56, 22);
  ctx.fillStyle = "#fff";
  ctx.font = "10px sans-serif";
  ctx.textAlign = "center";
  ctx.fillText("DASH", 472, 364);
}

function renderMania(
  ctx: CanvasRenderingContext2D,
  data: ReplayViewerData,
  time: number,
): void {
  const keyCount = Math.max(
    1,
    Math.min(18, Math.round(data.beatmap.key_count ?? data.beatmap.cs ?? 4)),
  );
  const mirror = (data.beatmap.mods & 1073741824) !== 0;
  const laneW = Math.min(54, Math.floor(420 / keyCount));
  const totalW = laneW * keyCount;
  const leftX = Math.floor((WIDTH - totalW) / 2);
  const receptorY = 332;
  const scrollMs = 750;
  const yOf = (t: number) => receptorY - ((t - time) / scrollMs) * receptorY;

  const idx = frameIndexAt(data.frames, time);
  const cur = data.frames[Math.max(0, idx - 1)];
  const mask = cur && Number.isFinite(cur[1]) && cur[1] >= 0 ? Math.round(cur[1]) : 0;

  // Highway background and pressed lane glow
  ctx.fillStyle = "#181a1f";
  ctx.fillRect(leftX, 0, totalW, HEIGHT);
  for (let c = 0; c < keyCount; c++) {
    const lx = leftX + c * laneW;
    if ((mask & (1 << c)) !== 0) {
      ctx.fillStyle = "rgba(76,175,80,.22)";
      ctx.fillRect(lx, 0, laneW, receptorY);
    }
    ctx.strokeStyle = "rgba(255,255,255,.15)";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(lx, 0);
    ctx.lineTo(lx, HEIGHT);
    ctx.stroke();
  }
  ctx.strokeStyle = "rgba(255,255,255,.28)";
  ctx.beginPath();
  ctx.moveTo(leftX + totalW, 0);
  ctx.lineTo(leftX + totalW, HEIGHT);
  ctx.stroke();

  // Notes and hold bars
  for (const o of data.beatmap.hit_objects) {
    const endTime = o.type === "hold" && o.end_time ? o.end_time : o.time;
    if (endTime < time - 100 || o.time > time + scrollMs) continue;
    let col = Math.max(0, Math.min(keyCount - 1, Math.floor((o.x * keyCount) / 512)));
    if (mirror) col = keyCount - 1 - col;
    const lx = leftX + col * laneW + 2;
    const noteW = Math.max(4, laneW - 4);
    const color = col % 2 === 0 ? "#4fc3f7" : "#f48fb1";

    if (o.type === "hold" && o.end_time && o.end_time > o.time) {
      const yHead = yOf(o.time);
      const yTail = yOf(o.end_time);
      ctx.fillStyle = col % 2 === 0 ? "rgba(79,195,247,.55)" : "rgba(244,143,177,.55)";
      ctx.fillRect(lx + 4, yTail, Math.max(2, noteW - 8), Math.max(4, yHead - yTail));
    }
    const yHead = yOf(o.time);
    ctx.fillStyle = color;
    ctx.fillRect(lx, yHead - 10, noteW, 12);
    ctx.strokeStyle = "#fff";
    ctx.lineWidth = 1;
    ctx.strokeRect(lx, yHead - 10, noteW, 12);
  }

  // Receptor line & key boxes
  ctx.strokeStyle = "rgba(255,255,255,.7)";
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(leftX, receptorY);
  ctx.lineTo(leftX + totalW, receptorY);
  ctx.stroke();

  for (let c = 0; c < keyCount; c++) {
    const lx = leftX + c * laneW;
    const active = (mask & (1 << c)) !== 0;
    ctx.fillStyle = active ? "#4caf50" : "#2c2f36";
    ctx.fillRect(lx + 2, receptorY + 4, Math.max(4, laneW - 4), 26);
    ctx.strokeStyle = active ? "#fff" : "#555";
    ctx.lineWidth = 1;
    ctx.strokeRect(lx + 2, receptorY + 4, Math.max(4, laneW - 4), 26);
    ctx.fillStyle = "#fff";
    ctx.font = "11px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText(String(c + 1), lx + laneW / 2, receptorY + 21);
  }
}

export function renderReplayFrame(
  ctx: CanvasRenderingContext2D,
  data: ReplayViewerData,
  time: number,
): void {
  ctx.fillStyle = "#111";
  ctx.fillRect(0, 0, WIDTH, HEIGHT);
  ctx.globalAlpha = 1;
  const mode = data.score.mode ?? 0;
  if (mode === 1) {
    renderTaiko(ctx, data, time);
  } else if (mode === 2) {
    renderCatch(ctx, data, time);
  } else if (mode === 3) {
    renderMania(ctx, data, time);
  } else {
    renderStandard(ctx, data, time);
  }
}
