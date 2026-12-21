import { useEffect, useState } from "react";
import { useI18n } from "../i18n";

interface LiveScoreEvent {
  score_id?: number;
  username: string;
  score: number;
  grade: string;
  pp: number;
}

export function LiveScoreFeed() {
  const { t } = useI18n();
  const [events, setEvents] = useState<LiveScoreEvent[]>([]);
  const [state, setState] = useState("connecting");

  useEffect(() => {
    if (typeof EventSource === "undefined") {
      setState("unavailable");
      return;
    }
    const es = new EventSource("/api/scores/stream");
    es.onopen = () => setState("live");
    es.onerror = () => setState("reconnecting");
    es.onmessage = (e) => {
      try {
        const d = JSON.parse(e.data) as LiveScoreEvent;
        setEvents((prev) => [d, ...prev].slice(0, 20));
      } catch {
        // ignore malformed frame
      }
    };
    return () => es.close();
  }, []);

  return (
    <section className="card">
      <h3>
        {t("liveFeed")} ({state})
      </h3>
      {events.length === 0 ? (
        <p className="muted">{t("waitingForScores")}</p>
      ) : (
        events.map((e, i) => (
          <div key={e.score_id ?? i}>
            {e.username} — {e.score} ({e.grade}) {Number(e.pp).toFixed(2)}pp
          </div>
        ))
      )}
    </section>
  );
}
