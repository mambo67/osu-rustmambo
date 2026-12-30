import { useState, useCallback, useRef, type FormEvent, type ComponentProps } from "react";
import type { AuthUser } from "../types";
import type { AuthCard } from "../components/AuthCard";
import { isExpiredSessionStatus } from "../admin";
import { readResponseJson } from "../api/client";
import { getSession, submitAuth, endSession } from "../api/auth";

export function useAuth(refreshView: () => void) {
  const [token, setToken] = useState<string>(() => {
    if (typeof window === "undefined") return "";
    try {
      return window.localStorage.getItem("osu_aio_token") || "";
    } catch {
      return "";
    }
  });
  const [currentUser, setCurrentUser] = useState<AuthUser | null>(null);
  const [authTab, setAuthTab] = useState<"login" | "register">("login");

  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [country, setCountry] = useState("TH");
  const [inviteCode, setInviteCode] = useState("");
  const [showResetForm, setShowResetForm] = useState(false);
  const [resetToken, setResetToken] = useState("");
  const [resetNewPassword, setResetNewPassword] = useState("");
  const [authBusy, setAuthBusy] = useState(false);
  const [statusMsg, setStatusMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const resetAdminRef = useRef<() => void>(() => {});

  const isStaff = currentUser?.role === "owner" || currentUser?.role === "admin";
  const isOwner = currentUser?.role === "owner";

  const clearSession = useCallback((message?: string) => {
    if (typeof window !== "undefined") {
      try {
        window.localStorage.removeItem("osu_aio_token");
      } catch {
        // Ignore storage restrictions
      }
    }
    setToken("");
    setCurrentUser(null);
    resetAdminRef.current();
    if (message) {
      setStatusMsg({ ok: false, text: message });
    }
  }, []);

  const loadMe = useCallback(
    async (activeToken: string) => {
      if (!activeToken) {
        setCurrentUser(null);
        return;
      }
      try {
        const res = await getSession(activeToken);
        if (res.ok) {
          const data = await readResponseJson<{ user: AuthUser }>(res);
          setCurrentUser(data?.user ?? null);
        } else if (isExpiredSessionStatus(res.status) || res.status === 403) {
          clearSession(
            isExpiredSessionStatus(res.status)
              ? "Your session expired. Please log in again."
              : undefined,
          );
        }
      } catch {
        // Keep token on transient network outage
      }
    },
    [clearSession],
  );

  async function handleAuthSubmit(e: FormEvent) {
    e.preventDefault();
    setStatusMsg(null);
    setAuthBusy(true);
    try {
      const payload =
        authTab === "register"
          ? { username, email, password, country, invite_code: inviteCode || undefined }
          : { username, password };

      const res = await submitAuth(authTab, payload);
      const data = await readResponseJson<{
        token?: string;
        user?: AuthUser;
        message?: string;
        error?: string;
      }>(res);
      if (!res.ok) {
        setStatusMsg({
          ok: false,
          text: data?.error || `Authentication failed (HTTP ${res.status})`,
        });
        return;
      }
      if (!data) {
        setStatusMsg({
          ok: false,
          text: "Authentication API returned an invalid response",
        });
        return;
      }

      if (data.token) {
        try {
          window.localStorage.setItem("osu_aio_token", data.token);
        } catch {
          // Ignore storage restrictions
        }
        setToken(data.token);
        setCurrentUser(data.user ?? null);
      }
      setStatusMsg({
        ok: true,
        text: data.message || `Logged in as ${data.user?.username ?? username}`,
      });
      setUsername("");
      setEmail("");
      setPassword("");
      refreshView();
    } catch {
      setStatusMsg({ ok: false, text: "Network error while contacting authentication API" });
    } finally {
      setAuthBusy(false);
    }
  }

  async function handleLogout() {
    if (token) {
      await endSession(token).catch(() => {});
    }
    clearSession();
  }

  const form: Omit<ComponentProps<typeof AuthCard>, "stats"> = {
    authTab, username, email, password, country, inviteCode, showResetForm, resetToken,
    resetNewPassword, authBusy, statusMsg,
    onTabChange(tab) {
      setAuthTab(tab);
      setStatusMsg(null);
    },
    onUsernameChange: setUsername,
    onEmailChange: setEmail,
    onPasswordChange: setPassword,
    onCountryChange: setCountry,
    onInviteCodeChange: setInviteCode,
    onToggleResetForm: () => setShowResetForm(value => !value),
    onResetTokenChange: setResetToken,
    onResetNewPasswordChange: setResetNewPassword,
    onResetSuccess() {
      setResetToken("");
      setResetNewPassword("");
      setShowResetForm(false);
    },
    onStatusMsg: setStatusMsg,
    onSubmit: handleAuthSubmit,
  };

  return {
    token, currentUser, setCurrentUser, clearSession, handleLogout, loadMe,
    isStaff, isOwner, form, resetAdminRef,
  };
}
