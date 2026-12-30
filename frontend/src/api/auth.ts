export function authJsonInit(token: string, method: string, body?: unknown): RequestInit {
  return {
    method,
    headers: {
      Authorization: "Bearer " + token,
      ...(body === undefined ? {} : { "Content-Type": "application/json" }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  };
}

// These endpoints have status-specific handling in the session UI.
export function getSession(token: string) {
  return fetch("/api/auth/me", { headers: { Authorization: "Bearer " + token } });
}

export function submitAuth(action: "register" | "login", payload: {
  username: string;
  password: string;
  email?: string;
  country?: string;
  invite_code?: string;
}) {
  return fetch("/api/auth/" + action, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
}

export function endSession(token: string) {
  return fetch("/api/auth/logout", { method: "POST", headers: { Authorization: "Bearer " + token } });
}
