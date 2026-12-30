// Public client entry point. Keep endpoint internals private to each module.
export {
  type ApiFailureKind,
  type ApiFailure,
  type ApiResult,
  ApiRequestError,
  isAbortError,
  describeApiFailure,
} from "./api/errors.ts";
export {
  type Fetcher,
  type ApiRequestOptions,
  fetchApiJson,
  readResponseJson,
} from "./api/client.ts";
export {
  type DashboardResults,
  type DashboardView,
  type DashboardLoadOptions,
  fetchDashboardJson,
  loadDashboardResults,
  dashboardViewFromResults,
} from "./api/dashboard.ts";
export {
  fetchUserProfile,
  searchPlayers,
  avatarError,
  bannerError,
  changeAvatar,
  changeBanner,
  updateProfile,
  changePassword,
} from "./api/users.ts";
export {
  searchBeatmaps,
  loadBeatmap,
} from "./api/beatmaps.ts";
export {
  fetchScoreDetail,
} from "./api/scores.ts";
export {
  fetchFriends,
  setFriend,
  fetchClans,
  fetchClanDetail,
  createClan,
  joinClan,
  leaveClan,
  deleteClan,
  fetchMultiplayerRooms,
  fetchMatches,
  fetchMatch,
} from "./api/community.ts";
export {
  fetchAuditLog,
  restrictUser,
  setLiveAnnouncement,
} from "./api/admin.ts";
