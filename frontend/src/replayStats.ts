import type { ReplayViewerData } from "./replayCanvas.ts";

export interface FrametimeBucket {
  label: string;
  minMs: number;
  maxMs: number;
  count: number;
  ratio: number;
  suspicious: boolean;
}

export interface ReplayStats {
  frameCount: number;
  durationMs: number;
  totalKeyPresses: number;
  keyCounts: number[];
  peakKps: number;
  medianDtMs: number | null;
  minPositiveDtMs: number | null;
  zeroDtCount: number;
  approxUr: number | null;
  histogram: FrametimeBucket[];
  timewarpSuspect: boolean;
}

const BUCKET_DEFS: Array<{ label: string; minMs: number; maxMs: number; suspicious: boolean }> = [
  { label: "0", minMs: 0, maxMs: 0, suspicious: true },
  { label: "1-2", minMs: 1, maxMs: 2, suspicious: true },
  { label: "3-5", minMs: 3, maxMs: 5, suspicious: false },
  { label: "6-10", minMs: 6, maxMs: 10, suspicious: false },
  { label: "11-13", minMs: 11, maxMs: 13, suspicious: true },
  { label: "14-16", minMs: 14, maxMs: 16, suspicious: false },
  { label: "17-20", minMs: 17, maxMs: 20, suspicious: false },
  { label: "21-30", minMs: 21, maxMs: 30, suspicious: false },
  { label: "31+", minMs: 31, maxMs: Number.POSITIVE_INFINITY, suspicious: false },
];

function extractPressTimestamps(frames: [number, number, number, number][], mode: number): number[] {
  const times: number[] = [];
  let prevMask = 0;
  for (const f of frames) {
    const t = f[0];
    const mask = mode === 3 ? (Number.isFinite(f[1]) && f[1] >= 0 ? Math.round(f[1]) : 0) : f[3];
    const rising = mask & ~prevMask;
    if (rising !== 0) {
      let bits = rising;
      while (bits !== 0) {
        times.push(t);
        bits &= bits - 1;
      }
    }
    prevMask = mask;
  }
  return times;
}

function medianOf(sorted: number[]): number | null {
  if (sorted.length === 0) return null;
  const mid = Math.floor(sorted.length / 2);
  if (sorted.length % 2 === 1) return sorted[mid];
  return (sorted[mid - 1] + sorted[mid]) / 2;
}

function computeApproxUr(data: ReplayViewerData, pressTimes: number[]): number | null {
  const mode = data.score.mode ?? 0;
  if (mode !== 0 || pressTimes.length < 4 || data.beatmap.hit_objects.length < 4) {
    return null;
  }
  const diffs: number[] = [];
  let pIdx = 0;
  const windowMs = 150;

  for (const obj of data.beatmap.hit_objects) {
    if (obj.type === "spinner") continue;
    while (pIdx < pressTimes.length && pressTimes[pIdx] < obj.time - windowMs) {
      pIdx++;
    }
    if (pIdx >= pressTimes.length) break;
    const diff = pressTimes[pIdx] - obj.time;
    if (Math.abs(diff) <= windowMs) {
      diffs.push(diff);
      pIdx++;
    }
  }

  if (diffs.length < 4) return null;
  const mean = diffs.reduce((acc, d) => acc + d, 0) / diffs.length;
  const variance = diffs.reduce((acc, d) => acc + (d - mean) ** 2, 0) / diffs.length;
  return Math.sqrt(variance) * 10;
}

export function computeFrametimeHistogram(
  frames: [number, number, number, number][],
): { histogram: FrametimeBucket[]; medianDtMs: number | null; minPositiveDtMs: number | null; zeroDtCount: number } {
  const counts = new Array<number>(BUCKET_DEFS.length).fill(0);
  const positiveDts: number[] = [];
  let zeroDtCount = 0;
  let totalDeltas = 0;

  for (let i = 1; i < frames.length; i++) {
    const dt = frames[i][0] - frames[i - 1][0];
    if (!Number.isFinite(dt) || dt < 0) continue;
    totalDeltas++;
    if (dt === 0) {
      zeroDtCount++;
      counts[0]++;
      continue;
    }
    positiveDts.push(dt);
    const rounded = Math.round(dt);
    for (let b = 1; b < BUCKET_DEFS.length; b++) {
      const def = BUCKET_DEFS[b];
      if (rounded >= def.minMs && rounded <= def.maxMs) {
        counts[b]++;
        break;
      }
    }
  }

  positiveDts.sort((a, b) => a - b);
  const medianDtMs = medianOf(positiveDts);
  const minPositiveDtMs = positiveDts.length > 0 ? positiveDts[0] : null;
  const denom = Math.max(1, totalDeltas);

  const histogram: FrametimeBucket[] = BUCKET_DEFS.map((def, i) => ({
    ...def,
    count: counts[i],
    ratio: counts[i] / denom,
  }));

  return { histogram, medianDtMs, minPositiveDtMs, zeroDtCount };
}

export function computeLiveKps(
  frames: [number, number, number, number][],
  time: number,
  mode = 0,
  windowMs = 1000,
): number {
  if (frames.length === 0 || windowMs <= 0) return 0;
  const start = time - windowMs;
  let prevMask = 0;
  let count = 0;

  for (const f of frames) {
    const t = f[0];
    if (t > time) break;
    const mask = mode === 3 ? (Number.isFinite(f[1]) && f[1] >= 0 ? Math.round(f[1]) : 0) : f[3];
    const rising = mask & ~prevMask;
    if (t >= start && rising !== 0) {
      let bits = rising;
      while (bits !== 0) {
        count++;
        bits &= bits - 1;
      }
    }
    prevMask = mask;
  }

  return count / (windowMs / 1000);
}

export function computeReplayStats(data: ReplayViewerData): ReplayStats {
  const mode = data.score.mode ?? 0;
  const frames = data.frames ?? [];
  const durationMs = frames.length ? frames[frames.length - 1][0] : 0;

  const keyCounts = [0, 0, 0, 0];
  let prevMask = 0;
  for (const f of frames) {
    const mask = mode === 3 ? (Number.isFinite(f[1]) && f[1] >= 0 ? Math.round(f[1]) : 0) : f[3];
    const rising = mask & ~prevMask;
    for (let i = 0; i < 4; i++) {
      if ((rising & (1 << i)) !== 0) keyCounts[i]++;
    }
    prevMask = mask;
  }

  const pressTimes = extractPressTimestamps(frames, mode);
  let peakKps = 0;
  let left = 0;
  for (let right = 0; right < pressTimes.length; right++) {
    while (pressTimes[right] - pressTimes[left] > 1000) left++;
    const kps = right - left + 1;
    if (kps > peakKps) peakKps = kps;
  }

  const { histogram, medianDtMs, minPositiveDtMs, zeroDtCount } = computeFrametimeHistogram(frames);
  const approxUr = computeApproxUr(data, pressTimes);
  const timewarpSuspect =
    frames.length >= 120 && medianDtMs !== null && medianDtMs < 13.5;

  return {
    frameCount: frames.length,
    durationMs,
    totalKeyPresses: pressTimes.length,
    keyCounts,
    peakKps,
    medianDtMs,
    minPositiveDtMs,
    zeroDtCount,
    approxUr,
    histogram,
    timewarpSuspect,
  };
}
