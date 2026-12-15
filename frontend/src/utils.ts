import type { ModeMeta, VerificationStatus } from "./types";

export const MODES: ModeMeta[] = [
  {
    id: 0,
    label: "osu!standard",
    shortLabel: "osu!",
    experimental: false,
    statusTag: "Verified",
  },
  {
    id: 1,
    label: "osu!taiko",
    shortLabel: "Taiko",
    experimental: true,
    statusTag: "Beta",
  },
  {
    id: 2,
    label: "osu!catch",
    shortLabel: "Catch",
    experimental: true,
    statusTag: "Beta",
  },
  {
    id: 3,
    label: "osu!mania",
    shortLabel: "Mania",
    experimental: true,
    statusTag: "Experimental",
  },
];

export function hasRankedActivity(
  rankedScore: number | null | undefined,
  pp: number | null | undefined,
): boolean {
  return (rankedScore ?? 0) > 0 || (pp ?? 0) > 0;
}

export function formatLeaderboardRank(
  rank: number,
  rankedScore: number,
  pp: number,
): string {
  return hasRankedActivity(rankedScore, pp) && rank > 0 ? `#${rank}` : "Unranked";
}

export function formatEligibleAccuracy(
  accuracy: number | null | undefined,
  rankedScore: number | null | undefined,
  pp: number | null | undefined,
): string {
  if (!hasRankedActivity(rankedScore, pp) || accuracy === null || accuracy === undefined) {
    return "--";
  }
  return `${accuracy.toFixed(2)}%`;
}

export function formatScoreNumber(n: number | null | undefined): string {
  return Math.round(n ?? 0).toLocaleString("en-US");
}

export function formatMods(mods: number): string {
  if (!mods) return "NM";
  const parts: string[] = [];
  if (mods & (1 << 0)) parts.push("NF");
  if (mods & (1 << 1)) parts.push("EZ");
  if (mods & (1 << 3)) parts.push("HD");
  if (mods & (1 << 4)) parts.push("HR");
  if (mods & (1 << 5)) parts.push("SD");
  if (mods & (1 << 9)) {
    parts.push("NC");
  } else if (mods & (1 << 6)) {
    parts.push("DT");
  }
  if (mods & (1 << 7)) parts.push("RX");
  if (mods & (1 << 8)) parts.push("HT");
  if (mods & (1 << 10)) parts.push("FL");
  if (mods & (1 << 12)) parts.push("SO");
  if (mods & (1 << 13)) parts.push("AP");
  if (mods & (1 << 14)) parts.push("PF");
  if (mods & (1 << 29)) parts.push("V2");
  return parts.length > 0 ? `+${parts.join("")}` : "NM";
}

export interface VerificationMeta {
  label: string;
  tone: "verified" | "cursor" | "structural" | "unverified";
  title: string;
}

export function getVerificationMeta(status: VerificationStatus): VerificationMeta {
  switch (status) {
    case "simulated_verified":
      return {
        label: "simulated_verified",
        tone: "verified",
        title: "Replay simulated against .osu beatmap (cursor, clicks, OD windows, combo, ScoreV1)",
      };
    case "cursor_simulated":
      return {
        label: "cursor_simulated",
        tone: "cursor",
        title: "Relax mode: cursor & slider follow verified against .osu (unranked)",
      };
    case "structural_only":
      return {
        label: "structural_only",
        tone: "structural",
        title: "LZMA / .osr structure verified only (no frame simulation for this mode/beatmap)",
      };
    default:
      return {
        label: "unverified",
        tone: "unverified",
        title: "Legacy or unverified submission — excluded from competitive rankings",
      };
  }
}

export function formatUtcTimestamp(raw: string): string {
  if (!raw) return "--";
  const normalized = raw.includes("T") ? raw : `${raw.replace(" ", "T")}Z`;
  const d = new Date(normalized);
  if (Number.isNaN(d.getTime())) return raw;
  const diffSec = Math.floor((Date.now() - d.getTime()) / 1000);
  if (diffSec >= 0 && diffSec < 60) return "just now";
  if (diffSec >= 60 && diffSec < 3600) return `${Math.floor(diffSec / 60)}m ago`;
  if (diffSec >= 3600 && diffSec < 86400) return `${Math.floor(diffSec / 3600)}h ago`;
  return d.toISOString().slice(0, 16).replace("T", " ") + " UTC";
}

export function buildDevserverCommand(domain?: string, windowHost?: string): string {
  const cleanDomain = domain?.trim();
  const host =
    cleanDomain && cleanDomain !== "localhost" && cleanDomain !== "127.0.0.1"
      ? cleanDomain
      : windowHost?.trim() || cleanDomain || "localhost:8080";
  return `osu!.exe -devserver ${host}`;
}

export function gradeTone(grade: string): string {
  switch (grade.toUpperCase()) {
    case "XH":
    case "X":
      return "ss";
    case "SH":
    case "S":
      return "s";
    case "A":
      return "a";
    case "B":
      return "b";
    case "C":
      return "c";
    default:
      return "d";
  }
}
