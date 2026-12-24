import { useState, type FormEvent } from "react";
import { readResponseJson } from "../api";
import type { ServerStats } from "../types";

interface AuthCardProps {
  authTab: "login" | "register";
  username: string;
  email: string;
  password: string;
  country: string;
  inviteCode: string;
  showResetForm: boolean;
  resetToken: string;
  resetNewPassword: string;
  authBusy: boolean;
  statusMsg: { ok: boolean; text: string } | null;
  stats: ServerStats | null;
  onTabChange: (tab: "login" | "register") => void;
  onUsernameChange: (value: string) => void;
  onEmailChange: (value: string) => void;
  onPasswordChange: (value: string) => void;
  onCountryChange: (value: string) => void;
  onInviteCodeChange: (value: string) => void;
  onToggleResetForm: () => void;
  onResetTokenChange: (value: string) => void;
  onResetNewPasswordChange: (value: string) => void;
  onResetSuccess: () => void;
  onStatusMsg: (msg: { ok: boolean; text: string } | null) => void;
  onSubmit: (e: FormEvent) => void;
}

export function AuthCard({
  authTab,
  username,
  email,
  password,
  country,
  inviteCode,
  showResetForm,
  resetToken,
  resetNewPassword,
  authBusy,
  statusMsg,
  stats,
  onTabChange,
  onUsernameChange,
  onEmailChange,
  onPasswordChange,
  onCountryChange,
  onInviteCodeChange,
  onToggleResetForm,
  onResetTokenChange,
  onResetNewPasswordChange,
  onResetSuccess,
  onStatusMsg,
  onSubmit,
}: AuthCardProps) {
  const [resetBusy, setResetBusy] = useState(false);
  return (
    <section className="card">
      <div className="tabs">
        <button
          type="button"
          className={`btn ${authTab === "login" ? "active" : ""}`}
          onClick={() => onTabChange("login")}
        >
          Login
        </button>
        <button
          type="button"
          className={`btn ${authTab === "register" ? "active" : ""}`}
          onClick={() => onTabChange("register")}
        >
          Register
        </button>
      </div>

      <form className="form" onSubmit={onSubmit}>
        <input
          placeholder="Username"
          autoComplete="username"
          value={username}
          onChange={(e) => onUsernameChange(e.target.value)}
          required
        />
        {authTab === "register" && (
          <input
            type="email"
            placeholder="Email"
            autoComplete="email"
            value={email}
            onChange={(e) => onEmailChange(e.target.value)}
            required
          />
        )}
        <input
          type="password"
          placeholder={
            authTab === "register" ? "Password (at least 8 characters)" : "Password"
          }
          minLength={authTab === "register" ? 8 : undefined}
          autoComplete={authTab === "register" ? "new-password" : "current-password"}
          value={password}
          onChange={(e) => onPasswordChange(e.target.value)}
          required
        />
        {authTab === "register" && stats?.require_invite && (
          <input
            placeholder="Invite Code"
            value={inviteCode}
            onChange={(e) => onInviteCodeChange(e.target.value)}
            required
          />
        )}
        {authTab === "register" && (
          <input
            placeholder="Country (e.g. TH)"
            maxLength={2}
            value={country}
            onChange={(e) => onCountryChange(e.target.value.toUpperCase())}
          />
        )}
        <button className="btn primary" type="submit" disabled={authBusy}>
          {authBusy
            ? "Submitting..."
            : authTab === "login"
              ? "Login"
              : "Create Account"}
        </button>
        {statusMsg && (
          <div className={`msg ${statusMsg.ok ? "ok" : "err"}`}>{statusMsg.text}</div>
        )}
      </form>
      {authTab === "login" && (
        <div style={{ marginTop: 10 }}>
          <button type="button" className="btn" onClick={onToggleResetForm}>
            {showResetForm ? "Hide password reset" : "Reset password with token"}
          </button>
          {showResetForm && (
            <form
              className="form"
              style={{ marginTop: 8 }}
              onSubmit={async (e) => {
                e.preventDefault();
                if (resetBusy) return;
                setResetBusy(true);
                try {
                  const res = await fetch("/api/auth/reset-password", {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    body: JSON.stringify({
                      token: resetToken,
                      new_password: resetNewPassword,
                    }),
                  });
                  const data = await readResponseJson<{ error?: string }>(res);
                  if (res.ok) {
                    onResetSuccess();
                    onStatusMsg({ ok: true, text: "Password reset. Please log in." });
                  } else {
                    onStatusMsg({
                      ok: false,
                      text: data?.error ?? "Reset failed.",
                    });
                  }
                } catch {
                  onStatusMsg({
                    ok: false,
                    text: "Network error while resetting password.",
                  });
                } finally {
                  setResetBusy(false);
                }
              }}
            >
              <input
                placeholder="Reset token"
                value={resetToken}
                onChange={(e) => onResetTokenChange(e.target.value)}
                required
              />
              <input
                type="password"
                placeholder="New password (8–128 chars)"
                value={resetNewPassword}
                onChange={(e) => onResetNewPasswordChange(e.target.value)}
                required
              />
              <button className="btn" type="submit" disabled={resetBusy}>
                {resetBusy ? "Resetting..." : "Apply new password"}
              </button>
            </form>
          )}
        </div>
      )}
    </section>
  );
}
