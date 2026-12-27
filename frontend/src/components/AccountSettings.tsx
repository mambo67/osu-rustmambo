import { useState } from "react";
import { changePassword, updateProfile } from "../api";
import { useI18n } from "../i18n";
import type { AuthUser } from "../types";

interface Props {
  token: string;
  initialBio: string;
  initialCountry: string;
  onUpdated: (user: AuthUser) => void;
  onDeleted?: () => void;
}

export function AccountSettings({
  token,
  initialBio,
  initialCountry,
  onUpdated,
  onDeleted,
}: Props) {
  const { t } = useI18n();
  const [bio, setBio] = useState(initialBio);
  const [country, setCountry] = useState(initialCountry);
  const [profileBusy, setProfileBusy] = useState(false);
  const [profileStatus, setProfileStatus] = useState("");
  const [profileError, setProfileError] = useState("");

  const [currentPassword, setCurrentPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [passwordBusy, setPasswordBusy] = useState(false);
  const [passwordStatus, setPasswordStatus] = useState("");
  const [passwordError, setPasswordError] = useState("");
  const [delUser, setDelUser] = useState("");
  const [delPass, setDelPass] = useState("");
  const [delMsg, setDelMsg] = useState("");

  const bioLength = [...bio].length;

  async function saveProfile() {
    setProfileStatus("");
    setProfileError("");
    if (bioLength > 500) {
      setProfileError("Bio must be at most 500 characters.");
      return;
    }
    const code = country.trim().toUpperCase();
    if (!/^[A-Z]{2}$/.test(code) || code === "XX") {
      setProfileError("Country must be a 2-letter code (e.g. TH).");
      return;
    }
    setProfileBusy(true);
    const result = await updateProfile(token, { bio, country: code });
    setProfileBusy(false);
    if (!result.ok) {
      setProfileError(result.error.message);
      return;
    }
    setBio(result.data.user.bio ?? "");
    setCountry(result.data.user.country);
    onUpdated(result.data.user);
    setProfileStatus("Profile saved.");
  }

  async function savePassword() {
    setPasswordStatus("");
    setPasswordError("");
    if (!currentPassword) {
      setPasswordError("Enter your current password.");
      return;
    }
    if (newPassword.length < 8 || newPassword.length > 128) {
      setPasswordError("New password must be between 8 and 128 characters.");
      return;
    }
    if (newPassword !== confirmPassword) {
      setPasswordError("New password and confirmation do not match.");
      return;
    }
    setPasswordBusy(true);
    const result = await changePassword(token, currentPassword, newPassword);
    setPasswordBusy(false);
    if (!result.ok) {
      setPasswordError(result.error.message);
      return;
    }
    setCurrentPassword("");
    setNewPassword("");
    setConfirmPassword("");
    setPasswordStatus("Password changed. Other web sessions were signed out.");
  }

  return (
    <div className="account-settings">
      <h3>{t("account")}</h3>
      <div className="settings-form">
        <label>
          Bio
          <textarea
            aria-label="Bio"
            value={bio}
            rows={4}
            onChange={(e) => setBio(e.target.value)}
            placeholder="Tell other players about yourself…"
          />
        </label>
        <div className="muted" aria-label="Bio character count">
          {bioLength} / 500
        </div>
        <label>
          {t("country")}
          <input
            aria-label="Country"
            value={country}
            maxLength={2}
            onChange={(e) => setCountry(e.target.value.toUpperCase())}
            placeholder="TH"
          />
        </label>
        <div>
          <button type="button" className="btn primary" disabled={profileBusy} onClick={() => void saveProfile()}>
            {t("saveProfile")}
          </button>
          <span className="muted" role="status"> {profileStatus}</span>
          {profileError && (
            <span className="msg err" role="alert"> {profileError}</span>
          )}
        </div>
      </div>
      <div className="settings-form">
        <h4>{t("changePassword")}</h4>
        <label>
          {t("currentPassword")}
          <input
            aria-label="Current Password"
            type="password"
            autoComplete="current-password"
            value={currentPassword}
            onChange={(e) => setCurrentPassword(e.target.value)}
          />
        </label>
        <label>
          {t("newPassword")}
          <input
            aria-label="New Password"
            type="password"
            autoComplete="new-password"
            value={newPassword}
            onChange={(e) => setNewPassword(e.target.value)}
          />
        </label>
        <label>
          {t("confirmNewPassword")}
          <input
            aria-label="Confirm New Password"
            type="password"
            autoComplete="new-password"
            value={confirmPassword}
            onChange={(e) => setConfirmPassword(e.target.value)}
          />
        </label>
        <div>
          <button type="button" className="btn primary" disabled={passwordBusy} onClick={() => void savePassword()}>
            {t("changePassword")}
          </button>
          <span className="muted" role="status"> {passwordStatus}</span>
          {passwordError && (
            <span className="msg err" role="alert"> {passwordError}</span>
          )}
        </div>
      </div>
      <div className="profile-section">
        <h4>{t("exportData")}</h4>
        <button
          type="button"
          className="btn"
          onClick={async () => {
            setDelMsg("");
            try {
              const r = await fetch("/api/users/me/export", {
                headers: { Authorization: `Bearer ${token}` },
              });
              if (!r.ok) {
                setDelMsg("Export failed.");
                return;
              }
              const b = await r.blob();
              const url = URL.createObjectURL(b);
              const a = document.createElement("a");
              a.href = url;
              a.download = "account-export.json";
              a.click();
              window.setTimeout(() => URL.revokeObjectURL(url), 1000);
            } catch {
              setDelMsg("Export failed.");
            }
          }}
        >
          {t("exportData")}
        </button>
        <h4>{t("dangerZone")}</h4>
        <input
          aria-label="Confirm username"
          placeholder={t("typeUsername")}
          value={delUser}
          onChange={(e) => setDelUser(e.target.value)}
        />
        <input
          aria-label="Delete password"
          type="password"
          placeholder={t("password")}
          value={delPass}
          onChange={(e) => setDelPass(e.target.value)}
        />
        <button
          type="button"
          className="btn"
          onClick={async () => {
            try {
              const r = await fetch("/api/users/me", {
                method: "DELETE",
                headers: {
                  "Content-Type": "application/json",
                  Authorization: `Bearer ${token}`,
                },
                body: JSON.stringify({ password: delPass, confirm_username: delUser }),
              });
              if (r.ok) {
                setDelMsg("Account deleted.");
                onDeleted?.();
              } else {
                setDelMsg("Deletion failed.");
              }
            } catch {
              setDelMsg("Deletion failed.");
            }
          }}
        >
          {t("deleteAccount")}
        </button>
        {delMsg && <span role="status">{delMsg}</span>}
      </div>
    </div>
  );
}
