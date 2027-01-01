export type RoleName = "owner" | "admin" | "mod" | "bat" | "supporter" | "player";

export interface AdminStatus {
  tone: "success" | "error" | "info";
  text: string;
}

export type AdminBusy = "role" | "beatmap" | "sync" | "restrict" | "reverify" | null;

export type AdminRestrictedFilter = "all" | "true" | "false";

export interface AdminUsersQuery {
  q: string;
  role: RoleName | "all";
  restricted: AdminRestrictedFilter;
  page: number;
  limit: number;
}

export interface AdminUsersPage {
  items: AuthUser[];
  total: number;
  page: number;
  limit: number;
  offset: number;
  total_pages: number;
}

export type VerificationStatus =
  | "simulated_verified"
  | "cursor_simulated"
  | "structural_only"
  | "unverified"
  | string;

export interface AuthUser {
  id: number;
  username: string;
  email?: string;
  country: string;
  bio?: string;
  privileges: number;
  role: RoleName;
  restricted?: boolean;
  created_at?: string;
}

export interface AuditLogEntry {
  id: number;
  actor_id: number;
  actor_username: string;
  action: string;
  target_type: string;
  target_id: string;
  details: string;
  created_at: string;
}

export interface MatchHistoryEntry {
  id: number;
  name: string;
  mode: number;
  team_type: number;
  win_condition: number;
  game_count: number;
  started_at: string;
  ended_at: string | null;
}

export interface MatchHistoryScore {
  user_id: number;
  username: string;
  country: string;
  slot: number;
  team: number;
  mods: number;
  score: number;
  max_combo: number;
  count_300: number;
  count_100: number;
  count_50: number;
  count_miss: number;
  passed: boolean;
}

export interface MatchHistoryGame {
  id: number;
  beatmap_id: number;
  beatmap_md5: string;
  beatmap_name: string;
  mode: number;
  mods: number;
  freemods: boolean;
  played_at: string;
  scores: MatchHistoryScore[];
}

export interface MatchHistoryDetail extends MatchHistoryEntry {
  games: MatchHistoryGame[];
  limit?: number;
  has_more?: boolean;
  next_after_game_id?: number | null;
}

export interface HealthResponse {
  status: string;
  server_name: string;
  domain: string;
  port: number;
  commit?: string;
}

export interface ServerStats {
  server_name: string;
  domain?: string;
  online_users: number;
  registered_users: number;
  total_scores: number;
  total_beatmaps: number;
  registration_enabled: boolean;
  require_invite?: boolean;
  discord_url?: string | null;
  announcements?: string[];
  live_announcement?: string | null;
}

export interface LeaderboardRow {
  rank: number | null;
  ranking_eligible?: boolean;
  user_id: number;
  username: string;
  country: string;
  role: RoleName;
  pp: number;
  accuracy: number;
  playcount: number;
  ranked_score: number;
  total_score: number;
  clan_tag?: string | null;
}

export interface OnlinePlayer {
  user_id: number;
  username: string;
  country: string;
  role: RoleName;
  info_text: string;
  pp: number;
}

export interface UserScoreEntry {
  id: number;
  beatmap_md5: string;
  beatmap_set_id?: number | null;
  beatmap_title: string;
  beatmap_version: string;
  mode: number;
  score: number;
  max_combo: number;
  mods: number;
  grade: string;
  accuracy: number;
  pp: number;
  status: number;
  verification_status: VerificationStatus;
  ranking_eligible: boolean;
  has_replay: boolean;
  created_at: string;
}

export interface RecentScoreActivity {
  id: number;
  user_id: number;
  username: string;
  country: string;
  beatmap_md5: string;
  beatmap_set_id?: number | null;
  beatmap_title: string;
  beatmap_version: string;
  mode: number;
  score: number;
  max_combo: number;
  mods: number;
  grade: string;
  accuracy: number;
  pp: number;
  verification_status: VerificationStatus;
  ranking_eligible: boolean;
  has_replay: boolean;
  created_at: string;
  clan_tag?: string | null;
}

export interface MedalEntry {
  id: string;
  name: string;
  description: string;
  category: string;
  unlocked_at: string;
}

export interface ClanSummary {
  id: number;
  name: string;
  tag: string;
  description: string;
  owner_id: number;
  owner_username: string;
  member_count: number;
  total_pp: number;
  created_at: string;
}

export interface ClanMember {
  user_id: number;
  username: string;
  country: string;
  role: RoleName;
  clan_role: string;
  pp: number;
  online: boolean;
  joined_at: string;
}

export interface ClanDetail extends ClanSummary {
  members: ClanMember[];
}

export interface GradeCounts {
  ssh: number;
  ss: number;
  sh: number;
  s: number;
  a: number;
}

export interface UserProfile {
  user: {
    id: number;
    username: string;
    safe_name: string;
    country: string;
    bio?: string;
    privileges: number;
    role: RoleName;
    restricted?: boolean;
    created_at: string;
  };
  mode: number;
  rx?: boolean;
  global_rank: number | null;
  country_rank?: number | null;
  grade_counts?: GradeCounts;
  has_banner?: boolean;
  rank_history?: RankHistoryPoint[];
  medals?: MedalEntry[];
  clan?: { id: number; tag: string; name: string } | null;
  ranking_eligible?: boolean;
  online: boolean;
  stats: {
    user_id: number;
    mode: number;
    pp: number;
    accuracy: number;
    playcount: number;
    ranked_score: number;
    total_score: number;
  } | null;
  first_place_count?: number;
  first_places?: UserScoreEntry[];
  top_scores: UserScoreEntry[];
  recent_scores: UserScoreEntry[];
}

export interface RankHistoryPoint {
  day: string;
  global_rank: number | null;
  pp: number;
  accuracy: number;
}

export interface FriendEntry {
  id: number;
  username: string;
  country: string;
  role: RoleName;
  online: boolean;
  mutual: boolean;
}

export interface ScoreDetail {
  id: number;
  user_id: number;
  username: string;
  country: string;
  beatmap_md5: string;
  beatmap_set_id: number | null;
  beatmap_title: string;
  beatmap_artist: string | null;
  beatmap_version: string;
  beatmap_stars: number | null;
  beatmap_max_combo: number | null;
  beatmap_status: number | null;
  mode: number;
  rx: boolean;
  score: number;
  max_combo: number;
  count_300: number;
  count_100: number;
  count_50: number;
  count_miss: number;
  mods: number;
  grade: string;
  accuracy: number;
  pp: number;
  verification_status: VerificationStatus;
  ranking_eligible: boolean;
  has_replay: boolean;
  created_at: string;
}

export interface BeatmapRow {
  id: number;
  set_id: number;
  md5: string;
  title: string;
  artist: string;
  version: string;
  status: number;
  stars: number;
}

export interface BeatmapSearchItem {
  id: number;
  set_id: number;
  md5: string;
  title: string;
  artist: string;
  version: string;
  creator: string;
  mode: number;
  status: number;
  stars: number;
  bpm: number;
  max_combo: number;
  score_count: number;
}

export interface BeatmapSearchResponse {
  items: BeatmapSearchItem[];
  total: number;
  limit: number;
  offset: number;
}

export type BeatmapSearchSort =
  | "default"
  | "stars_desc"
  | "stars_asc"
  | "bpm_desc"
  | "title_asc";

export interface BeatmapSearchParams {
  q?: string;
  mode?: number;
  status?: number;
  minStars?: number;
  maxStars?: number;
  sort?: BeatmapSearchSort;
  hasScores?: boolean;
  limit?: number;
  offset?: number;
}

export interface ModeMeta {
  id: number;
  label: string;
  shortLabel: string;
  experimental: boolean;
  statusTag: string;
}

export interface RulesetTab {
  key: string;
  mode: number;
  rx: boolean;
  label: string;
  shortLabel: string;
  experimental: boolean;
  isRelax: boolean;
  statusTag: string;
}

export interface PlayerMatch {
  id: number;
  username: string;
  country: string;
  role: RoleName;
  pp: number;
  global_rank: number | null;
  ranking_eligible: boolean;
}

export interface BeatmapDifficulty {
  id: number;
  set_id: number;
  md5: string;
  version: string;
  mode: number;
  status: number;
  stars: number;
  bpm: number;
  max_combo: number;
}

export interface BeatmapBoard {
  beatmap: BeatmapRow & { creator: string; mode: number; bpm: number; max_combo: number };
  mode: number;
  rx: boolean;
  difficulties?: BeatmapDifficulty[];
  pending_rank_request?: boolean;
  scores: Array<Omit<RecentScoreActivity, "id" | "beatmap_md5" | "beatmap_title" | "beatmap_version" | "mode"> & {
    score_id: number;
    rank: number;
    count_300: number;
    count_100: number;
    count_50: number;
    count_miss: number;
  }>;
}

export interface MultiplayerSlot {
  slot: number;
  status: number;
  team: number;
  user_id: number | null;
  username: string | null;
  country: string | null;
  mods: number;
}

export interface MultiplayerRoom {
  id: number;
  name: string;
  in_progress: boolean;
  has_password: boolean;
  mode: number;
  mods: number;
  win_condition: number;
  team_type: number;
  freemods: boolean;
  beatmap_id: number;
  beatmap_name: string;
  beatmap_md5: string;
  host_id: number;
  host_username: string | null;
  player_count: number;
  open_slots: number;
  slots: MultiplayerSlot[];
}

export interface InviteCodeRow {
  code: string;
  max_uses: number;
  uses: number;
  expires_at: string | null;
  revoked: boolean;
  created_at: string;
}

export interface RankRequestRow {
  id: number;
  artist: string;
  title: string;
  version: string;
  stars?: number;
  requester_username: string;
  target_status: number;
  note: string;
}

export interface ScoreFlagRow {
  id: number;
  score_id: number;
  user_id: number;
  user_role: string;
  username: string;
  artist: string;
  title: string;
  version: string;
  flag_type: string;
  severity: string;
  details: string;
  pp?: number;
  accuracy?: number;
  has_replay: boolean;
}
