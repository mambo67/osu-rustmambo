import { useEffect, useState } from "react";
import { fetchFriends } from "../api";
import type { FriendEntry } from "../types";
import { CountryChip, RoleBadge } from "./Badges";

interface Props {
  token: string;
  avatar: (id: number) => string;
  onOpenPlayer: (userId: number) => void;
  refreshRevision?: number;
}

export function FriendsPanel({ token, avatar, onOpenPlayer, refreshRevision = 0 }: Props) {
  const [friends, setFriends] = useState<FriendEntry[] | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let cancelled = false;
    void fetchFriends(token).then((result) => {
      if (cancelled) return;
      if (result.ok) setFriends(result.data);
      else setError(result.error.message);
    });
    return () => {
      cancelled = true;
    };
  }, [token, refreshRevision]);

  return (
    <section className="card friends-panel">
      <div className="section-head" style={{ marginBottom: 10 }}>
        <h2 style={{ margin: 0, fontSize: 18 }}>Friends{friends ? ` (${friends.length})` : ""}</h2>
      </div>
      {error ? (
        <div className="msg err" role="alert">
          Failed to load friends: {error}
        </div>
      ) : !friends ? (
        <p role="status">Loading friends…</p>
      ) : friends.length === 0 ? (
        <div className="empty-state">
          No friends yet. Open a player profile and choose + Add Friend.
        </div>
      ) : (
        <ul className="online-list">
          {friends.map((f) => (
            <li key={f.id} className="online-item">
              <div className="player-cell">
                <img className="avatar-xs" src={avatar(f.id)} alt="" width={22} height={22} />
                <CountryChip code={f.country} />
                <button type="button" className="link-btn" onClick={() => onOpenPlayer(f.id)}>
                  <strong>{f.username}</strong>
                </button>
                <RoleBadge role={f.role} />
                {f.mutual && <span className="mutual-pill">Mutual</span>}
              </div>
              <span className={`presence-pill ${f.online ? "online" : "offline"}`}>
                {f.online ? "Online" : "Offline"}
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
