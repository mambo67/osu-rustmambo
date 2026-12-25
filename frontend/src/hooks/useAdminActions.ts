import { useCallback, useState } from "react";
import { adminBusyLabel, adminHttpErrorMessage, isExpiredSessionStatus } from "../admin";
import { fetchAuditLog, readResponseJson, restrictUser } from "../api";
import type {
  AdminBusy,
  AdminStatus,
  AuditLogEntry,
  AuthUser,
  BeatmapRow,
  InviteCodeRow,
  RoleName,
} from "../types";

interface UseAdminActionsParams {
  token: string;
  clearSession: (msg?: string) => void;
  refreshView: () => void;
  loadMe: (activeToken: string) => Promise<void>;
}

export function useAdminActions({
  token,
  clearSession,
  refreshView,
  loadMe,
}: UseAdminActionsParams) {
  const [invites, setInvites] = useState<InviteCodeRow[]>([]);
  const [issuedResetToken, setIssuedResetToken] = useState<{
    username: string;
    token: string;
  } | null>(null);
  const [adminUsers, setAdminUsers] = useState<AuthUser[]>([]);
  const [auditLog, setAuditLog] = useState<AuditLogEntry[]>([]);
  const [beatmaps, setBeatmaps] = useState<BeatmapRow[]>([]);
  const [adminStatus, setAdminStatus] = useState<AdminStatus | null>(null);
  const [adminBusy, setAdminBusy] = useState<AdminBusy>(null);

  const loadStaffData = useCallback(
    async (activeToken: string) => {
      if (!activeToken) return;
      try {
        const [uRes, bRes] = await Promise.all([
          fetch("/api/admin/users", {
            headers: { Authorization: `Bearer ${activeToken}` },
          }),
          fetch("/api/beatmaps"),
        ]);
        if (isExpiredSessionStatus(uRes.status)) {
          clearSession("Your session expired. Please log in again.");
          return;
        }
        if (uRes.ok) {
          const users = await readResponseJson<AuthUser[]>(uRes);
          if (Array.isArray(users)) setAdminUsers(users);
        }
        if (bRes.ok) {
          const rows = await readResponseJson<BeatmapRow[]>(bRes);
          if (Array.isArray(rows)) setBeatmaps(rows);
        }
        const audit = await fetchAuditLog(activeToken);
        if (audit.ok) setAuditLog(audit.data);
        const invRes = await fetch("/api/admin/invites", {
          headers: { Authorization: `Bearer ${activeToken}` },
        });
        if (invRes.ok) {
          const body = await readResponseJson<{ invites?: InviteCodeRow[] }>(invRes);
          if (Array.isArray(body?.invites)) setInvites(body.invites);
        }
      } catch {
        // Ignore transient staff panel error
      }
    },
    [clearSession],
  );

  async function handleRoleChange(userId: number, role: RoleName) {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    setAdminStatus({ tone: "info", text: adminBusyLabel("role") });
    try {
      const res = await fetch(`/api/admin/users/${userId}/role`, {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ role }),
      });
      const data = await readResponseJson<{ user?: AuthUser; error?: string }>(res);
      if (!res.ok) {
        if (isExpiredSessionStatus(res.status)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(res.status, "Failed to update role", data?.error),
        });
        return;
      }
      if (!data?.user) {
        setAdminStatus({ tone: "error", text: "Role update returned an invalid response" });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `Updated ${data.user.username} to ${data.user.role.toUpperCase()}`,
      });
      refreshView();
      await Promise.all([loadStaffData(token), loadMe(token)]);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while updating role. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleCreateInvite() {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    try {
      const res = await fetch("/api/admin/invites", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({}),
      });
      if (isExpiredSessionStatus(res.status)) {
        clearSession("Your session expired. Please log in again.");
        return;
      }
      if (!res.ok) {
        setAdminStatus({ tone: "error", text: "Failed to create invite code" });
        return;
      }
      const data = await readResponseJson<{ code?: string }>(res);
      setAdminStatus({
        tone: "success",
        text: data?.code ? `Created invite: ${data.code}` : "Invite created",
      });
      await loadStaffData(token);
    } catch {
      setAdminStatus({ tone: "error", text: "Network error while creating invite." });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleRevokeInvite(code: string) {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    try {
      const res = await fetch(`/api/admin/invites/${encodeURIComponent(code)}`, {
        method: "DELETE",
        headers: { Authorization: `Bearer ${token}` },
      });
      if (isExpiredSessionStatus(res.status)) {
        clearSession("Your session expired. Please log in again.");
        return;
      }
      setAdminStatus(
        res.ok
          ? { tone: "success", text: `Revoked invite ${code}` }
          : { tone: "error", text: "Failed to revoke invite code" },
      );
      await loadStaffData(token);
    } catch {
      setAdminStatus({ tone: "error", text: "Network error while revoking invite." });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleIssueResetToken(userId: number, username: string) {
    if (adminBusy !== null) return;
    setAdminBusy("role");
    try {
      const res = await fetch(`/api/admin/users/${userId}/reset-token`, {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      });
      if (isExpiredSessionStatus(res.status)) {
        clearSession("Your session expired. Please log in again.");
        return;
      }
      const data = await readResponseJson<{ token?: string; error?: string }>(res);
      if (!res.ok || !data?.token) {
        setAdminStatus({
          tone: "error",
          text: data?.error ?? "Failed to issue reset token",
        });
        return;
      }
      setIssuedResetToken({ username, token: data.token });
      setAdminStatus({ tone: "success", text: `Issued reset token for ${username}` });
      await loadStaffData(token);
    } catch {
      setAdminStatus({ tone: "error", text: "Network error while issuing reset token." });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleRestrictChange(userId: number, restricted: boolean) {
    if (adminBusy !== null) return;
    setAdminBusy("restrict");
    setAdminStatus({ tone: "info", text: adminBusyLabel("restrict") });
    try {
      const result = await restrictUser(token, userId, restricted);
      if (!result.ok) {
        if (isExpiredSessionStatus(result.error.status ?? 0)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(
            result.error.status ?? 0,
            "Failed to update restriction",
            result.error.message,
          ),
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `${result.data.user.username} is now ${restricted ? "restricted" : "unrestricted"}`,
      });
      refreshView();
      await loadStaffData(token);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while updating restriction. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleBeatmapStatusChange(md5: string, status: number) {
    if (adminBusy !== null) return;
    setAdminBusy("beatmap");
    setAdminStatus({ tone: "info", text: adminBusyLabel("beatmap") });
    try {
      const res = await fetch(`/api/admin/beatmaps/${md5}/status`, {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`,
        },
        body: JSON.stringify({ status }),
      });
      const data = await readResponseJson<{ beatmap?: BeatmapRow; error?: string }>(res);
      if (!res.ok) {
        if (isExpiredSessionStatus(res.status)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(
            res.status,
            "Failed to update beatmap status",
            data?.error,
          ),
        });
        return;
      }
      if (!data?.beatmap) {
        setAdminStatus({
          tone: "error",
          text: "Beatmap update returned an invalid response",
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `Updated ${data.beatmap.title} status`,
      });
      refreshView();
      await loadStaffData(token);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while updating beatmap status. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleSyncAllBeatmaps() {
    if (adminBusy !== null) return;
    setAdminBusy("sync");
    setAdminStatus({ tone: "info", text: adminBusyLabel("sync") });
    try {
      const res = await fetch("/api/beatmaps/sync", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      });
      const data = await readResponseJson<{ synced?: number; error?: string }>(res);
      if (!res.ok) {
        if (isExpiredSessionStatus(res.status)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(res.status, "Sync failed", data?.error),
        });
        return;
      }
      if (typeof data?.synced !== "number") {
        setAdminStatus({
          tone: "error",
          text: "Beatmap sync returned an invalid response",
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `Synced ${data.synced} beatmap(s) from Bancho`,
      });
      refreshView();
      await loadStaffData(token);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while syncing beatmaps. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  async function handleReverifyLegacyScores() {
    if (adminBusy !== null) return;
    setAdminBusy("reverify");
    setAdminStatus({ tone: "info", text: adminBusyLabel("reverify") });
    try {
      const res = await fetch("/api/admin/scores/reverify", {
        method: "POST",
        headers: { Authorization: `Bearer ${token}` },
      });
      const data = await readResponseJson<{
        scanned?: number;
        promoted?: number;
        skipped_missing_files?: number;
        failed_simulation?: number;
        error?: string;
      }>(res);
      if (!res.ok) {
        if (isExpiredSessionStatus(res.status)) {
          clearSession("Your session expired. Please log in again.");
        }
        setAdminStatus({
          tone: "error",
          text: adminHttpErrorMessage(
            res.status,
            "Legacy score re-verification failed",
            data?.error,
          ),
        });
        return;
      }
      if (
        typeof data?.scanned !== "number" ||
        typeof data?.promoted !== "number" ||
        typeof data?.skipped_missing_files !== "number" ||
        typeof data?.failed_simulation !== "number"
      ) {
        setAdminStatus({
          tone: "error",
          text: "Legacy score re-verification returned an invalid response",
        });
        return;
      }
      setAdminStatus({
        tone: "success",
        text: `Re-verified ${data.scanned} legacy score(s): promoted ${data.promoted}, skipped ${data.skipped_missing_files} missing file(s), ${data.failed_simulation} failed simulation.`,
      });
      refreshView();
      await loadStaffData(token);
    } catch {
      setAdminStatus({
        tone: "error",
        text: "Network error while re-verifying legacy scores. Please try again.",
      });
    } finally {
      setAdminBusy(null);
    }
  }

  function resetAdminState() {
    setAdminUsers([]);
    setAuditLog([]);
    setBeatmaps([]);
    setInvites([]);
    setIssuedResetToken(null);
    setAdminStatus(null);
    setAdminBusy(null);
  }

  return {
    invites,
    issuedResetToken,
    setIssuedResetToken,
    adminUsers,
    auditLog,
    beatmaps,
    adminStatus,
    adminBusy,
    setAdminStatus,
    setAdminBusy,
    resetAdminState,
    loadStaffData,
    handleRoleChange,
    handleCreateInvite,
    handleRevokeInvite,
    handleIssueResetToken,
    handleRestrictChange,
    handleBeatmapStatusChange,
    handleSyncAllBeatmaps,
    handleReverifyLegacyScores,
  };
}
