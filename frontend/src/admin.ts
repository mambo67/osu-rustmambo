import type { AdminStatus } from "./types";

export type AdminOperation = "role" | "beatmap" | "sync" | "restrict" | "reverify";

export function adminStatusMessageClass(status: AdminStatus): string {
  switch (status.tone) {
    case "success":
      return "msg ok";
    case "error":
      return "msg err";
    case "info":
      return "msg info";
  }
}

export function isExpiredSessionStatus(status: number): boolean {
  return status === 401;
}

export function adminHttpErrorMessage(
  status: number,
  fallback: string,
  serverMessage?: string | null,
): string {
  if (status === 401) {
    return "Your session expired. Please log in again.";
  }
  if (status === 403) {
    return "You do not have permission to perform this action.";
  }
  return serverMessage?.trim() || fallback;
}

export function adminBusyLabel(operation: AdminOperation | null): string {
  switch (operation) {
    case "role":
      return "Updating role…";
    case "beatmap":
      return "Updating beatmap status…";
    case "sync":
      return "Syncing beatmaps with Bancho…";
    case "restrict":
      return "Updating restriction…";
    case "reverify":
      return "Re-verifying legacy scores…";
    default:
      return "";
  }
}
