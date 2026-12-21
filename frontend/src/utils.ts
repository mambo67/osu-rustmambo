import type { ModeMeta, RulesetTab, VerificationStatus } from "./types";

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
    experimental: false,
    statusTag: "Verified",
  },
];

export const RULESET_TABS: RulesetTab[] = [
  {
    key: "std",
    mode: 0,
    rx: false,
    label: "osu!standard",
    shortLabel: "osu!",
    experimental: false,
    isRelax: false,
    statusTag: "Verified",
  },
  {
    key: "std-rx",
    mode: 0,
    rx: true,
    label: "osu!standard (RX)",
    shortLabel: "osu!RX",
    experimental: false,
    isRelax: true,
    statusTag: "Relax",
  },
  {
    key: "taiko",
    mode: 1,
    rx: false,
    label: "osu!taiko",
    shortLabel: "Taiko",
    experimental: true,
    isRelax: false,
    statusTag: "Beta",
  },
  {
    key: "catch",
    mode: 2,
    rx: false,
    label: "osu!catch",
    shortLabel: "Catch",
    experimental: true,
    isRelax: false,
    statusTag: "Beta",
  },
  {
    key: "mania",
    mode: 3,
    rx: false,
    label: "osu!mania",
    shortLabel: "Mania",
    experimental: false,
    isRelax: false,
    statusTag: "Verified",
  },
];

export function resolveRulesetTab(mode: number, rx = false): RulesetTab {
  if (mode === 0 && rx) {
    return RULESET_TABS.find((t) => t.mode === 0 && t.rx) ?? RULESET_TABS[0];
  }
  return RULESET_TABS.find((t) => t.mode === mode && !t.rx) ?? RULESET_TABS[0];
}

export function hasRankedActivity(
  rankedScore: number | null | undefined,
  pp: number | null | undefined,
  rank?: number | null,
  rankingEligible?: boolean,
): boolean {
  if (rankingEligible !== undefined) {
    return rankingEligible;
  }
  if (rank === null) {
    return false;
  }
  return (rankedScore ?? 0) > 0 || (pp ?? 0) > 0;
}

export function formatLeaderboardRank(
  rank: number | null | undefined,
  rankedScore: number,
  pp: number,
  rankingEligible?: boolean,
): string {
  if (rank === null || rank === undefined || rank <= 0) {
    return "Unranked";
  }
  return hasRankedActivity(rankedScore, pp, rank, rankingEligible) ? `#${rank}` : "Unranked";
}

export function formatEligibleAccuracy(
  accuracy: number | null | undefined,
  rankedScore: number | null | undefined,
  pp: number | null | undefined,
  rank?: number | null,
  rankingEligible?: boolean,
): string {
  if (
    !hasRankedActivity(rankedScore, pp, rank, rankingEligible) ||
    accuracy === null ||
    accuracy === undefined
  ) {
    return "--";
  }
  return `${accuracy.toFixed(2)}%`;
}

export function formatScoreNumber(n: number | null | undefined): string {
  return Math.round(n ?? 0).toLocaleString("en-US");
}

export const UNKNOWN_MOD_LABEL = "UNKNOWN";

/**
 * osu!stable legacy mod bitmask. Bit 9 (Nightcore) is handled separately so
 * it replaces Double Time without showing both; every other bit is listed in
 * the conventional display order.
 */
const MOD_FLAGS: ReadonlyArray<{ bit: number; label: string }> = [
  { bit: 1 << 0, label: "NF" },
  { bit: 1 << 1, label: "EZ" },
  { bit: 1 << 2, label: "TD" },
  { bit: 1 << 3, label: "HD" },
  { bit: 1 << 4, label: "HR" },
  { bit: 1 << 5, label: "SD" },
  { bit: 1 << 6, label: "DT" },
  { bit: 1 << 7, label: "RX" },
  { bit: 1 << 8, label: "HT" },
  { bit: 1 << 10, label: "FL" },
  { bit: 1 << 11, label: "AT" },
  { bit: 1 << 12, label: "SO" },
  { bit: 1 << 13, label: "AP" },
  { bit: 1 << 14, label: "PF" },
  { bit: 1 << 15, label: "4K" },
  { bit: 1 << 16, label: "5K" },
  { bit: 1 << 17, label: "6K" },
  { bit: 1 << 18, label: "7K" },
  { bit: 1 << 19, label: "8K" },
  { bit: 1 << 20, label: "FI" },
  { bit: 1 << 21, label: "RD" },
  { bit: 1 << 22, label: "CN" },
  { bit: 1 << 23, label: "TG" },
  { bit: 1 << 24, label: "9K" },
  { bit: 1 << 25, label: "CO" },
  { bit: 1 << 26, label: "1K" },
  { bit: 1 << 27, label: "3K" },
  { bit: 1 << 28, label: "2K" },
  { bit: 1 << 29, label: "V2" },
  { bit: 1 << 30, label: "MR" },
];

const NIGHT_CORE_BIT = 1 << 9;
const DOUBLE_TIME_BIT = 1 << 6;
const KNOWN_MOD_BITS =
  MOD_FLAGS.reduce((mask, flag) => mask | flag.bit, 0) |
  NIGHT_CORE_BIT |
  DOUBLE_TIME_BIT;

export function formatMods(mods: number): string {
  const bits = Number.isFinite(mods) ? mods >>> 0 : 0;
  if (bits === 0) return "NM";

  const parts: string[] = [];
  for (const flag of MOD_FLAGS) {
    if (flag.bit === DOUBLE_TIME_BIT) {
      // Keep the conventional DT/NC slot: Nightcore replaces Double Time.
      if (bits & NIGHT_CORE_BIT) {
        parts.push("NC");
      } else if (bits & DOUBLE_TIME_BIT) {
        parts.push("DT");
      }
      continue;
    }
    if (bits & flag.bit) {
      parts.push(flag.label);
    }
  }

  const unknownBits = (bits & ~KNOWN_MOD_BITS) >>> 0;
  if (unknownBits !== 0) {
    parts.push(UNKNOWN_MOD_LABEL);
  }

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
        title: "Relax cursor simulation verified. Eligible plays count only toward the RX leaderboard.",
      };
    case "structural_only":
      return {
        label: "structural_only",
        tone: "structural",
        title:
          "LZMA / .osr structure verified only (no frame simulation for this mode/beatmap). Beta: Taiko/Catch structural_only plays are unranked and do not count toward leaderboards; osu!standard and osu!mania require simulated_verified.",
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

export function beatmapCoverUrl(
  setId: number,
  variant: "card" | "cover" | "list" = "card",
): string | null {
  if (!Number.isInteger(setId) || setId <= 0) return null;
  return `https://assets.ppy.sh/beatmaps/${setId}/covers/${variant}.jpg`;
}

/** Official osu! audio preview for a beatmapset, or null for invalid ids. */
export function beatmapPreviewUrl(setId: number): string | null {
  if (!Number.isInteger(setId) || setId <= 0) return null;
  return `https://b.ppy.sh/preview/${setId}.mp3`;
}

/**
 * Unicode regional-indicator flag for a 2-letter country code
 * (`TH` -> the Thai flag). Returns null for `XX` and invalid codes so
 * callers can fall back to showing the code alone. No external CDN.
 */
export function countryFlag(code: string | null | undefined): string | null {
  const clean = (code ?? "").trim().toUpperCase();
  if (!/^[A-Z]{2}$/.test(clean) || clean === "XX") return null;
  return String.fromCodePoint(
    ...[...clean].map((letter) => 0x1f1e6 + letter.charCodeAt(0) - 65),
  );
}

export function beatmapStatusClass(status: number): string {
  switch (status) {
    case 2:
      return "status-ranked";
    case 3:
      return "status-approved";
    case 4:
      return "status-qualified";
    case 5:
      return "status-loved";
    default:
      return "status-pending";
  }
}

export function starRatingClass(stars: number): string {
  if (!Number.isFinite(stars) || stars < 2.0) return "star-easy";
  if (stars < 2.7) return "star-normal";
  if (stars < 4.0) return "star-hard";
  if (stars < 5.3) return "star-insane";
  if (stars < 6.5) return "star-expert";
  if (stars < 8.0) return "star-expert-plus";
  return "star-ultra";
}
