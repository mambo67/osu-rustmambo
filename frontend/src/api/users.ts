import type { PlayerMatch, UserProfile } from "../types";
import { ApiRequestError } from "./errors.ts";
import { fetchApiJson, type Fetcher, type ApiRequestOptions } from "./client.ts";
import { authJsonInit } from "./auth.ts";

export async function fetchUserProfile(
  userId: number,
  mode: number,
  options: ApiRequestOptions & { rx?: boolean; token?: string } = {},
): Promise<UserProfile> {
  const { rx = false, token, ...requestOptions } = options;
  if (token) {
    const headers = new Headers(requestOptions.init?.headers);
    headers.set("Authorization", `Bearer ${token}`);
    requestOptions.init = { ...requestOptions.init, headers };
  }
  const rxParam = rx && mode === 0 ? "&rx=1" : "";
  const result = await fetchApiJson<UserProfile>(
    `/api/users/${userId}?mode=${mode}${rxParam}`,
    requestOptions,
  );
  if (!result.ok) {
    throw new ApiRequestError(result.error);
  }
  return result.data;
}

export function searchPlayers(query: string, options: ApiRequestOptions = {}) {
  return fetchApiJson<PlayerMatch[]>("/api/users/search?q=" + encodeURIComponent(query.trim()), options);
}

type ImageInfo = Pick<File, "size" | "type">;

function imageError(file: ImageInfo, limitMiB: number): string | null {
  if (file.size > limitMiB * 1024 * 1024) return "Maximum size is " + limitMiB + " MiB.";
  if (!["image/png", "image/jpeg", "image/webp"].includes(file.type)) return "Choose a PNG, JPEG or WebP image.";
  return null;
}

export function avatarError(file: ImageInfo): string | null {
  return imageError(file, 2);
}

export function bannerError(file: ImageInfo): string | null {
  return imageError(file, 4);
}

function mediaRequest(token: string, file: File | null): RequestInit {
  return {
    method: file ? "POST" : "DELETE",
    headers: { Authorization: "Bearer " + token },
    body: file,
  };
}

export function changeAvatar(token: string, file: File | null, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean; avatar_url?: string }>("/api/users/me/avatar", {
    fetcher,
    init: mediaRequest(token, file),
  });
}

export function changeBanner(token: string, file: File | null, fetcher?: Fetcher) {
  return fetchApiJson<{ ok: boolean; banner_url?: string }>("/api/users/me/banner", {
    fetcher,
    init: mediaRequest(token, file),
  });
}

export function updateProfile(
  token: string,
  changes: { bio?: string; country?: string },
  fetcher?: Fetcher,
) {
  return fetchApiJson<{ ok: boolean; user: import("../types").AuthUser }>(
    "/api/users/me/profile",
    { fetcher, init: authJsonInit(token, "PATCH", changes) },
  );
}

export function changePassword(
  token: string,
  currentPassword: string,
  newPassword: string,
  fetcher?: Fetcher,
) {
  return fetchApiJson<{ ok: boolean }>("/api/users/me/password", {
    fetcher,
    init: authJsonInit(token, "POST", {
      current_password: currentPassword,
      new_password: newPassword,
    }),
  });
}
