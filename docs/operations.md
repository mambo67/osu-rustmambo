# Security, Operations & Rollback

Back to [README](../README.md). See also [SECURITY.md](../SECURITY.md).

## Security, Backup & Operations

See [SECURITY.md](../SECURITY.md) for reporting vulnerabilities.

### Network, Auth & Role Safety

- `config.example.toml` and `ServerConfig::default()` bind to `127.0.0.1:8080` by default when running behind a local Cloudflare Tunnel / reverse proxy.
- Public user endpoints strip private emails; auth rate limiting (`/api/auth/login`, `/api/auth/register`, `/api/users/me/password`, `/api/auth/reset-password`, Bancho login `POST /`, and `/web/osu-*.php` Bancho auth endpoints) only honors `CF-Connecting-IP` / `X-Forwarded-For` when the TCP peer matches `trusted_proxies` (supports exact IPs and IPv4/IPv6 CIDR ranges; loopback by default). Unexpected `500` responses log details server-side and return a generic `"internal server error"` JSON body.
- Web bearer sessions expire after 24h and are persisted (SHA-256 hashed) in SQLite (`0009_web_sessions.sql`), CORS enforces exact `allowed_origins` (no wildcard subdomains), responses include security headers (`X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy`, `Permissions-Policy`, and `Content-Security-Policy` allowlisting Google Fonts, `assets.ppy.sh`, and `b.ppy.sh`), `require_invite` can restrict registration to admin-issued invite codes, and role edits use `BEGIN IMMEDIATE` atomic transactions (`update_user_role_atomic`) preventing concurrent self-demotion or removing the last Owner.
- In-game Bancho user stats automatically switch between Vanilla and `osu!standard (RX)` when toggling the Relax mod (`ChangeAction`), and `docker-compose.yml` drops all Linux capabilities (`cap_drop: [ALL]`) with `no-new-privileges:true`.

### SQLite WAL Concurrency, Backup & Restore

- Score persistence (`save_score_and_update_stats`) and stat recalculation (`recalculate_all_ranking_stats`) use `BEGIN IMMEDIATE` transactions with a 5-second `busy_timeout` to avoid SQLite WAL read-to-write upgrade deadlocks under concurrent load.
- When the stats schema version changes (or when `--rebuild-stats` is passed), the server rebuilds Standard (`mode = 0`) `total_score` and `playcount` for both Vanilla and RX from all stored attempts (including unverified plays, with RX attempts counted toward RX only) without editing scores or granting eligibility to historical attempts; other modes keep their existing counters.
- These Linux scripts use Python 3 and the default paths under the project root. Keep `scripts/snapshot.py` beside both shell scripts. Use the same filesystem for `data/`, staging and `rollback/`. The backup job can run online. **Stop the target server before restore or rollback** and keep it stopped until verification is complete. The script lock only coordinates these maintenance scripts.
- `./scripts/backup.sh` uses the SQLite backup API on `data/osu_aio.db`, checks database integrity and required tables, then includes `config.toml` if present, replay, avatar, and banner archives (excluding `*.tmp`), a format marker and `SHA256SUMS`. It publishes the completed snapshot under `backups/YYYYMMDD-HHMMSS` (UTC, override with `BACKUP_DIR`). Files are private. The database and media are copied in sequence, so pause uploads if an exact cross-file cutoff is required.
- After a successful backup, retention removes only marked snapshot directories older than 14 days. Legacy, unmarked backups require manual retention. Checkpoint directories are independent of this policy.
- `./scripts/restore.sh <snapshot_dir> [target_root]` verifies checksums, validates a staged database and unpacks all included archives before changing any target files. Each included media directory replaces its counterpart, even when empty. Legacy backups with no marker or manifest are accepted with a warning. Omitted legacy media and missing configuration are preserved. Other data such as beatmap caches is left alone.
- On a file swap error the script reverses completed moves. On success it prints a private checkpoint under `<target_root>/rollback/` containing the previous files, including SQLite sidecars. Run `./scripts/restore.sh --rollback <checkpoint_dir>` to reverse that restore. The checkpoint is consumed and the displaced files are saved in a new checkpoint. Keep adequate disk space and remove obsolete checkpoints manually after verification. The set of renames is not atomic across a power loss or a forced process kill.
- `python3 -B scripts/test-snapshot.py` exercises the scripts on disposable fixtures.

### RX migration and rollback safety

The original pre-RX executable cannot open a database upgraded past migration 0002.
The compatibility builder embeds all current migrations into older code. That
preserves data, but the old code does not enforce account restrictions.

#### Moderation preflight

Use the reviewed checkout and Python 3.11+ on Linux. Supply the actual SQLite
database and executable. Read-only inspection never executes the target.

```bash
python3 -B scripts/rollback-preflight.py "$database" "$target_binary"
python3 -B scripts/rollback-preflight.py "$database" "$target_binary" --rehearse
```

The gate reads committed WAL data in one transaction. It verifies integrity,
foreign keys, the SQLx ledger and checksums, and the schema for the reviewed
Vanilla (0002), v0.3.1 (0006) and current (0007) snapshots. The rehearsal first
checks the staged executable and the source snapshot. Only on success does it
run `--migrate-only` on a disposable copy of that snapshot. It checks the
resulting schema, restricted account IDs and full audit log for changes. No installed binary is switched. No service is started.

| Exit | Meaning |
| --- | --- |
| 0 | Allowed for this exact artifact and snapshot. With `--rehearse`, the isolated migration also passed. |
| 1 | Database, migration, integrity or rehearsal error. Stop and investigate. |
| 2 | Blocked. The executable is unverified or cannot enforce existing restrictions. |

The trust anchor is the SHA256 allowlist in `scripts/rollback-preflight.py`.
Keep the checkout and migration files under trusted change control. The two
reviewed artifacts share the base commit `7cfffb6` and report version 0.3.1.

| Reviewed artifact | SHA256 | Enforces restrictions |
| --- | --- | --- |
| 7A.1 sandbox Release | `a42d030336cb43277f66a689dcecd4232b31ca2a218df34655272688a2bdeab6` | Yes |
| v0.3.1-compat Release | `9564ca8ae538c0ce49f7069a31d1d0a0e3cc51cd1334c4368555c89eb0a87e9d` | No |

An unknown digest blocks even with zero restricted users. A rebuild can produce
a new digest. Before reviewing a new pin, establish its build provenance, check
the embedded migration checksums on a fresh database, and verify moderation
behavior with normal and restricted accounts in isolation. Review the digest
and capability together. Never import these claims from a caller-supplied
manifest. The reviewed sandbox build is not an approval to deploy.

#### Recovery procedure

1. Stop writers before the final check. Keep them stopped while verifying the
   exact database and executable. Save and verify a fresh WAL-safe backup.
2. Run preflight and the rehearsal above. Any change to the database or binary
   invalidates the result. Repeat the check before any separately authorized
   switch. A successful check cannot protect a later, independent file swap.
3. On a block, keep the service offline or use a verified build that enforces
   restrictions. Preserve restriction flags, audit history and the migration
   ledger. Never clear them to pass the gate.
4. If recovery requires a restore, preserve the current state first. Restore
   a verified snapshot into an isolated directory using the backup procedure
   above. Check restrictions, audit records, scores and match history. An old
   snapshot may omit newer plays and moderation decisions. Reconcile those
   changes before reopening access.
5. Before re-upgrade, back up again, rehearse the reviewed candidate on a
   copy, verify migration history and enforcement, and test restart and reads
   in isolation. Reopen access only after verification and separate approval.

Run the behavioral suite with both reviewed artifacts. Without the two paths
only the portable checks run. The technical compatibility harness
`scripts/test-rx-rollback.py` is a separate synthetic-data test. It deliberately
exercises older behavior and does not authorize a rollback.

```bash
python3 -B scripts/test-rollback-preflight.py --candidate "$candidate" --fallback "$fallback"
```

#### Release rollback matrix (sandbox only)

Run Python 3.11+ and GNU `readelf` in the development checkout. Use the original
Vanilla and v0.3.1 releases for the two starting schemas. Both compatibility
builds must embed all seven migrations. The candidate must match the workspace
version and Git HEAD. The harness checks each SHA256 against the reviewed
Release artifacts in `scripts/test-rx-rollback.py` before running any probe.
Rebuilding or changing the candidate commit requires review of the new
artifact and its provenance. Never copy pins from an unverified input.
The separate moderation allowlist remains authoritative for operational use.

```bash
python3 -B scripts/test-rollback-harness.py
python3 -B scripts/test-rx-rollback.py --matrix \
  "$vanilla" "$stable" "$candidate" "$stable_compat" "$vanilla_compat"
# Single route
python3 -B scripts/test-rx-rollback.py "$vanilla" "$candidate" "$stable_compat"
```

| Initial database | Fallback after candidate upgrade | Recovery |
| --- | --- | --- |
| Vanilla 0002 | v0.3.1-compat | Candidate twice |
| Vanilla 0002 | Vanilla-compat | Candidate twice |
| v0.3.1 0006 | v0.3.1-compat | Candidate twice |

Each route uses fresh temporary files and loopback ports. It checks the
moderation gate separately, then exercises the fallback on synthetic restricted
data. Registration is a real HTTP write. The additional RX score is a SQL
fixture. Recovery explicitly runs `--rebuild-stats` and checks the player ID,
username, scores, community data, migration checksums and SQLite integrity
after restarts. Vanilla-compat can terminate by SIGTERM (reported as
`LEGACY_SIGNAL_TERMINATION`). The candidate and v0.3.1-compat must exit cleanly.
Never run the original Vanilla `--version` probe in a live server directory
because it opens and migrates SQLite before reading the flag.

### Healthcheck, Build Tracking & Testing

- Use `./scripts/healthcheck.sh`, `--version`, or `GET /api/health` to verify the embedded Git commit SHA (`OSU_GIT_COMMIT`).
- Run `cargo test` for the full E2E (`Login → Play → Submit → Replay Validation → RX Leaderboard → Replay Download`) and concurrent stress suite.
- Run `npm test` and `npm run test:integration` inside `frontend/` (recursive privacy key checks, profile/RX ruleset switching, and API contract tests).
- Seed beatmap metadata (never `.osu` files) from a Bancho mirror with `./scripts/seed-beatmaps.py` so the Beatmaps browser has content before players sync maps in game; existing rows and admin status overrides are preserved (`INSERT OR IGNORE`). Preview first with `./scripts/seed-beatmaps.py --dry-run --pages 1`, then run e.g. `./scripts/seed-beatmaps.py --statuses ranked,loved --pages 20` against `data/osu_aio.db`.

### systemd (optional)

`deploy/osu-rustmambo.service` and `deploy/cloudflared-osu-rustmambo.service` are generic templates. Install the release package at `/opt/osu-rustmambo`, replace `YOUR_USER` (and the token path if needed), and store the tunnel token in a file with mode `600`. Then install and enable them:

```bash
sudo install -m 644 deploy/osu-rustmambo.service deploy/cloudflared-osu-rustmambo.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now osu-rustmambo.service cloudflared-osu-rustmambo.service
sudo systemd-analyze verify /etc/systemd/system/osu-rustmambo.service /etc/systemd/system/cloudflared-osu-rustmambo.service
```

The server unit keeps `WorkingDirectory` writable for SQLite WAL/SHM files and logs to journald (`journalctl -u osu-rustmambo.service`). The tunnel unit uses `--token-file`, never `--token`, and starts after the server unit.


## Moderation: Restrict & Audit Log

Admins/Owners can restrict a player from the staff panel (`PATCH /api/admin/users/{id}/restrict`; BanchoBot, yourself and Owners cannot be restricted). Restricted players are hidden from leaderboards, global/country rank, beatmap standings, recent activity, player search and clan PP totals; their public profile returns `404` (the account owner and Admin/Owner can still view it, with a `restricted` flag). In game they cannot use public chat or create/join multiplayer rooms (PM to BanchoBot still works), and their scores never trigger the Discord score feed. Role changes, restrict/unrestrict and beatmap status changes are recorded in an **Admin Audit Log** (`GET /api/admin/audit`, Admin/Owner only) shown in the staff panel.

## Docker

```bash
docker compose up -d                 # builds the image, serves on 127.0.0.1:8080
OSU_BIND=0.0.0.0 OSU_PORT=8080 OSU_DOMAIN=example.com docker compose up -d
```

Inside the container the server binds `0.0.0.0` via `OSU_HOST` (native installs keep the `127.0.0.1` default; `OSU_PORT`/`OSU_DOMAIN`/`OSU_DATA_DIR` also override `config.toml`). Compose publishes only on host localhost by default and stores the database, replays, avatars and banners in the named `osu-data` volume (non-root ownership, persists across restarts). The multi-stage `Dockerfile` builds the frontend (Node 22) and the Rust binary, then runs it as a non-root user with a `/api/health` healthcheck. Release tags also publish `ghcr.io/<owner>/osu-rustmambo:<tag>` (plus `:latest` for non-prereleases) from CI, built from the same verified commit as the release.

## Rollback / Fallback Binaries

Follow [the moderation preflight](#moderation-preflight) for every target. Building a fallback grants no automatic approval.

`scripts/build-rx-fallback.sh <output> [--debug] [--base current|vanilla]` builds a schema-compatible fallback from an older commit embedding **all** current migrations byte-for-byte (ledger checksums verified before export). `--base current` (pinned v0.3.1 commit, never HEAD) is the primary rollback path; `--base vanilla` is the legacy pre-RX path. Data (RX, friends, medals, clans, rank history, restricted flags, audit logs, match history) is preserved across fallback and re-upgrade, but fallback code predates restrict enforcement — restricted accounts regain public features while it runs, so it is **not** a moderation-safe fallback.
