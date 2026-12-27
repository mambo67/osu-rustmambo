import { useI18n } from "../i18n";
import type { ServerStats } from "../types";

interface CommunityPanelProps {
  stats: ServerStats | null;
}

export function CommunityPanel({ stats }: CommunityPanelProps) {
  const { t } = useI18n();
  const announcements = stats?.announcements?.filter((a) => a.trim().length > 0) ?? [];
  const discordUrl = stats?.discord_url?.trim() || null;

  return (
    <section className="card">
      <div className="section-head" style={{ marginBottom: 10 }}>
        <h2 style={{ margin: 0, fontSize: 18 }}>{t("communityRules")}</h2>
        {discordUrl && (
          <a
            className="btn btn-sm primary"
            href={discordUrl}
            target="_blank"
            rel="noopener noreferrer"
          >
            {t("joinDiscord")}
          </a>
        )}
      </div>

      <div className="community-block">
        <div className="community-label">{t("announcements")}</div>
        {announcements.length > 0 ? (
          <ul className="community-list">
            {announcements.map((item, idx) => (
              <li key={idx}>{item}</li>
            ))}
          </ul>
        ) : (
          <ul className="community-list">
            <li>
              <strong>4-Mode Replay Verification Active:</strong> Passed plays in osu!standard,
              Taiko, Catch, and Mania are verified against the cached <code>.osu</code> beatmap via
              replay simulation (<code>simulated_verified</code>).
            </li>
            <li>
              <strong>Fair Ranking Policy:</strong> Unverified plays stay in history. Eligible Relax plays
              earn PP and ranked score on the separate RX leaderboard only.
            </li>
          </ul>
        )}
      </div>

      <div className="community-block" style={{ marginTop: 12 }}>
        <div className="community-label">{t("serverRules")}</div>
        <ul className="community-list">
          <li>No cheated clients, timewarp, relax bots, or replay editing on competitive maps.</li>
          <li>One account per player; shared or automated spam accounts are restricted.</li>
          <li>Respect players in <code>#osu</code> and <code>#announce</code> Bancho channels.</li>
        </ul>
      </div>
    </section>
  );
}
