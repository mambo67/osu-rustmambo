import type { BeatmapBoard, BeatmapSearchParams, BeatmapSearchResponse } from "../types";
import { fetchApiJson, type ApiRequestOptions } from "./client.ts";

export function searchBeatmaps(params: BeatmapSearchParams = {}, options: ApiRequestOptions = {}) {
  const query = new URLSearchParams();
  const text = params.q?.trim();
  if (text) query.set("q", text);
  if (params.mode !== undefined) query.set("mode", String(params.mode));
  if (params.status !== undefined) query.set("status", String(params.status));
  if (params.minStars !== undefined) query.set("min_stars", String(params.minStars));
  if (params.maxStars !== undefined) query.set("max_stars", String(params.maxStars));
  if (params.sort && params.sort !== "default") query.set("sort", params.sort);
  if (params.hasScores) query.set("has_scores", "1");
  if (params.limit !== undefined) query.set("limit", String(params.limit));
  if (params.offset !== undefined) query.set("offset", String(params.offset));
  const suffix = query.toString();
  return fetchApiJson<BeatmapSearchResponse>(
    "/api/beatmaps/search" + (suffix ? "?" + suffix : ""),
    options,
  );
}

export function loadBeatmap(md5: string, mode: number, rx: boolean, options: ApiRequestOptions = {}) {
  const params = new URLSearchParams({ mode: String(mode), rx: mode === 0 && rx ? "1" : "0" });
  return fetchApiJson<BeatmapBoard>("/api/beatmaps/" + encodeURIComponent(md5) + "?" + params, options);
}
