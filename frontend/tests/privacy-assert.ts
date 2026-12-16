import assert from "node:assert/strict";

export const FORBIDDEN_PUBLIC_KEYS = new Set([
  "email",
  "password",
  "password_hash",
  "salt",
  "token",
  "secret",
  "database_url",
  "session",
  "sessions",
  "session_id",
  "session_token",
  "osu_token",
  "web_token",
]);

export function isForbiddenPublicKey(rawKey: string): boolean {
  const normalized = rawKey
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .trim()
    .toLowerCase();
  if (FORBIDDEN_PUBLIC_KEYS.has(normalized)) {
    return true;
  }
  return (
    normalized.startsWith("session_") ||
    normalized.endsWith("_token") ||
    normalized.endsWith("_secret") ||
    normalized.endsWith("_password") ||
    normalized.endsWith("_salt")
  );
}

export function assertNoForbiddenKeys(value: unknown, path: string): void {
  if (Array.isArray(value)) {
    value.forEach((item, index) => {
      assertNoForbiddenKeys(item, `${path}[${index}]`);
    });
    return;
  }
  if (value !== null && typeof value === "object") {
    for (const [key, nested] of Object.entries(value)) {
      assert.equal(
        isForbiddenPublicKey(key),
        false,
        `public API payload must not expose private key "${key}" at ${path}.${key}`,
      );
      assertNoForbiddenKeys(nested, `${path}.${key}`);
    }
  }
}
