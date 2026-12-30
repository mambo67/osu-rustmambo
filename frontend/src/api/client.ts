import { apiFailure, isAbortError, type ApiResult } from "./errors.ts";

export type Fetcher = (
  input: RequestInfo | URL,
  init?: RequestInit,
) => Promise<Response>;

export interface ApiRequestOptions {
  fetcher?: Fetcher;
  signal?: AbortSignal;
  init?: RequestInit;
}

function isJsonContentType(contentType: string | null): boolean {
  if (!contentType) return false;
  const mime = contentType.split(";")[0]?.trim().toLowerCase() ?? "";
  return mime === "application/json" || mime.endsWith("+json");
}

function looksLikeHtml(body: string): boolean {
  return /^\s*(?:<!doctype\s+html|<html[\s>])/i.test(body);
}

function extractErrorMessage(body: string): string | null {
  if (!body.trim()) return null;
  try {
    const parsed = JSON.parse(body) as unknown;
    if (
      parsed &&
      typeof parsed === "object" &&
      "error" in parsed &&
      typeof (parsed as { error?: unknown }).error === "string"
    ) {
      return (parsed as { error: string }).error;
    }
  } catch {
    // Non-JSON error bodies fall through to the HTTP status fallback.
  }
  return null;
}

/**
 * Fetches a JSON endpoint without ever treating an HTML SPA fallback as valid
 * API data. All failures are returned as values so one unavailable endpoint
 * cannot reject a dashboard-wide `Promise.all`.
 */
export async function fetchApiJson<T>(
  url: string,
  options: ApiRequestOptions = {},
): Promise<ApiResult<T>> {
  const { fetcher = fetch, init } = options;
  const signal = options.signal ?? init?.signal;
  const headers = new Headers(init?.headers);
  if (!headers.has("Accept")) {
    headers.set("Accept", "application/json");
  }

  let response: Response;
  try {
    response = await fetcher(url, { ...init, headers, signal });
  } catch (error) {
    if (isAbortError(error) || signal?.aborted) {
      return apiFailure("aborted", "Request was cancelled");
    }
    return apiFailure(
      "network",
      error instanceof Error ? error.message : "Network request failed",
    );
  }

  let body: string;
  try {
    body = await response.text();
  } catch (error) {
    if (isAbortError(error) || signal?.aborted) {
      return apiFailure("aborted", "Request was cancelled");
    }
    return apiFailure(
      "network",
      error instanceof Error ? error.message : "Failed to read API response",
    );
  }

  if (!response.ok) {
    return apiFailure(
      "http",
      extractErrorMessage(body) ?? `HTTP ${response.status}`,
      response.status,
    );
  }

  if (looksLikeHtml(body)) {
    return apiFailure(
      "unexpected-html",
      "Endpoint returned an HTML page instead of JSON (SPA fallback)",
      response.status,
    );
  }

  const contentType = response.headers.get("content-type");
  const trimmed = body.trim();
  const looksJson =
    isJsonContentType(contentType) ||
    trimmed.startsWith("{") ||
    trimmed.startsWith("[") ||
    trimmed.startsWith('"');

  if (!looksJson) {
    return apiFailure(
      "invalid-json",
      `Expected JSON but received ${contentType ?? "an unknown content type"}`,
      response.status,
    );
  }

  try {
    return { ok: true, data: JSON.parse(body) as T };
  } catch {
    return apiFailure("invalid-json", "Response body is not valid JSON", response.status);
  }
}

export async function readResponseJson<T>(response: Response): Promise<T | null> {
  try {
    return (await response.json()) as T;
  } catch {
    return null;
  }
}
