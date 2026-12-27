import { FormEvent, useCallback, useEffect, useState } from "react";
import {
  createClan,
  deleteClan,
  fetchClanDetail,
  fetchClans,
  joinClan,
  leaveClan,
} from "../api";
import { useI18n } from "../i18n";
import type { ClanDetail, ClanSummary } from "../types";
import { formatScoreNumber, formatUtcTimestamp } from "../utils";
import { ClanTag, CountryChip, RoleBadge } from "./Badges";

interface ClansViewProps {
  token: string;
  currentUserId: number | null;
  refreshRevision: number;
  onOpenPlayer: (userId: number) => void;
}

export function ClansView({
  token,
  currentUserId,
  refreshRevision,
  onOpenPlayer,
}: ClansViewProps) {
  const { t } = useI18n();
  const [clans, setClans] = useState<ClanSummary[]>([]);
  const [detail, setDetail] = useState<ClanDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [name, setName] = useState("");
  const [tag, setTag] = useState("");
  const [description, setDescription] = useState("");

  const myClanId =
    detail && currentUserId !== null &&
    detail.members.some((m) => m.user_id === currentUserId)
      ? detail.id
      : null;
  // The list alone cannot tell membership; detail view resolves it. The
  // create form is shown to logged-in users and the API enforces one clan.
  const isOwner = detail !== null && detail.owner_id === currentUserId;

  const load = useCallback(async () => {
    const result = await fetchClans();
    if (result.ok) {
      setClans(result.data);
      setError(null);
    } else {
      setError(result.error.message);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load, refreshRevision]);

  async function openDetail(clanId: number) {
    const result = await fetchClanDetail(clanId);
    if (result.ok) {
      setDetail(result.data);
      setError(null);
    } else {
      setError(result.error.message);
    }
  }

  async function act(action: () => Promise<{ ok: boolean; error?: string }>, done: string) {
    setBusy(true);
    setStatus(null);
    const result = await action();
    setBusy(false);
    if (result.ok) {
      setStatus(done);
      setError(null);
      await load();
      if (detail) await openDetail(detail.id);
    } else {
      setError(result.error ?? "Request failed");
    }
  }

  async function handleCreate(e: FormEvent) {
    e.preventDefault();
    await act(async () => {
      const result = await createClan(token, { name, tag, description });
      if (result.ok) {
        setName("");
        setTag("");
        setDescription("");
        await openDetail(result.data.id);
        return { ok: true };
      }
      return { ok: false, error: result.error.message };
    }, "Clan created!");
  }

  return (
    <section className="card clans-view">
      <div className="section-head" style={{ marginBottom: 12 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18 }}>{t("clans")}</h2>
          <div className="muted">{t("clansSub")}</div>
        </div>
      </div>

      {error && (
        <div className="msg err" role="alert">
          {error}
        </div>
      )}
      {status && (
        <div className="msg ok" role="status">
          {status}
        </div>
      )}

      {detail ? (
        <div className="clan-detail">
          <button type="button" className="btn btn-sm" onClick={() => setDetail(null)}>
            {t("backToClans")}
          </button>
          <h3 className="clan-detail-title">
            <ClanTag tag={detail.tag} /> {detail.name}
          </h3>
          {detail.description && <p className="bio-text">{detail.description}</p>}
          <div className="muted">
            Owner {detail.owner_username} &bull; {detail.member_count} member(s) &bull;{" "}
            {detail.total_pp.toFixed(0)}pp total &bull; Created{" "}
            {formatUtcTimestamp(detail.created_at)}
          </div>
          <div className="clan-actions">
            {token && myClanId === null && (
              <button
                type="button"
                className="btn primary"
                disabled={busy}
                onClick={() =>
                  void act(
                    async () => {
                      const r = await joinClan(token, detail.id);
                      return r.ok ? { ok: true } : { ok: false, error: r.error.message };
                    },
                    "Joined clan!",
                  )
                }
              >
                {t("joinClan")}
              </button>
            )}
            {token && myClanId === detail.id && (
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() =>
                  void act(
                    async () => {
                      const r = await leaveClan(token);
                      return r.ok ? { ok: true } : { ok: false, error: r.error.message };
                    },
                    "Left clan.",
                  )
                }
              >
                {t("leaveClan")}
              </button>
            )}
            {token && isOwner && (
              <button
                type="button"
                className="btn danger"
                disabled={busy}
                onClick={() =>
                  void act(
                    async () => {
                      const r = await deleteClan(token, detail.id);
                      if (r.ok) setDetail(null);
                      return r.ok ? { ok: true } : { ok: false, error: r.error.message };
                    },
                    "Clan disbanded.",
                  )
                }
              >
                {t("disbandClan")}
              </button>
            )}
          </div>
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>{t("player")}</th>
                  <th>{t("clanRole")}</th>
                  <th>PP</th>
                  <th>{t("status")}</th>
                </tr>
              </thead>
              <tbody>
                {detail.members.map((m) => (
                  <tr key={m.user_id}>
                    <td>
                      <div className="player-cell">
                        <CountryChip code={m.country} />
                        <ClanTag tag={detail.tag} />
                        <button
                          type="button"
                          className="link-btn"
                          onClick={() => onOpenPlayer(m.user_id)}
                        >
                          <strong>{m.username}</strong>
                        </button>
                        <RoleBadge role={m.role} />
                      </div>
                    </td>
                    <td>{m.clan_role}</td>
                    <td className="num">{m.pp.toFixed(0)}pp</td>
                    <td>{m.online ? t("online") : t("offline")}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      ) : (
        <>
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>#</th>
                  <th>Clan</th>
                  <th>{t("owner")}</th>
                  <th>{t("members")}</th>
                  <th>{t("totalPp")}</th>
                </tr>
              </thead>
              <tbody>
                {clans.length === 0 ? (
                  <tr>
                    <td colSpan={5}>
                      <div className="empty-state">{t("noClans")}</div>
                    </td>
                  </tr>
                ) : (
                  clans.map((clan, index) => (
                    <tr key={clan.id}>
                      <td>
                        <span className="rank-num">{index + 1}</span>
                      </td>
                      <td>
                        <div className="player-cell">
                          <ClanTag tag={clan.tag} />
                          <button
                            type="button"
                            className="link-btn"
                            onClick={() => void openDetail(clan.id)}
                          >
                            <strong>{clan.name}</strong>
                          </button>
                        </div>
                        {clan.description && <div className="muted">{clan.description}</div>}
                      </td>
                      <td>{clan.owner_username}</td>
                      <td className="num">{formatScoreNumber(clan.member_count)}</td>
                      <td className="num">{clan.total_pp.toFixed(0)}pp</td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>

          {token ? (
            <form className="clan-create-form" onSubmit={handleCreate}>
              <h3>Create a Clan</h3>
              <label>
                <span className="muted">Name (3–24 characters)</span>
                <input
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  minLength={3}
                  maxLength={24}
                  required
                />
              </label>
              <label>
                <span className="muted">Tag (2–6 letters/digits)</span>
                <input
                  value={tag}
                  onChange={(e) => setTag(e.target.value)}
                  minLength={2}
                  maxLength={6}
                  pattern="[A-Za-z0-9]{2,6}"
                  required
                />
              </label>
              <label>
                <span className="muted">Description (optional, max 200)</span>
                <input
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                  maxLength={200}
                />
              </label>
              <button type="submit" className="btn primary" disabled={busy}>
                Create Clan
              </button>
            </form>
          ) : (
            <div className="muted">Log in to create or join a clan.</div>
          )}
        </>
      )}
    </section>
  );
}
