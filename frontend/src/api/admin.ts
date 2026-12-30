import { fetchApiJson, type Fetcher } from "./client.ts";
import { authJsonInit } from "./auth.ts";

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
