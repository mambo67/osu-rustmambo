import { fetchApiJson, type ApiRequestOptions } from "./client.ts";

export function fetchScoreDetail(scoreId: number, options: ApiRequestOptions = {}) {
  return fetchApiJson<import("../types").ScoreDetail>(`/api/scores/${scoreId}`, options);
}
