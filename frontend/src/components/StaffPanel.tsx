import { useEffect, useState } from "react";
import { adminStatusMessageClass } from "../admin";
import { setLiveAnnouncement } from "../api";
import { t } from "../i18n";
import { ReplayViewerModal } from "./ReplayViewerModal";
import type {
  AdminBusy,
  AdminRestrictedFilter,
  AdminStatus,
  AdminUsersQuery,
  AuditLogEntry,
  AuthUser,
  BeatmapRow,
  InviteCodeRow,
  RankRequestRow,
  RoleName,
  ScoreFlagRow,
} from "../types";
import { CountryChip, RoleBadge } from "./Badges";

const ROLES: RoleName[] = ["owner", "admin", "mod", "bat", "supporter", "player"];

const BEATMAP_STATUSES = [
  { value: 0, label: "Pending" },
  { value: 2, label: "Ranked" },
  { value: 3, label: "Approved" },
  { value: 4, label: "Qualified" },
  { value: 5, label: "Loved" },
];

interface StaffPanelProps {
  isOwner: boolean;
  currentUserId: number | null;
  adminUsers: AuthUser[];
  adminUsersQuery?: AdminUsersQuery;
  adminUsersMeta?: { total: number; page: number; limit: number; totalPages: number };
  adminUsersLoading?: boolean;
  onAdminUsersQueryChange?: (patch: Partial<Omit<AdminUsersQuery, "page">>) => void;
  onAdminUsersPageChange?: (page: number) => void;
  auditLog: AuditLogEntry[];
  onRestrictChange: (userId: number, restricted: boolean) => void;
  beatmaps: BeatmapRow[];
  adminStatus: AdminStatus | null;
  adminBusy: AdminBusy;
  onRoleChange: (userId: number, role: RoleName) => void;
  onBeatmapStatusChange: (md5: string, status: number) => void;
  onSyncAllBeatmaps: () => void;
  onReverifyLegacyScores?: () => void;
  invites?: InviteCodeRow[];
  issuedResetToken?: { username: string; token: string } | null;
  onCreateInvite?: () => void;
  onRevokeInvite?: (code: string) => void;
  onIssueResetToken?: (userId: number, username: string) => void;
  onDismissResetToken?: () => void;
  token?: string;
  currentAnnouncement?: string | null;
  onAnnouncementChanged?: () => void;
  onQueueResolved?: () => void;
}

export function StaffPanel({
  isOwner,
  currentUserId,
  adminUsers,
  adminUsersQuery,
  adminUsersMeta,
  adminUsersLoading = false,
  onAdminUsersQueryChange,
  onAdminUsersPageChange,
  auditLog,
  onRestrictChange,
  beatmaps,
  adminStatus,
  adminBusy,
  onRoleChange,
  onBeatmapStatusChange,
  onSyncAllBeatmaps,
  onReverifyLegacyScores,
  invites = [],
  issuedResetToken = null,
  onCreateInvite,
  onRevokeInvite,
  onIssueResetToken,
  onDismissResetToken,
  token = "",
  currentAnnouncement,
  onAnnouncementChanged,
  onQueueResolved,
}: StaffPanelProps) {
  const busy = adminBusy !== null;
  const [announcement, setAnnouncement] = useState(currentAnnouncement ?? "");
  const [rankRequests, setRankRequests] = useState<RankRequestRow[]>([]);
  const [flags, setFlags] = useState<ScoreFlagRow[]>([]);
  const [inspectId, setInspectId] = useState<number|null>(null);
  const [queueBusy, setQueueBusy] = useState(false);
  const [queueError, setQueueError] = useState<string | null>(null);
  useEffect(() => {
    setAnnouncement(currentAnnouncement ?? "");
  }, [currentAnnouncement]);
  const loadQueues = () => {
    if (!token) return;
    const h = { Authorization: `Bearer ${token}` };
    fetch("/api/admin/rank-requests", { headers: h })
      .then((r) => (r.ok ? r.json() : null))
      .then((d) => Array.isArray(d?.requests) && setRankRequests(d.requests))
      .catch(() => {});
    fetch("/api/admin/flags", { headers: h })
      .then((r) => (r.ok ? r.json() : null))
      .then((d) => Array.isArray(d?.flags) && setFlags(d.flags))
      .catch(() => {});
  };
  useEffect(loadQueues, [token]);
  const resolve = async (url: string, action: string) => {
    if (queueBusy) return;
    setQueueBusy(true);
    setQueueError(null);
    try {
      const r = await fetch(url, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ action }),
      });
      if (!r.ok) {
        setQueueError(`Action failed (HTTP ${r.status}).`);
      }
      loadQueues();
      if (r.ok) onQueueResolved?.();
    } catch {
      setQueueError("Network error while updating queue.");
    } finally {
      setQueueBusy(false);
    }
  };
  const downloadFlagReplay = async (scoreId: number) => {
    if (queueBusy) return;
    setQueueBusy(true);
    setQueueError(null);
    try {
      const r = await fetch(`/api/replays/${scoreId}`, {
        headers: { Authorization: `Bearer ${token}` },
      });
      if (!r.ok) {
        setQueueError(`Failed to download replay (HTTP ${r.status}).`);
        return;
      }
      const blob = await r.blob();
      const url = URL.createObjectURL(blob);
      try {
        const a = document.createElement("a");
        a.href = url;
        a.download = `${scoreId}.osr`;
        document.body.appendChild(a);
        a.click();
        a.remove();
      } finally {
        URL.revokeObjectURL(url);
      }
    } catch {
      setQueueError("Network error while downloading replay.");
    } finally {
      setQueueBusy(false);
    }
  };

  return (
    <section className="card" aria-busy={busy}>
      <div className="header" style={{ marginBottom: 12 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18 }}>
            {isOwner ? t("ownerControlPanel") : t("staffAdminPanel")}
          </h2>
          <div className="muted">{t("staffSub")}</div>
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          {onReverifyLegacyScores && (
            <button
              type="button"
              className="btn"
              onClick={onReverifyLegacyScores}
              disabled={busy}
            >
              {adminBusy === "reverify" ? t("reverifying") : t("reverifyLegacyScores")}
            </button>
          )}
          <button
            type="button"
            className="btn primary"
            onClick={onSyncAllBeatmaps}
            disabled={busy}
          >
            {adminBusy === "sync" ? t("syncing") : t("syncBeatmaps")}
          </button>
        </div>
      </div>

      {adminStatus && (
        <div
          className={adminStatusMessageClass(adminStatus)}
          style={{ marginBottom: 12 }}
          role={adminStatus.tone === "error" ? "alert" : "status"}
        >
          {adminStatus.text}
        </div>
      )}

      {issuedResetToken && (
        <div className="notice-banner" style={{ marginBottom: 12 }} role="status">
          <strong>One-time reset token for {issuedResetToken.username}:</strong>{" "}
          <code>{issuedResetToken.token}</code>{" "}
          {onDismissResetToken && (
            <button type="button" className="btn" onClick={onDismissResetToken}>
              Dismiss
            </button>
          )}
        </div>
      )}

      <h3 style={{ margin: "12px 0 8px", fontSize: 15 }}>{t("usersAndRoles")}</h3>
      {onAdminUsersQueryChange && adminUsersQuery && (
        <div className="staff-users-toolbar">
          <input
            type="search"
            aria-label="Search staff users"
            placeholder={t("searchUsersPlaceholder")}
            value={adminUsersQuery.q}
            onChange={(e) => onAdminUsersQueryChange({ q: e.target.value })}
          />
          <select
            aria-label="Filter users by role"
            value={adminUsersQuery.role}
            onChange={(e) =>
              onAdminUsersQueryChange({ role: e.target.value as RoleName | "all" })
            }
          >
            <option value="all">{t("allRoles")}</option>
            {ROLES.map((r) => (
              <option key={r} value={r}>
                {r.toUpperCase()}
              </option>
            ))}
          </select>
          <select
            aria-label="Filter users by restriction"
            value={adminUsersQuery.restricted}
            onChange={(e) =>
              onAdminUsersQueryChange({
                restricted: e.target.value as AdminRestrictedFilter,
              })
            }
          >
            <option value="all">{t("allStatuses")}</option>
            <option value="false">{t("activeOnly")}</option>
            <option value="true">{t("restrictedOnly")}</option>
          </select>
          {(adminUsersQuery.q.trim() !== "" ||
            adminUsersQuery.role !== "all" ||
            adminUsersQuery.restricted !== "all") && (
            <button
              type="button"
              className="btn btn-sm"
              disabled={adminUsersLoading}
              onClick={() =>
                onAdminUsersQueryChange({ q: "", role: "all", restricted: "all" })
              }
            >
              {t("reset")}
            </button>
          )}
        </div>
      )}
      <div className="table-wrap">
        <table>
          <thead>
            <tr>
              <th>ID</th>
              <th>Username</th>
              <th>Role</th>
              <th>Restriction</th>
            </tr>
          </thead>
          <tbody>
            {adminUsers.length === 0 ? (
              <tr>
                <td colSpan={4} className="muted">
                  {adminUsersLoading ? t("searchingPlayers") : t("noPlayersFound")}
                </td>
              </tr>
            ) : (
              adminUsers.map((u) => (
              <tr key={u.id}>
                <td>#{u.id}</td>
                <td>
                  <CountryChip code={u.country} /> {u.username}
                  <RoleBadge role={u.role} />
                  {u.restricted && (
                    <span className="mp-team mp-team-red">Restricted</span>
                  )}
                </td>
                <td>
                  {isOwner ? (
                    <select
                      aria-label={`Role for ${u.username}`}
                      value={u.role}
                      disabled={busy}
                      onChange={(e) => onRoleChange(u.id, e.target.value as RoleName)}
                    >
                      {ROLES.map((r) => (
                        <option key={r} value={r}>
                          {r.toUpperCase()}
                        </option>
                      ))}
                    </select>
                  ) : (
                    u.role.toUpperCase()
                  )}
                </td>
                <td>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    {u.role !== "owner" && u.id !== currentUserId ? (
                      <button
                        type="button"
                        className="btn"
                        disabled={busy}
                        onClick={() => onRestrictChange(u.id, !u.restricted)}
                      >
                        {u.restricted ? t("unrestrict") : t("restrict")}
                      </button>
                    ) : (
                      <span className="muted">—</span>
                    )}
                    {onIssueResetToken &&
                      u.id !== 1 &&
                      (isOwner || (u.role !== "owner" && u.role !== "admin")) && (
                        <button
                          type="button"
                          className="btn"
                          disabled={busy}
                          onClick={() => onIssueResetToken(u.id, u.username)}
                        >
                          Reset PW
                        </button>
                      )}
                  </div>
                </td>
              </tr>
              ))
            )}
          </tbody>
        </table>
      </div>
      {onAdminUsersPageChange && adminUsersMeta && adminUsersMeta.total > 0 && (
        <div className="beatmap-pagination staff-users-pagination">
          <button
            type="button"
            className="btn btn-sm"
            disabled={adminUsersMeta.page <= 1 || adminUsersLoading}
            onClick={() => onAdminUsersPageChange(adminUsersMeta.page - 1)}
          >
            {t("prev")}
          </button>
          <span className="muted" role="status">
            {`${(adminUsersMeta.page - 1) * adminUsersMeta.limit + 1}–${Math.min(
              adminUsersMeta.page * adminUsersMeta.limit,
              adminUsersMeta.total,
            )} of ${adminUsersMeta.total} (Page ${adminUsersMeta.page} / ${adminUsersMeta.totalPages})`}
          </span>
          <button
            type="button"
            className="btn btn-sm"
            disabled={adminUsersMeta.page >= adminUsersMeta.totalPages || adminUsersLoading}
            onClick={() => onAdminUsersPageChange(adminUsersMeta.page + 1)}
          >
            {t("next")}
          </button>
        </div>
      )}

      <div className="header" style={{ margin: "18px 0 8px" }}>
        <h3 style={{ margin: 0, fontSize: 15 }}>{t("inviteCodes")}</h3>
        {onCreateInvite && (
          <button
            type="button"
            className="btn"
            disabled={busy}
            onClick={onCreateInvite}
          >
            {t("createInvite")}
          </button>
        )}
      </div>
      {invites.length === 0 ? (
        <div className="empty-state">{t("noInvites")}</div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Code</th>
                <th>Uses</th>
                <th>Expires</th>
                <th>Status</th>
                <th>Action</th>
              </tr>
            </thead>
            <tbody>
              {invites.map((inv) => (
                <tr key={inv.code}>
                  <td>
                    <code>{inv.code}</code> <button type="button" className="btn btn-sm" onClick={() => void navigator.clipboard?.writeText(inv.code)}>Copy</button>
                  </td>
                  <td>
                    {inv.uses}/{inv.max_uses}
                  </td>
                  <td>{inv.expires_at ?? "Never"}</td>
                  <td>{inv.revoked ? "Revoked" : inv.uses >= inv.max_uses ? "Used" : "Active"}</td>
                  <td>
                    {!inv.revoked && onRevokeInvite ? (
                      <button
                        type="button"
                        className="btn"
                        disabled={busy}
                        onClick={() => onRevokeInvite(inv.code)}
                      >
                        {t("revoke")}
                      </button>
                    ) : (
                      <span className="muted">—</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>{t("cachedBeatmaps")}</h3>
      {beatmaps.length === 0 ? (
        <div className="empty-state">{t("noCachedBeatmaps")}</div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Beatmap</th>
                <th>Stars</th>
                <th>Status</th>
              </tr>
            </thead>
            <tbody>
              {beatmaps.map((b) => (
                <tr key={b.md5}>
                  <td>
                    {b.artist} - {b.title} [{b.version}]
                  </td>
                  <td>{b.stars.toFixed(2)}★</td>
                  <td>
                    <select
                      aria-label={`Status for ${b.title}`}
                      value={b.status}
                      disabled={busy}
                      onChange={(e) =>
                        onBeatmapStatusChange(b.md5, Number(e.target.value))
                      }
                    >
                      {BEATMAP_STATUSES.map((st) => (
                        <option key={st.value} value={st.value}>
                          {st.label}
                        </option>
                      ))}
                    </select>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>{t("liveAnnouncementBanner")}</h3>
      <div className="muted" style={{ marginBottom: 8 }}>
        {currentAnnouncement || "No live announcement."}
      </div>
      <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
        <input
          aria-label="Live announcement"
          maxLength={300}
          style={{ flex: "1 1 260px" }}
          value={announcement}
          onChange={(e) => setAnnouncement(e.target.value)}
        />
        <button
          type="button"
          className="btn"
          onClick={async () => {
            if (await setLiveAnnouncement(token, announcement)) {
              onAnnouncementChanged?.();
            }
          }}
        >
          {t("publishBanner")}
        </button>
        <button
          type="button"
          className="btn"
          onClick={async () => {
            if (await setLiveAnnouncement(token, null)) {
              setAnnouncement("");
              onAnnouncementChanged?.();
            }
          }}
        >
          {t("clearBanner")}
        </button>
      </div>

      <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>{t("beatmapRankRequests")}</h3>
      {queueError && (
        <div className="msg err" role="alert" style={{ marginBottom: 8 }}>
          {queueError}
        </div>
      )}
      {rankRequests.length === 0 ? (
        <div className="empty-state">{t("noPendingRankRequests")}</div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Beatmap</th>
                <th>Requester</th>
                <th>Target</th>
                <th>Note</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {rankRequests.map((r) => (
                <tr key={r.id}>
                  <td>
                    {r.artist} - {r.title} [{r.version}]{" "}
                    <span className="muted">★{r.stars?.toFixed?.(2)}</span>
                  </td>
                  <td>{r.requester_username}</td>
                  <td>{r.target_status === 5 ? "Loved" : "Ranked"}</td>
                  <td>{r.note || <span className="muted">—</span>}</td>
                  <td>
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      <button
                        type="button"
                        className="btn"
                        disabled={busy || queueBusy}
                        onClick={() =>
                          resolve(`/api/admin/rank-requests/${r.id}/resolve`, "approve")
                        }
                      >
                        {t("approve")}
                      </button>
                      <button
                        type="button"
                        className="btn"
                        disabled={busy || queueBusy}
                        onClick={() =>
                          resolve(`/api/admin/rank-requests/${r.id}/resolve`, "reject")
                        }
                      >
                        {t("reject")}
                      </button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>{t("antiCheatQueue")}</h3>
      {flags.length === 0 ? (
        <div className="empty-state">{t("noPendingFlags")}</div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Player</th>
                <th>Beatmap</th>
                <th>Flag</th>
                <th>Score</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {flags.map((f) => (
                <tr key={f.id}>
                  <td>{f.username}</td>
                  <td>
                    {f.artist} - {f.title} [{f.version}]
                  </td>
                  <td>
                    <div>
                      <strong>{f.flag_type}</strong>{" "}
                      <span className="muted">({f.severity})</span>
                    </div>
                    <div className="muted">{f.details}</div>
                  </td>
                  <td>
                    {f.pp?.toFixed?.(2)}pp / {f.accuracy?.toFixed?.(2)}%
                  </td>
                  <td>
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      {f.has_replay && (<><button type="button" className="btn" disabled={busy || queueBusy} onClick={() => setInspectId(f.score_id)}>{t("inspectReplay")}</button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={busy || queueBusy}
                          onClick={() => void downloadFlagReplay(f.score_id)}
                        >
                          ↓ .osr
                        </button></>)}
                      <button
                        type="button"
                        className="btn"
                        disabled={busy || queueBusy}
                        onClick={() =>
                          resolve(`/api/admin/flags/${f.id}/resolve`, "dismiss")
                        }
                      >
                        {t("dismiss")}
                      </button>
                      {f.user_role !== "owner" && f.user_id !== currentUserId && (
                        <button
                          type="button"
                          className="btn"
                          disabled={busy || queueBusy}
                          onClick={() =>
                            resolve(`/api/admin/flags/${f.id}/resolve`, "restrict")
                          }
                        >
                          {t("restrictUser")}
                        </button>
                      )}
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>{t("auditLog")}</h3>
      {auditLog.length === 0 ? (
        <div className="empty-state">{t("noAuditLogs")}</div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>{t("when")}</th>
                <th>{t("actor")}</th>
                <th>{t("action")}</th>
                <th>{t("target")}</th>
                <th>{t("details")}</th>
              </tr>
            </thead>
            <tbody>
              {auditLog.map((entry) => (
                <tr key={entry.id}>
                  <td>{entry.created_at}</td>
                  <td>{entry.actor_username}</td>
                  <td>{entry.action}</td>
                  <td>
                    {entry.target_type} {entry.target_id}
                  </td>
                  <td>{entry.details}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {inspectId !== null && <ReplayViewerModal scoreId={inspectId} token={token} onClose={() => setInspectId(null)} />}
    </section>
  );
}
