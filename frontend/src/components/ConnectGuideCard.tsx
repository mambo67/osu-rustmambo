import { useState } from "react";
import { useI18n } from "../i18n";

interface ConnectGuideCardProps {
  command: string;
  isStaff: boolean;
  isOwner: boolean;
  expandedDefault?: boolean;
}

export function ConnectGuideCard({
  command,
  isStaff,
  isOwner,
  expandedDefault = false,
}: ConnectGuideCardProps) {
  const { t } = useI18n();
  const [copied, setCopied] = useState(false);
  const [showTrouble, setShowTrouble] = useState(expandedDefault);

  async function handleCopy() {
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(command);
      } else {
        const el = document.createElement("textarea");
        el.value = command;
        el.style.position = "fixed";
        el.style.opacity = "0";
        document.body.appendChild(el);
        el.select();
        document.execCommand("copy");
        document.body.removeChild(el);
      }
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      setCopied(false);
    }
  }

  const hostOnly = command.replace(/^osu!\.exe\s+-devserver\s+/, "");
  const healthUrl =
    typeof window !== "undefined"
      ? `${window.location.origin}/api/health`
      : `https://${hostOnly}/api/health`;

  return (
    <section className="card">
      <div className="section-head" style={{ marginBottom: 8 }}>
        <h2 style={{ margin: 0, fontSize: 18 }}>{t("connectTitle")}</h2>
        <span className="verif-badge verif-verified">{t("ready")}</span>
      </div>

      <p className="muted" style={{ marginTop: 0, marginBottom: 10 }}>
        {t("connectIntro")}
      </p>

      <div className="copy-box">
        <code className="copy-cmd">{command}</code>
        <button
          type="button"
          className={`btn btn-sm ${copied ? "btn-copied" : "primary"}`}
          onClick={handleCopy}
        >
          {copied ? t("copied") : t("copy")}
        </button>
      </div>

      <ol className="guide-steps">
        <li>Create or verify your account using the Login / Register card.</li>
        <li>Open a shortcut or terminal for <code>osu!.exe</code> with the flag above.</li>
        <li>Sign in inside osu!stable using your server username and password.</li>
        <li>
          Play ranked beatmaps in osu!standard, Taiko, Catch, or Mania without unranked mods to earn
          verified PP (<code>simulated_verified</code>).
        </li>
      </ol>

      <button
        type="button"
        className="link-btn muted"
        style={{ fontSize: 13, marginTop: 6 }}
        onClick={() => setShowTrouble((v) => !v)}
      >
        {showTrouble ? t("hideTroubleshooting") : t("showTroubleshooting")}
      </button>

      {showTrouble && (
        <ul className="trouble-list">
          <li>
            <strong>Do not include https://</strong> inside <code>-devserver</code> — use only the
            bare hostname (<code>{hostOnly}</code>).
          </li>
          <li>
            <strong>Score submitted as Unranked?</strong> Check the separate RX tab for Relax plays on
            Ranked or Approved osu!standard maps. RX requires cursor verification. Autopilot
            and ScoreV2 do not earn competitive PP or ranked score.
          </li>
          <li>
            <strong>Invalid password in client?</strong> Make sure your password matches what you
            registered on this portal (Bancho uses MD5 auth against your account hash).
          </li>
          <li>
            <strong>Timeouts / DNS failure?</strong> Verify <code>{healthUrl}</code>{" "}
            opens in your browser before launching osu!stable.
          </li>
        </ul>
      )}

      {isStaff && (
        <p className="muted" style={{ marginTop: 12, marginBottom: 0 }}>
          Bancho chat: <code>!help</code>, <code>!sync</code>, <code>!rank ranked</code>
          {isOwner ? (
            <>
              , <code>!setrole &lt;user&gt; &lt;role&gt;</code>
            </>
          ) : null}
        </p>
      )}
    </section>
  );
}
