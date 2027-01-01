import { useEffect, useRef, useState } from "react";
import { authJsonInit } from "../api/auth";
import { fetchApiJson } from "../api/client";
import type { AuditLogEntry } from "../types";

const endpoint = "/api/admin/pp-jobs";
type Job = {
  id: string;
  actor_id: number;
  started_at: number;
  phase: "running" | "cancelling" | "finalizing" | "completed" | "cancelled" | "failed";
  cancellable: boolean;
  current_map: number | null;
  processed: number;
  maps_scanned: number;
  maps_updated: number;
  scores_updated: number;
  maps_failed: number;
  maps_skipped_missing_file: number;
  maps_skipped_status_changed: number;
  audit_failed: boolean;
};
type Snapshot = {
  job: Job | null;
  mismatch_count?: number;
  mismatch?: number[];
  failed_count: number;
  missing_count: number;
  failed: number[];
  missing: number[];
};
type Action = "all" | "missing" | "failed" | "cancel";

function active(job?: Job | null) {
  return !!job && ["running", "cancelling", "finalizing"].includes(job.phase);
}

function useJob(token: string, pending: boolean, revision: number) {
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [loadedRevision, setLoadedRevision] = useState(-1);
  const [error, setError] = useState("");
  useEffect(() => {
    if (pending) return;
    const controller = new AbortController();
    let timer: number;
    let disposed = false;
    async function poll() {
      const timeout = window.setTimeout(() => controller.abort(), 10000);
      const result = await fetchApiJson<Snapshot>(endpoint, {
        init: authJsonInit(token, "GET"),
        signal: controller.signal,
      });
      window.clearTimeout(timeout);
      if (disposed) return;
      if (controller.signal.aborted) { setError("Status check interrupted. Refresh to retry."); return; }
      const data = result.ok ? result.data : undefined;
      if (data && typeof data === "object" && "job" in data) {
        setSnapshot(data);
        setLoadedRevision(revision);
        setError("");
      } else {
        setError(result.ok ? "Invalid job status." : result.error.message);
        if (!result.ok && [401, 403].includes(result.error.status ?? 0)) setSnapshot(undefined);
      }
      timer = window.setTimeout(poll, active(data?.job) ? 1500 : 15000);
    }
    void poll();
    return () => { disposed = true; controller.abort(); window.clearTimeout(timer); };
  }, [token, pending, revision]);
  return { snapshot, error, syncing: loadedRevision !== revision };
}

function History({ token, revision }: { token: string; revision: string }) {
  const [rows, setRows] = useState<AuditLogEntry[]>([]);
  const [error, setError] = useState("");
  useEffect(() => {
    const controller = new AbortController();
    void fetchApiJson<AuditLogEntry[]>(endpoint + "/history", {
      init: authJsonInit(token, "GET"), signal: controller.signal,
    }).then(result => {
      if (controller.signal.aborted) return;
      setRows(result.ok ? result.data : []);
      setError(result.ok ? "" : result.error.message);
    });
    return () => controller.abort();
  }, [token, revision]);
  return (
    <details className="pp-history">
      <summary>Run history · last 10</summary>
      {error ? <p role="alert">{error}</p> : !rows.length && <p>No recorded runs yet.</p>}
      {rows.map(row => {
        const fields = Object.fromEntries(row.details.split(" ").map(part => part.split("=")));
        return (
          <div key={row.id}>
            <strong>{row.actor_username} · {fields.scope ?? "all"} · {fields.status ?? "completed"}</strong>
            <small>{row.created_at} UTC</small>
            <span>{fields.processed ?? fields.maps_scanned} / {fields.maps_scanned} maps · {fields.scores_updated} scores updated · {fields.missing} missing · {fields.failed} failed</span>
          </div>
        );
      })}
    </details>
  );
}

export function PpDashboard({ token, onFinished }: { token: string; onFinished: () => void }) {
  const [pending, setPending] = useState(false);
  const [revision, setRevision] = useState(0);
  const [message, setMessage] = useState("");
  const [fetchMissing, setFetchMissing] = useState(false);
  const { snapshot, error, syncing } = useJob(token, pending, revision);
  const job = snapshot?.job;
  const running = active(job);
  const observed = useRef<string | null>(null);
  useEffect(() => {
    if (!job) return;
    if (running) observed.current = job.id;
    else if (observed.current === job.id) {
      observed.current = null;
      onFinished();
    }
  }, [job, running, onFinished]);

  const disabled = pending || syncing || !snapshot || !!error;
  async function submit(action: Action) {
    if (disabled || (action !== "all" && !job)) return;
    const cancel = action === "cancel";
    const question = cancel ? "Stop after the current beatmap? Completed updates will be kept."
      : action === "all" ? "Recalculate eligible scores on all ranked and approved beatmaps?"
      : `Retry only the ${action} beatmaps?`;
    if (!window.confirm(question + (!cancel && fetchMissing ? " Missing files may be downloaded from mirrors." : ""))) return;
    setPending(true);
    setMessage("");
    const url = cancel ? endpoint + "/" + job!.id + "/cancel" : endpoint;
    const body = cancel ? undefined : {
      fetch_missing: fetchMissing,
      ...(action === "all" ? {} : { retry: action, job_id: job!.id }),
    };
    const result = await fetchApiJson<{ id: string }>(url, {
      init: authJsonInit(token, "POST", body), signal: AbortSignal.timeout(15000),
    });
    if (result.ok) observed.current = result.data.id;
    else setMessage(result.error.message);
    setRevision(value => value + 1);
    setPending(false);
  }

  const total = job?.maps_scanned ?? 0;
  const percent = total && job ? Math.floor(100 * job.processed / total) : job?.phase === "completed" ? 100 : 0;
  const phase = job?.phase === "completed" && (job.maps_failed || job.maps_skipped_missing_file)
    ? "Completed with issues" : job?.phase;
  return (
    <section className="card pp-panel" aria-labelledby="pp-title">
      <div className="pp-row">
        <h2 id="pp-title">PP recalculation</h2>
        <span className="pp-phase" aria-live="polite">{error ? "Unavailable" : phase ?? (snapshot ? "Idle" : "Loading")}</span>
      </div>
      <p className="muted">Rebuild eligible Vanilla and Relax scores for ranked and approved beatmaps.</p>
      {job?.phase === "completed" && total === 0 && <p>No eligible beatmaps found.</p>}
      {job && <>
        <div className="pp-row">
          <strong>{job.processed} / {total} beatmaps</strong>
          <strong>{percent}%</strong>
        </div>
        <progress aria-label="Beatmaps processed" value={percent} max={100} />
        <small className="muted">Started by #{job.actor_id} · {new Date(job.started_at * 1000).toLocaleString()}
          {job.current_map !== null && ` · Beatmap #${job.current_map}`}</small>
        <dl className="pp-counts">
          <div><dt>Maps updated</dt><dd>{job.maps_updated}</dd></div>
          <div><dt>Scores updated</dt><dd>{job.scores_updated}</dd></div>
          <div><dt>Missing files</dt><dd>{job.maps_skipped_missing_file}</dd></div>
          <div><dt>Failed</dt><dd>{job.maps_failed}</dd></div>
        </dl>
        {job.maps_skipped_status_changed > 0 && <p>Busy or status changed · {job.maps_skipped_status_changed}</p>}
        {job.phase === "failed" && <p role="alert">Run interrupted. Check the server logs before restarting.</p>}
        {job.audit_failed && <p role="alert">The audit entry could not be saved.</p>}
      </>}
      {(error || message) && <p role="alert" className="msg err">{error || message}</p>}
      {!running && snapshot && <>
        <label className="pp-download"><input type="checkbox" checked={fetchMissing}
          onChange={event => setFetchMissing(event.target.checked)} /> Download missing files from mirrors</label>
        {!!snapshot.mismatch_count && <p role="status">
          MD5 mismatch on {snapshot.mismatch_count} map(s) · {snapshot.mismatch?.map(id => "#" + id).join(", ")}.
          Original PP kept. Restore the matching .osu files, then select Retry failed.
        </p>}
        {(["failed", "missing"] as const).map(kind => {
          const count = kind === "failed" ? snapshot.failed_count : snapshot.missing_count;
          return count > 0 && (
            <div key={kind} className="pp-retry">
              <details><summary>{count} {kind} · pending retry</summary>
                <small>{count > 50 && "First 50 IDs · "}{snapshot[kind].map(id => "#" + id).join(", ")}</small>
              </details>
              <button type="button" className="btn" disabled={disabled} onClick={() => submit(kind)}>Retry {kind}</button>
            </div>
          );
        })}
      </>}
      <div className="pp-actions">
        {!running && <button type="button" className="btn primary" disabled={disabled} onClick={() => submit("all")}>Recalculate all</button>}
        {running && job?.cancellable && <button type="button" className="btn" disabled={disabled || job.phase !== "running"} onClick={() => submit("cancel")}>Cancel run</button>}
        <button type="button" className="btn" disabled={pending} onClick={() => { setMessage(""); setRevision(value => value + 1); }}>Refresh status</button>
      </div>
      {snapshot && <History token={token} revision={`${job?.id}-${job?.phase}-${revision}`} />}
    </section>
  );
}
