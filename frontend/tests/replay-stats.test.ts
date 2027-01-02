import assert from "node:assert/strict";
import test from "node:test";
import {
  computeFrametimeHistogram,
  computeLiveKps,
  computeReplayStats,
} from "../src/replayStats.ts";
import type { ReplayViewerData } from "../src/replayCanvas.ts";

test("computeFrametimeHistogram computes median, min positive dt, and zero dt count", () => {
  const frames: [number, number, number, number][] = [
    [0, 100, 100, 0],
    [0, 200, 200, 0], // dt = 0
    [16, 200, 200, 1], // dt = 16
    [32, 200, 200, 0], // dt = 16
    [40, 200, 200, 2], // dt = 8
    [60, 200, 200, 0], // dt = 20
  ];
  const res = computeFrametimeHistogram(frames);
  assert.equal(res.zeroDtCount, 1);
  assert.equal(res.minPositiveDtMs, 8);
  assert.equal(res.medianDtMs, 16);
  const zeroBucket = res.histogram.find((b) => b.label === "0")!;
  assert.equal(zeroBucket.count, 1);
  assert.equal(zeroBucket.suspicious, true);
});

test("computeReplayStats handles empty frames safely", () => {
  const data: ReplayViewerData = {
    score: { id: 1, mode: 0 },
    beatmap: { circle_radius: 30, approach_time_ms: 600, mods: 0, hit_objects: [] },
    frames: [],
  };
  const stats = computeReplayStats(data);
  assert.equal(stats.frameCount, 0);
  assert.equal(stats.totalKeyPresses, 0);
  assert.equal(stats.medianDtMs, null);
  assert.equal(stats.approxUr, null);
  assert.equal(stats.timewarpSuspect, false);
});

test("computeReplayStats detects fast cadence and computes key counts, peak KPS, and approx UR", () => {
  const frames: [number, number, number, number][] = [];
  for (let i = 0; i < 150; i++) {
    const mask = i % 20 === 0 ? 1 : i % 20 === 10 ? 2 : 0;
    frames.push([i * 10, 256, 192, mask]); // 10ms cadence (< 13.5ms)
  }
  const hitObjects = [0, 100, 200, 300, 400, 500].map((time) => ({
    x: 256,
    y: 192,
    time,
    type: "circle",
  }));
  const data: ReplayViewerData = {
    score: { id: 2, mode: 0 },
    beatmap: { circle_radius: 30, approach_time_ms: 600, mods: 0, hit_objects: hitObjects },
    frames,
  };
  const stats = computeReplayStats(data);
  assert.equal(stats.timewarpSuspect, true);
  assert.equal(stats.medianDtMs, 10);
  assert.ok(stats.keyCounts[0] > 0 && stats.keyCounts[1] > 0);
  assert.ok(stats.peakKps >= 10);
  assert.ok(stats.approxUr !== null && stats.approxUr >= 0);

  const live = computeLiveKps(frames, 1000, 0, 1000);
  assert.ok(live >= 8, `Expected live KPS >= 8, got ${live}`);
});
