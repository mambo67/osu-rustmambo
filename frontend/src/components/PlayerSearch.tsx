import { useEffect, useState } from "react";
import { searchPlayers } from "../api";
import { useI18n } from "../i18n";
import type { PlayerMatch } from "../types";
import { CountryChip, RoleBadge } from "./Badges";

interface Props {
  onSelect: (id: number) => void;
  avatar: (id: number) => string;
}

export function PlayerSearch({ onSelect, avatar }: Props) {
  const { t } = useI18n();
  const [text, setText] = useState("");
  const [open, setOpen] = useState(false);
  const [players, setPlayers] = useState<PlayerMatch[]>([]);
  const [message, setMessage] = useState("");
  const query = open ? text.trim() : "";

  useEffect(() => {
    if (!query) return;
    const controller = new AbortController();
    const timer = window.setTimeout(async () => {
      const result = await searchPlayers(query, { signal: controller.signal });
      if (controller.signal.aborted) return;
      setPlayers(result.ok ? result.data : []);
      setMessage(!result.ok ? result.error.message : result.data.length ? "" : t("noPlayersFound"));
    }, 250);
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [query]);

  function select(id: number) {
    setText("");
    setOpen(false);
    onSelect(id);
  }

  return (
    <div className="player-search" role="search"
      onBlur={e => { if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false); }}
      onKeyDown={e => { if (e.key === "Escape") setOpen(false); }}>
      <input type="search" autoComplete="off" aria-label="Search players" placeholder={t("searchPlayersPlaceholder")}
        value={text} onFocus={() => setOpen(true)}
        onKeyDown={e => { if (e.key === "Enter" && query && players.length) select(players[0].id); }}
        onChange={e => {
          if (e.target.value.trim() !== query) {
            setPlayers([]);
            setMessage(t("searchingPlayers"));
          }
          setText(e.target.value);
          setOpen(true);
        }} />
      {query && <div className="player-results">
        {message && <div className="muted" role="status">{message}</div>}
        {players.map(p => (
          <button key={p.id} type="button" onMouseDown={e => e.preventDefault()} onClick={() => select(p.id)}>
            <img className="avatar-xs" src={avatar(p.id)} alt="" />
            <span><strong>{p.username}</strong> <RoleBadge role={p.role} /><br />
              <CountryChip code={p.country} /> <span className="muted">
                {p.global_rank == null ? t("unranked") : "#" + p.global_rank} · {p.pp.toFixed(2)}pp
              </span>
            </span>
          </button>
        ))}
      </div>}
    </div>
  );
}
