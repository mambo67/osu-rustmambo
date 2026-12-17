import { useCallback, useEffect, useState } from "react";
import { fetchMultiplayerRooms } from "../api";
import type { MultiplayerRoom } from "../types";
import { formatMods } from "../utils";
import { CountryChip } from "./Badges";

const MODE_LABELS = ["osu!standard", "osu!taiko", "osu!catch", "osu!mania"];
const WIN_LABELS = ["Score", "Accuracy", "Combo", "Score V2"];
const TEAM_LABELS = ["Head to Head", "Tag Co-op", "Team Vs", "Tag Team Vs"];
const STATUS_LABELS: Record<number, string> = {
  1: "Open",
  2: "Locked",
  4: "Not Ready",
  8: "Ready",
  16: "No Map",
  32: "Playing",
  64: "Complete",
  128: "Quit",
};

interface MultiplayerViewProps {
  refreshRevision: number;
  onOpenPlayer: (userId: number) => void;
  onOpenMap: (md5: string, mode: number, rx: boolean) => void;
}

export function MultiplayerView({
  refreshRevision,
  onOpenPlayer,
  onOpenMap,
}: MultiplayerViewProps) {
  const [rooms, setRooms] = useState<MultiplayerRoom[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);

  const load = useCallback(async () => {
    const result = await fetchMultiplayerRooms();
    if (result.ok) {
      setRooms(result.data);
      setError(null);
    } else {
      setError(result.error.message);
    }
    setLoaded(true);
  }, []);

  useEffect(() => {
    void load();
    const id = window.setInterval(() => {
      if (document.visibilityState === "visible") void load();
    }, 10_000);
    return () => window.clearInterval(id);
  }, [load, refreshRevision]);

  return (
    <section className="card multiplayer-view">
      <div className="section-head" style={{ marginBottom: 12 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18 }}>Multiplayer</h2>
          <div className="muted">Live rooms from the in-game lobby</div>
        </div>
        <span className="muted">{rooms.length} room(s)</span>
      </div>

      {error && (
        <div className="msg err" role="alert">
          {error}
        </div>
      )}

      {loaded && rooms.length === 0 ? (
        <div className="empty-state">
          No multiplayer rooms are open right now. Open osu!stable, go to
          Play &rarr; Multiplayer, and create a room — it will show up here
          live.
        </div>
      ) : (
        <div className="mp-room-list">
          {rooms.map((room) => (
            <article key={room.id} className="mp-room">
              <div className="mp-room-head">
                <h3 className="mp-room-name">
                  {room.has_password && (
                    <span className="mp-lock" title="Password protected" aria-label="Password protected">
                      🔒
                    </span>
                  )}{" "}
                  {room.name}
                </h3>
                <span
                  className={`presence-pill ${room.in_progress ? "online" : "offline"}`}
                >
                  {room.in_progress ? "In Progress" : "In Lobby"}
                </span>
              </div>
              <div className="muted mp-room-meta">
                {room.beatmap_md5 ? (
                  <button
                    type="button"
                    className="link-btn"
                    onClick={() => onOpenMap(room.beatmap_md5, room.mode, false)}
                  >
                    {room.beatmap_name || "Unknown beatmap"}
                  </button>
                ) : (
                  <span>{room.beatmap_name || "No beatmap selected"}</span>
                )}
                {" • "}
                {MODE_LABELS[room.mode] ?? `Mode ${room.mode}`}
                {" • "}
                {formatMods(room.mods)}
                {room.freemods ? " (Freemods)" : ""}
                {" • Win: "}
                {WIN_LABELS[room.win_condition] ?? room.win_condition}
                {" • "}
                {TEAM_LABELS[room.team_type] ?? room.team_type}
              </div>
              <div className="muted mp-room-meta">
                Host:{" "}
                {room.host_username ? (
                  <button
                    type="button"
                    className="link-btn"
                    onClick={() => onOpenPlayer(room.host_id)}
                  >
                    <strong>{room.host_username}</strong>
                  </button>
                ) : (
                  "unknown"
                )}
                {" • "}
                {room.player_count}/16 players
                {" • "}
                {room.open_slots} open slot(s)
              </div>
              <ul className="mp-slot-list">
                {room.slots
                  .filter((slot) => slot.user_id !== null)
                  .map((slot) => (
                    <li key={slot.slot} className="mp-slot">
                      <span className="muted">#{slot.slot + 1}</span>
                      {slot.country && <CountryChip code={slot.country} />}
                      {slot.team === 1 && <span className="mp-team mp-team-blue">Blue</span>}
                      {slot.team === 2 && <span className="mp-team mp-team-red">Red</span>}
                      <button
                        type="button"
                        className="link-btn"
                        onClick={() => slot.user_id && onOpenPlayer(slot.user_id)}
                      >
                        <strong>{slot.username ?? `User ${slot.user_id}`}</strong>
                      </button>
                      <span className="muted">
                        {STATUS_LABELS[slot.status] ?? slot.status}
                        {room.freemods && slot.mods ? ` • ${formatMods(slot.mods)}` : ""}
                      </span>
                    </li>
                  ))}
              </ul>
            </article>
          ))}
        </div>
      )}
    </section>
  );
}
