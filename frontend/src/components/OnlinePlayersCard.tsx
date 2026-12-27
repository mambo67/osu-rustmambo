import { useI18n } from "../i18n";
import { CountryChip, RoleBadge } from "./Badges";
import type { OnlinePlayer } from "../types";

interface OnlinePlayersCardProps {
  online: OnlinePlayer[];
  mode: number;
  avatar: (id: number) => string;
  onOpenProfile: (userId: number, selectedMode: number) => void;
}

export function OnlinePlayersCard({
  online,
  mode,
  avatar,
  onOpenProfile,
}: OnlinePlayersCardProps) {
  const { t } = useI18n();
  return (
    <section className="card">
      <div className="section-head" style={{ marginBottom: 10 }}>
        <h2 style={{ margin: 0, fontSize: 18 }}>{t("onlinePlayers")} ({online.length})</h2>
      </div>
      {online.length === 0 ? (
        <div className="empty-state">{t("noOnlinePlayers")}</div>
      ) : (
        <ul className="online-list">
          {online.map((p) => (
            <li key={p.user_id} className="online-item">
              <div className="player-cell">
                <img
                  className="avatar-xs"
                  src={avatar(p.user_id)}
                  alt=""
                  width={22}
                  height={22}
                />
                <CountryChip code={p.country} />
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => onOpenProfile(p.user_id, mode)}
                >
                  <strong>{p.username}</strong>
                </button>
                <RoleBadge role={p.role} />
              </div>
              <span className="muted">{p.info_text || t("idle")}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
