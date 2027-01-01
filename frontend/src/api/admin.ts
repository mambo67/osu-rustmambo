import { fetchApiJson, type Fetcher } from "./client.ts";
import { authJsonInit } from "./auth.ts";
import type { AdminUsersPage, AdminUsersQuery, AuthUser } from "../types";

export const DEFAULT_ADMIN_USERS_QUERY: AdminUsersQuery = {
  q: "",
  role: "all",
  restricted: "all",
  page: 1,
  limit: 25,
};

export function buildAdminUsersUrl(query: Partial<AdminUsersQuery> = {}): string {
  const merged = { ...DEFAULT_ADMIN_USERS_QUERY, ...query };
  const trimmedQ = merged.q.trim();
  const isDefault =
    trimmedQ === "" &&
    merged.role === "all" &&
    merged.restricted === "all" &&
    merged.page === 1 &&
    merged.limit === 25;
  if (isDefault) return "/api/admin/users";
  const params = new URLSearchParams();
  if (trimmedQ) params.set("q", trimmedQ);
  if (merged.role !== "all") params.set("role", merged.role);
  if (merged.restricted !== "all") params.set("restricted", merged.restricted);
  params.set("page", String(Math.max(1, merged.page)));
  params.set("limit", String(Math.min(100, Math.max(1, merged.limit))));
  return `/api/admin/users?${params.toString()}`;
}

export function normalizeAdminUsersPage(
  raw: AdminUsersPage | AuthUser[],
  fallbackQuery: AdminUsersQuery,
): AdminUsersPage {
  if (Array.isArray(raw)) {
    return {
      items: raw,
      total: raw.length,
      page: 1,
      limit: Math.max(fallbackQuery.limit, raw.length || 1),
      offset: 0,
      total_pages: 1,
    };
  }
  const items = Array.isArray(raw.items) ? raw.items : [];
  const total = typeof raw.total === "number" ? raw.total : items.length;
  const limit = typeof raw.limit === "number" && raw.limit > 0 ? raw.limit : fallbackQuery.limit;
  const page = typeof raw.page === "number" && raw.page > 0 ? raw.page : fallbackQuery.page;
  const offset = typeof raw.offset === "number" && raw.offset >= 0 ? raw.offset : (page - 1) * limit;
  const total_pages =
    typeof raw.total_pages === "number" && raw.total_pages > 0
      ? raw.total_pages
      : Math.max(1, Math.ceil(total / limit));
  return { items, total, page, limit, offset, total_pages };
}

export function fetchAdminUsers(
  token: string,
  query: Partial<AdminUsersQuery> = {},
  fetcher?: Fetcher,
) {
  return fetchApiJson<AdminUsersPage | AuthUser[]>(buildAdminUsersUrl(query), {
    fetcher,
    init: authJsonInit(token, "GET"),
  });
}

export function fetchAuditLog(token: string, fetcher?: Fetcher) {
  return fetchApiJson<import("../types").AuditLogEntry[]>("/api/admin/audit?limit=50", {
    fetcher,
    init: authJsonInit(token, "GET"),
  });
}

export function restrictUser(
  token: string,
  userId: number,
  restricted: boolean,
  fetcher?: Fetcher,
) {
  return fetchApiJson<{ user: import("../types").AuthUser }>(
    `/api/admin/users/${userId}/restrict`,
    {
      fetcher,
      init: authJsonInit(token, "PATCH", { restricted }),
    },
  );
}

export async function setLiveAnnouncement(token: string, message: string | null): Promise<boolean> {
  const res = await fetch("/api/admin/announcement", {
    method: "PUT",
    headers: { "Content-Type": "application/json", Authorization: "Bearer " + token },
    body: JSON.stringify({ message }),
  });
  return res.ok;
}
