import { useState } from "react";
import { changePassword, updateProfile } from "../api";
import type { AuthUser } from "../types";

interface Props {
  token: string;
  initialBio: string;
  initialCountry: string;
  onUpdated: (user: AuthUser) => void;
}

export function AccountSettings({ token, initialBio, initialCountry, onUpdated }: Props) {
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
    if (newPassword.length < 6 || newPassword.length > 128) {
      setPasswordError("New password must be between 6 and 128 characters.");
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
      <h3>Account Settings</h3>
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
          Country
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
            Save Profile
          </button>
          <span className="muted" role="status"> {profileStatus}</span>
          {profileError && (
            <span className="msg err" role="alert"> {profileError}</span>
          )}
        </div>
      </div>
      <div className="settings-form">
        <h4>Change Password</h4>
        <label>
          Current Password
          <input
            aria-label="Current Password"
            type="password"
            autoComplete="current-password"
            value={currentPassword}
            onChange={(e) => setCurrentPassword(e.target.value)}
          />
        </label>
        <label>
          New Password
          <input
            aria-label="New Password"
            type="password"
            autoComplete="new-password"
            value={newPassword}
            onChange={(e) => setNewPassword(e.target.value)}
          />
        </label>
        <label>
          Confirm New Password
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
            Change Password
          </button>
          <span className="muted" role="status"> {passwordStatus}</span>
          {passwordError && (
            <span className="msg err" role="alert"> {passwordError}</span>
          )}
        </div>
      </div>
    </div>
  );
}
