import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { adminBusyLabel, adminHttpErrorMessage, isExpiredSessionStatus } from "../admin";
import { fetchAuditLog, readResponseJson, restrictUser } from "../api";
import {
  DEFAULT_ADMIN_USERS_QUERY,
  buildAdminUsersUrl,
  normalizeAdminUsersPage,
} from "../api/admin.ts";
import type {
  AdminBusy,
  AdminStatus,
  AdminUsersPage,
  AdminUsersQuery,
  AuditLogEntry,
  AuthUser,
  BeatmapRow,
  InviteCodeRow,
  RoleName,
} from "../types";

const usersLoadError = "Unable to load staff users. Please try again.";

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
  const [adminUsersQuery, setAdminUsersQuery] = useState<AdminUsersQuery>(DEFAULT_ADMIN_USERS_QUERY);
  const adminUsersQueryRef = useRef<AdminUsersQuery>(DEFAULT_ADMIN_USERS_QUERY);
  const [adminUsersMeta, setAdminUsersMeta] = useState({
    total: 0,
    page: 1,
    limit: DEFAULT_ADMIN_USERS_QUERY.limit,
    totalPages: 1,
  });
  const [adminUsersLoading, setAdminUsersLoading] = useState(false);
  const usersReqSeqRef = useRef(0);
  const [auditLog, setAuditLog] = useState<AuditLogEntry[]>([]);
  const [beatmaps, setBeatmaps] = useState<BeatmapRow[]>([]);
  const [adminStatus, setAdminStatus] = useState<AdminStatus | null>(null);
  const [adminBusy, setAdminBusy] = useState<AdminBusy>(null);

  // Search requests supersede other searches, never a full panel refresh.
  const panelSeq = useRef(0);
  const session = useRef(token);
  useLayoutEffect(() => {
    session.current = token;
    resetAdminState();
    return () => {
      session.current = "";
      panelSeq.current++;
      usersReqSeqRef.current++;
    };
  }, [token]);

  const loadAdminUsers = useCallback(
    async (activeToken: string, nextQuery?: AdminUsersQuery) => {
      if (!activeToken || activeToken !== session.current) return;
      const query = nextQuery ?? adminUsersQueryRef.current;
      const seq = ++usersReqSeqRef.current;
      setAdminUsersLoading(true);
      try {
        const uRes = await fetch(buildAdminUsersUrl(query), {
          headers: { Authorization: `Bearer ${activeToken}` },
        });
        if (seq !== usersReqSeqRef.current) return;
        if (isExpiredSessionStatus(uRes.status)) {
          panelSeq.current++;
          clearSession("Your session expired. Please log in again.");
          return;
        }
        if (uRes.status === 403) {
          panelSeq.current++;
          setInvites([]);
          setAuditLog([]);
          setIssuedResetToken(null);
          setAdminUsers([]);
          setAdminUsersMeta({ total: 0, page: 1, limit: query.limit, totalPages: 1 });
          setAdminStatus({
            tone: "error",
            text: "Access denied. Staff permissions may have changed.",
          });
          void loadMe(activeToken);
          return;
        }
        if (!uRes.ok) throw new Error("User request failed");
        const payload = await readResponseJson<AdminUsersPage | AuthUser[]>(uRes);
        if (seq !== usersReqSeqRef.current) return;
        if (!payload || (!Array.isArray(payload) && !Array.isArray(payload.items))) {
          throw new Error("Invalid user list");
        }
        setAdminStatus(prev => prev?.text === usersLoadError ? null : prev);
        const normalized = normalizeAdminUsersPage(payload, query);
        setAdminUsers(normalized.items);
        setAdminUsersMeta({
          total: normalized.total,
          page: normalized.page,
          limit: normalized.limit,
          totalPages: normalized.total_pages,
        });
      } catch {
        if (seq !== usersReqSeqRef.current) return;
        setAdminUsers([]);
        setAdminUsersMeta({ total: 0, page: 1, limit: query.limit, totalPages: 1 });
        setAdminStatus({ tone: "error", text: usersLoadError });
      } finally {
        if (seq === usersReqSeqRef.current) setAdminUsersLoading(false);
      }
    },
    [clearSession, loadMe],
  );

  const updateAdminUsersQuery = useCallback(
    (patch: Partial<Omit<AdminUsersQuery, "page">>) => {
      const next: AdminUsersQuery = {
        ...adminUsersQueryRef.current,
        ...patch,
        page: 1,
      };
      adminUsersQueryRef.current = next;
      setAdminUsersQuery(next);
      if (token) void loadAdminUsers(token, next);
    },
    [loadAdminUsers, token],
  );

  const setAdminUsersPage = useCallback(
    (page: number) => {
      const clamped = Math.max(1, page);
      const next: AdminUsersQuery = {
        ...adminUsersQueryRef.current,
        page: clamped,
      };
      adminUsersQueryRef.current = next;
      setAdminUsersQuery(next);
      if (token) void loadAdminUsers(token, next);
    },
    [loadAdminUsers, token],
  );

  const loadStaffData = useCallback(
    async (activeToken: string) => {
      if (!activeToken || activeToken !== session.current) return;
      const generation = ++panelSeq.current;
      const current = () => generation === panelSeq.current && session.current === activeToken;
      const expired = (status?: number) => {
        if (!current()) return true;
        if (status === undefined || !isExpiredSessionStatus(status)) return false;
        panelSeq.current++;
        clearSession("Your session expired. Please log in again.");
        return true;
      };
      const maps = async () => {
        const res = await fetch("/api/beatmaps");
        const rows = res.ok && await readResponseJson<BeatmapRow[]>(res);
        if (current() && Array.isArray(rows)) setBeatmaps(rows);
      };
      const audit = async () => {
        const result = await fetchAuditLog(activeToken);
        if (!result.ok) {
          if (!expired(result.error.status) && result.error.status === 403) setAuditLog([]);
        } else if (current()) setAuditLog(result.data);
      };
      const invites = async () => {
        const res = await fetch("/api/admin/invites", {
          headers: { Authorization: `Bearer ${activeToken}` },
        });
        if (expired(res.status)) return;
        if (res.status === 403) setInvites([]);
        if (!res.ok) return;
        const body = await readResponseJson<{ invites?: InviteCodeRow[] }>(res);
        if (current() && Array.isArray(body?.invites)) setInvites(body.invites);
      };
      const details = async () => {
        await loadAdminUsers(activeToken);
        if (current()) await Promise.allSettled([audit(), invites()]);
      };
      await Promise.allSettled([maps(), details()]);
    },
    [clearSession, loadAdminUsers],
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
    panelSeq.current++;
    usersReqSeqRef.current++;
    adminUsersQueryRef.current = DEFAULT_ADMIN_USERS_QUERY;
    setAdminUsersQuery(DEFAULT_ADMIN_USERS_QUERY);
    setAdminUsersMeta({
      total: 0,
      page: 1,
      limit: DEFAULT_ADMIN_USERS_QUERY.limit,
      totalPages: 1,
    });
    setAdminUsersLoading(false);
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
    adminUsersQuery,
    adminUsersMeta,
    adminUsersLoading,
    updateAdminUsersQuery,
    setAdminUsersPage,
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
