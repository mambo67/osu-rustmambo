export type ApiFailureKind =
  | "aborted"
  | "timeout"
  | "network"
  | "http"
  | "invalid-json"
  | "unexpected-html";

export interface ApiFailure {
  kind: ApiFailureKind;
  status?: number;
  message: string;
}

export type ApiResult<T> = { ok: true; data: T } | { ok: false; error: ApiFailure };

export class ApiRequestError extends Error {
  readonly failure: ApiFailure;

  constructor(failure: ApiFailure) {
    super(failure.message);
    this.name = "ApiRequestError";
    this.failure = failure;
  }
}

export function isAbortError(error: unknown): boolean {
  return (
    (error instanceof Error && error.name === "AbortError") ||
    (typeof DOMException !== "undefined" &&
      error instanceof DOMException &&
      error.name === "AbortError")
  );
}

export function apiFailure(
  kind: ApiFailureKind,
  message: string,
  status?: number,
): ApiResult<never> {
  return { ok: false, error: { kind, message, status } };
}

export function describeApiFailure(failure: ApiFailure): string {
  switch (failure.kind) {
    case "http":
      return failure.status === 404
        ? "endpoint not available on this server (404)"
        : failure.message;
    case "unexpected-html":
      return "endpoint returned HTML instead of JSON (likely SPA fallback)";
    case "invalid-json":
      return "endpoint returned an invalid JSON response";
    case "timeout":
      return "request timed out";
    case "network":
      return "network error";
    case "aborted":
      return "request was cancelled";
  }
}
