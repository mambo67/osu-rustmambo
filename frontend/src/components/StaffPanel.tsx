import { adminStatusMessageClass } from "../admin";
import type {
  AdminBusy,
  AdminStatus,
  AuditLogEntry,
  AuthUser,
  BeatmapRow,
  RoleName,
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
  auditLog: AuditLogEntry[];
  onRestrictChange: (userId: number, restricted: boolean) => void;
  beatmaps: BeatmapRow[];
  adminStatus: AdminStatus | null;
  adminBusy: AdminBusy;
  onRoleChange: (userId: number, role: RoleName) => void;
  onBeatmapStatusChange: (md5: string, status: number) => void;
  onSyncAllBeatmaps: () => void;
}

export function StaffPanel({
  isOwner,
  currentUserId,
  adminUsers,
  auditLog,
  onRestrictChange,
  beatmaps,
  adminStatus,
  adminBusy,
  onRoleChange,
  onBeatmapStatusChange,
  onSyncAllBeatmaps,
}: StaffPanelProps) {
  const busy = adminBusy !== null;

  return (
    <section className="card" aria-busy={busy}>
      <div className="header" style={{ marginBottom: 12 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18 }}>
            {isOwner ? "Owner Control Panel" : "Staff Admin Panel"}
          </h2>
          <div className="muted">
            Manage player roles, beatmap ranked statuses, and Bancho sync
          </div>
        </div>
        <button
          type="button"
          className="btn primary"
          onClick={onSyncAllBeatmaps}
          disabled={busy}
        >
          {adminBusy === "sync" ? "Syncing..." : "Sync Beatmaps"}
        </button>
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

      <h3 style={{ margin: "12px 0 8px", fontSize: 15 }}>Users &amp; Roles</h3>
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
            {adminUsers.map((u) => (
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
                  {u.role !== "owner" && u.id !== currentUserId ? (
                    <button
                      type="button"
                      className="btn"
                      disabled={busy}
                      onClick={() => onRestrictChange(u.id, !u.restricted)}
                    >
                      {u.restricted ? "Unrestrict" : "Restrict"}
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

      <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>Cached Beatmaps</h3>
      {beatmaps.length === 0 ? (
        <div className="empty-state">No beatmaps cached yet.</div>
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

      <h3 style={{ margin: "18px 0 8px", fontSize: 15 }}>Audit Log</h3>
      {auditLog.length === 0 ? (
        <div className="empty-state">No admin actions recorded yet.</div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>When</th>
                <th>Actor</th>
                <th>Action</th>
                <th>Target</th>
                <th>Details</th>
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
    </section>
  );
}
