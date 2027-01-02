# Security, Operations & Rollback

Back to [README](../README.md). See also [SECURITY.md](../SECURITY.md).

## Security, Backup & Operations

See [SECURITY.md](../SECURITY.md) for reporting vulnerabilities.

### Network, Auth & Role Safety

- `config.example.toml` and `ServerConfig::default()` bind to `127.0.0.1:8080` by default when running behind a local Cloudflare Tunnel / reverse proxy.
- Public user endpoints strip private emails; auth rate limiting (`/api/auth/login`, `/api/auth/register`, `/api/users/me/password`, `/api/auth/reset-password`, Bancho login `POST /`, and `/web/osu-*.php` Bancho auth endpoints) only honors `CF-Connecting-IP` / `X-Forwarded-For` when the TCP peer matches `trusted_proxies` (supports exact IPs and IPv4/IPv6 CIDR ranges; loopback by default). Unexpected `500` responses log details server-side and return a generic `"internal server error"` JSON body.
- **TLS required for internet-facing deployments:** The `osu!stable` protocol transmits an MD5 password digest on client authentication requests, making that digest a password-equivalent credential on the wire. Always terminate HTTPS/TLS in front of the server (for example via Cloudflare Tunnel or a TLS reverse proxy) before exposing it outside loopback or a trusted local LAN.
- **Non-Cloudflare reverse proxies (`CF-Connecting-IP` spoofing):** `extract_client_ip` checks `CF-Connecting-IP` before `X-Forwarded-For` whenever the TCP peer is in `trusted_proxies`. If your reverse proxy does **not** sit behind Cloudflare, strip `CF-Connecting-IP` at the proxy so clients cannot spoof their rate-limit IP:

  ```caddyfile
  # Caddy
  reverse_proxy 127.0.0.1:8080 {
      header_up -CF-Connecting-IP
  }
  ```

  ```nginx
  # nginx
  proxy_set_header CF-Connecting-IP "";
  proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
  ```

- **In-memory state & target scale:** Sliding-window rate-limit counters and the bounded 5-minute Bancho/web_osu Argon2 auth cache (max 4,096 entries; bound to the stored password hash and SHA-256 of the submitted MD5, cleared immediately on password change/reset or account deletion) live in memory and reset on server restart. The single-process SQLite WAL design is intended for personal and small community servers (roughly tens to low hundreds of concurrent players).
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
The two original v0.4.5-compat builds have been retired from the development
preflight allowlist. They can disclose restricted replays. The patched build
uses v0.4.5 (`8b9564b`), migration 0010 and `scripts/modern-replay-privacy.patch`.
Archived builds report `3584f82...-compat`. New builds report `8b9564b...-compat`. Verify the
full artifact digest. Operational approval requires a separate review.
The original v0.4.5 executable knows through 0009 only.

The web download of a restricted replay requires Admin or Owner privileges.
osu!stable also allows the authenticated player to fetch their own replay.
The fallback has no JSON replay viewer. It rejects symlinks and mismatched
stored hashes. Legacy files without a recorded hash lack integrity evidence.

The modern fallback preserves existing rank requests, review flags and replay
hashes. It lacks the v0.4.6 review workflows and does not generate the new
review metadata for plays submitted while it runs. Account for this gap when
deciding whether to accept new plays. Reuse the existing database for a binary
rollback. Restoring an older snapshot can discard recent restrictions or bring
back revoked web sessions. Reconcile moderation and session changes before
allowing traffic.

#### Moderation preflight

Use the reviewed checkout and Python 3.11+ on Linux. Supply the actual SQLite
database and executable. Read-only inspection never executes the target.

```bash
python3 -B scripts/rollback-preflight.py "$database" "$target_binary"
python3 -B scripts/rollback-preflight.py "$database" "$target_binary" --rehearse
```

The gate reads committed WAL data in one transaction. It verifies integrity,
foreign keys, the SQLx ledger and checksums, and the schema for the reviewed
Vanilla (0002), v0.3.1 (0006) and 0007 through 0010 snapshots.
Keep `scripts/recovery_schema.py` beside the scripts and use the reviewed SQL
files in `crates/core/migrations`. When adding a migration, review the SQL,
the supported upgrade paths, the combined checksum and the preservation tests
before changing the pins. The rehearsal first
checks the staged executable and the source snapshot. Only on success does it
run `--migrate-only` on a disposable copy of that snapshot. It checks the
resulting schema, restricted account IDs, audit records, invitations, reset tokens,
sessions, rank requests, score flags and replay hashes for changes. No installed binary is switched. No service is started.

| Exit | Meaning |
| --- | --- |
| 0 | Allowed for this exact artifact and snapshot. With `--rehearse`, the isolated migration also passed. |
| 1 | Database, migration, integrity or rehearsal error. Stop and investigate. |
| 2 | Blocked. The executable is unverified, lacks required restrictions or cannot maintain active sessions. |

The trust anchor is the SHA256 allowlist in `scripts/rollback-preflight.py`.
Keep the checkout and migration files under trusted change control. The
reviewed Linux builds include the v0.4.11 through v0.4.14 baselines and
the official v0.4.15 through v0.4.21 binaries. Only those releases support
restricted staff in this policy. Both historical v0.4.5-compat builds and v0.4.10 are revoked.
v0.4.9, v0.4.8, v0.4.6-post-refactor and v0.3.1-compat are historical
test artifacts. The gate rejects both groups even on an empty database or
after an accidental merge back into `TARGETS`. Never authorize a release
based on its version string or its ability to run migrations.

Every approved artifact requires evidence for `replay_privacy`, including
anonymous and authorized downloads for restricted Vanilla and RX scores.
The flag defaults to false. The separate `restricted_staff` flag also defaults
to false. If any restricted account holds Admin or Owner bits (mask 96),
the four baseline builds are blocked. Preserve the account restrictions
and select a reviewed build that enforces them. The rehearsal compares
privileges across all users, even on schemas before migration 0007.

To build an offline recovery bundle from an archived site policy directory
without touching live files or overwriting existing directories, run:

```bash
python3 -B scripts/prepare-recovery.py "$archived_site_dir" "$new_bundle_dir"
python3 -B scripts/test-round-c.py --site "$archived_site_dir"
```

By default the generated `deploy-plan.sh` leaves `CANDIDATE_SHA=""` and `MODERN_SHA=""`
empty so forward deploys and modern rollbacks stay blocked until real release
artifacts are separately reviewed, rehearsed, and pinned.

The archived input is a flat directory containing the reviewed copies of
`deploy-plan.sh`, `rollback-preflight.py` and `recovery_schema.py`. Use a new
output directory outside the archive. Check `SHA256SUMS` inside the bundle.
Only the plan and preflight are included. Preserve the local start script,
off-site wrappers, schema helper and migration files. Review any drift in
those files before using a bundle. Never synchronize the whole checkout.

The plan identifies the running build by SHA256 and checks the process
and health commit before stopping it. Each switch stages the current build
for automatic recovery if the target fails health or leaderboard checks.
Forward-only migrations are disabled for this rehearsal.

#### Linux v0.4.21 recovery rehearsal

Use this reviewed policy checkout with the [v0.4.21 release](https://github.com/mambo67/osu-rustmambo/releases/tag/v0.4.21).
The tag predates review of its executable and still blocks this route. Verify the
archive against the published SHA256SUMS and check its internal manifest before
checking the executable against these pins.

| Role | Embedded commit | Executable SHA-256 |
| --- | --- | --- |
| Candidate v0.4.21 | `14b3472a4490ddab129e87f65423619cadef8cb7` | `b945facda6289c231003f593f69153bd550830c353e5e80026a95b6975502130` |
| Fallback v0.4.20 | `c951c472774633873d95a4acb2f0a14de6522510` | `a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009` |

After the history rewrite, the source tags resolve to
`f9e6ee27ac7dad8d00eed192c0ec8949ba2f68fe` (v0.4.21) and
`51253b8bbeced61bbee5ecc2ded6bb101b05ec39` (v0.4.20).
Use the original embedded commits above for binary probes. Never substitute
a tag SHA in the archived manifest or change the executable checksums.
Run `python3 -B scripts/test-recovery-identity.py` from a full checkout with
tags to verify the reviewed pairs in `scripts/recovery_identity.py`.
The pairs come from the rewrite's `$GIT_DIR/filter-repo/commit-map` with
matching trees verified against the original bundle. New sandbox fallback
builds embed the rewritten source SHA plus `-compat`. Historical inventories
still require the original SHA plus the original suffix. The builder accepts
only the three named bases, their full source SHAs and the two reviewed tags.

Generate the bundle offline from the archived site policy. Rehearse on private
copies using the reviewed v0.4.14 baseline fixture for the initial switch checks.

```bash
python3 -B scripts/prepare-recovery.py --release v0.4.21 "$archived_site_dir" "$new_bundle_dir"
(cd "$new_bundle_dir" && sha256sum -c SHA256SUMS)
python3 -B scripts/test-round-c-switch.py --site "$archived_site_dir" --current "$baseline_414" \
  --candidate "$candidate_421" --stable-420 "$fallback_420"
```

Repeat the switch with each of `--fault denied`, `--fault corrupt` and
`--fault second-health`. Before an approved deployment, require a fresh verified
snapshot, a separately preserved current executable and a verified executable
at `rollback/stable-c951c47`. Keep existing rollback copies. Check service,
health commit, restricted sessions, replay access and leaderboard responses
after each switch. Leave the modern fallback disabled.

#### Linux v0.4.20 recovery rehearsal

Use the reviewed preparation checkout for the gate and generator. Keep both
release archives unchanged. Verify their outer and inner SHA256SUMS before
staging. Use an archived policy directory and disposable data for this exercise.

```bash
python3 -B scripts/prepare-recovery.py --release v0.4.20 "$archived_site_dir" "$new_bundle_dir"
(cd "$new_bundle_dir" && sha256sum -c SHA256SUMS && bash -n deploy-plan.sh)
python3 -B scripts/test-round-c-switch.py --site "$archived_site_dir" \
  --current "$baseline_0414" --candidate "$release_0420" --stable-419 "$release_0419"
python3 -B scripts/test-round-b1-auth.py --candidate "$release_0420" \
  --fallback "$release_0419" --with-backup-restore
```

Repeat the switch test with each of `--fault denied`, `--fault corrupt`
and `--fault second-health`.

| Role | Embedded commit | Executable SHA-256 |
|---|---|---|
| Candidate v0.4.20 | `c951c472774633873d95a4acb2f0a14de6522510` | `a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009` |
| Stable v0.4.19 | `34ae3704d1d094c9df7f25bd4e6e83dfdc879c52` | `74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c` |

The `v0.4.20` plan requires an executable copy of `v0.4.19` at
`rollback/stable-34ae370` before a switch. The `check` and `deploy` routes
accept the reviewed `v0.4.14` baseline or `v0.4.19` as the starting build;
`check-current` and `rollback` only go from `v0.4.20` to `v0.4.19`. Upgrading
from `v0.4.19` requires no database migration and no PP recalculation. After
any rollback to `v0.4.19`, run the read-only `A → B → A` replay flag
diagnostic query below and manually review any flagged original owners
(never auto-delete or auto-dismiss flags).

#### Linux v0.4.19 recovery rehearsal

Use the reviewed preparation checkout for the gate and generator. Keep both
release archives unchanged. Verify their outer and inner SHA256SUMS before
staging. Use an archived policy directory and disposable data for this exercise.

```bash
python3 -B scripts/prepare-recovery.py --release v0.4.19 "$archived_site_dir" "$new_bundle_dir"
(cd "$new_bundle_dir" && sha256sum -c SHA256SUMS && bash -n deploy-plan.sh)
python3 -B scripts/test-round-c-switch.py --site "$archived_site_dir" \
  --current "$baseline_0414" --candidate "$release_0419" --stable-418 "$release_0418"
python3 -B scripts/test-round-b1-auth.py --candidate "$release_0419" \
  --fallback "$release_0418" --with-backup-restore
```

Repeat the switch test with each of `--fault denied`, `--fault corrupt`
and `--fault second-health`.

| Role | Embedded commit | Executable SHA-256 |
|---|---|---|
| Candidate v0.4.19 | `34ae3704d1d094c9df7f25bd4e6e83dfdc879c52` | `74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c` |
| Stable v0.4.18 | `01e85a1b863873c30935ce7277ffd6ee89816312` | `74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1` |

The `v0.4.19` plan requires an executable copy of `v0.4.18` at
`rollback/stable-01e85a1` before a switch. The `check` and `deploy` routes
accept the reviewed `v0.4.14` baseline or `v0.4.18` as the starting build;
`check-current` and `rollback` only go from `v0.4.19` to `v0.4.18`. Upgrading
from `v0.4.18` requires no database migration and no PP recalculation.

#### Linux v0.4.18 recovery rehearsal

Use the reviewed preparation checkout for the gate and generator. Keep both
release archives unchanged. Verify their outer and inner SHA256SUMS before
staging. Use an archived policy directory and disposable data for this exercise.

```bash
python3 -B scripts/prepare-recovery.py --release v0.4.18 "$archived_site_dir" "$new_bundle_dir"
(cd "$new_bundle_dir" && sha256sum -c SHA256SUMS && bash -n deploy-plan.sh)
python3 -B scripts/test-round-c-switch.py --site "$archived_site_dir" \
  --current "$baseline_0414" --candidate "$release_0418" --stable-417 "$release_0417"
python3 -B scripts/test-round-b1-auth.py --candidate "$release_0418" \
  --fallback "$release_0417" --with-backup-restore
```

Repeat the switch test with each of `--fault denied`, `--fault corrupt`
and `--fault second-health`.

| Role | Embedded commit | Executable SHA-256 |
|---|---|---|
| Candidate v0.4.18 | `01e85a1b863873c30935ce7277ffd6ee89816312` | `74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1` |
| Stable v0.4.17 | `3377cf9c571cf00bb66179d60d7b0390e77c7d42` | `d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9` |

The `v0.4.18` plan requires an executable copy of `v0.4.17` at
`rollback/stable-3377cf9` before a switch. The `check` and `deploy` routes
accept the reviewed `v0.4.14` baseline or `v0.4.17` as the starting build;
`check-current` and `rollback` only go from `v0.4.18` to `v0.4.17`. Upgrading
from `v0.4.17` requires no database migration and no PP recalculation.

#### Linux v0.4.17 recovery rehearsal

Use the reviewed preparation checkout for the gate and generator. Keep both
release archives unchanged. Verify their outer and inner SHA256SUMS before
staging. Use an archived policy directory and disposable data for this exercise.

```bash
python3 -B scripts/prepare-recovery.py --release v0.4.17 "$archived_site_dir" "$new_bundle_dir"
(cd "$new_bundle_dir" && sha256sum -c SHA256SUMS && bash -n deploy-plan.sh)
python3 -B scripts/test-round-c-switch.py --site "$archived_site_dir" \
  --current "$baseline_0414" --candidate "$release_0417" --stable-416 "$release_0416"
python3 -B scripts/test-round-b1-auth.py --candidate "$release_0417" \
  --fallback "$release_0416" --with-backup-restore
```

Repeat the switch test with each of `--fault denied`, `--fault corrupt`
and `--fault second-health`.

| Role | Embedded commit | Executable SHA-256 |
|---|---|---|
| Candidate v0.4.17 | `3377cf9c571cf00bb66179d60d7b0390e77c7d42` | `d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9` |
| Stable v0.4.16 | `7587336ae91587564c4ccf6a2a307afbd25daa4d` | `2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9` |

The `v0.4.17` plan requires an executable copy of `v0.4.16` at
`rollback/stable-7587336` before a switch. The `check` and `deploy` routes
accept the reviewed `v0.4.14` baseline or `v0.4.16` as the starting build;
`check-current` and `rollback` only go from `v0.4.17` to `v0.4.16`. After
switching to `v0.4.17` and confirming `/api/health`, recompute existing
Ranked/Approved scores under the Akatsuki PP model with `--recalc-all-pp`
(offline) or Owner-only `POST /api/admin/recalculate-all-pp`.

#### Linux v0.4.16 recovery rehearsal

The original v0.4.16 archive predates approval of its own digest. Use the
reviewed preparation checkout for the gate and generator. Keep both release
archives unchanged. Verify their outer and inner SHA256SUMS before staging.
Use an archived policy directory and disposable data for this exercise.

```bash
python3 -B scripts/prepare-recovery.py --release v0.4.16 "$archived_site_dir" "$new_bundle_dir"
(cd "$new_bundle_dir" && sha256sum -c SHA256SUMS && bash -n deploy-plan.sh)
python3 -B scripts/test-round-c-switch.py --site "$archived_site_dir" \
  --current "$baseline_0414" --candidate "$release_0416" --stable-415 "$release_0415"
python3 -B scripts/test-round-b1-auth.py --candidate "$release_0416" \
  --fallback "$release_0415" --with-backup-restore
```

Repeat the switch test with each of `--fault denied`, `--fault corrupt`
and `--fault second-health`. Each simulates a failed recovery and checks
the emergency copy. No test installs binaries into the original site.

| Role | Embedded commit | Executable SHA-256 |
|---|---|---|
| Candidate v0.4.16 | `7587336ae91587564c4ccf6a2a307afbd25daa4d` | `2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9` |
| Stable v0.4.15 | `3a5186889397531c66db0e506ef34f2fa0310890` | `be6e780f98b68c1ad84dfa3756e69449604bc8b505f3c73a2398fbcbb61aa2bb` |

The release plan requires an executable copy of the stable binary at
`rollback/stable-3a51868` before a switch. The bundle does not include this
binary. Set `NEW_BIN` to the absolute candidate path and use the candidate
row for `EXPECTED_NEW_SHA` and `EXPECTED_NEW_COMMIT`. The `check` and `deploy`
routes accept the reviewed v0.4.14 baseline or v0.4.15 as the starting build.
The `check-current` and `rollback` routes only go from v0.4.16 to v0.4.15.
Modern Compat remains blocked.

On probe failure, automatic recovery uses the exact pre-switch executable.
The gate must therefore allow the running build as well. If it rejects a
v0.4.14 baseline because staff are restricted, stop and preserve restrictions.
Prepare a separately reviewed recovery path before switching. A successful
sandbox run does not authorize installation. Before any approved production
switch, verify the site policy and active process again, check for online
players, and take a fresh WAL-safe backup.

#### Archived Round C routes (default bundle)

| Action | Target |
| --- | --- |
| `check` / `deploy` | Reviewed candidate at `NEW_BIN` with matching `EXPECTED_NEW_SHA` and `EXPECTED_NEW_COMMIT` |
| `check-current` / `rollback` from v0.4.14 baseline | `rollback/stable-8b5b5b4` (v0.4.13) |
| `check-current` / `rollback` from other recognized builds | `rollback/stable-999bb42` (v0.4.14 baseline) |
| `check-modern` / `rollback-modern` | `rollback/modern-compat-b1` |

For the archived Round C fixture set, run the following on a Linux sandbox.

```bash
python3 -B scripts/test-round-c-switch.py --site "$archived_site_dir" \
  --current "$baseline_0414" --previous "$baseline_0413" \
  --candidate "$test_candidate" --modern "$test_modern"
```

The test verifies all four test digests and enables the candidate and Modern
only in a disposable installation. Real release approval requires independent
review of the final commit, version, each digest, restricted staff capability
and the corresponding plan pins. Rehearse with the actual artifacts, regenerate
and verify checksums after review, and take a fresh WAL-safe backup before
any authorized change. If preflight blocks an older build, preserve restrictions
and use a reviewed compatible build.

An unknown digest blocks even with zero restricted users. A rebuild can produce
a new digest. Before reviewing a new pin, establish its build provenance, check
the embedded migration checksums on a fresh database, and verify moderation
behavior with normal and restricted accounts in isolation. Review the digest
and capability together. Never import these claims from a caller-supplied
manifest. The reviewed sandbox build is not an approval to deploy.

The recovery CI job uses a synthetic plan with text files and simulated
processes. It checks bundle generation and failure handling without access
to a site archive. Run `python3 -B scripts/test-round-c.py` and
`python3 -B scripts/test-round-c-faults.py` to repeat those checks. For the
real loopback drill, repeat the switch command above with each of
`--fault denied`, `--fault corrupt` and `--fault second-health`.

#### Emergency recovery after a failed switch

Before stopping the server the plan verifies a separate copy of the running
executable under `.stage.*/emergency/` beside the live binary. The private
directory contains `original`, `commit` and `SHA256SUMS`. Allow space for the
candidate and two copies of the current binary. A successful switch or
verified automatic restore removes the stage. The command still exits with
an error after a failed switch even when the original was restored.

1. If the log reports `RECOVERY REQUIRED`, preserve the entire named stage.
   A failed restore may leave the service stopped or running without verified
   health. Check the service manager, running executable and health before
   retrying. Isolate traffic and stop writers under the approved maintenance
   procedure. Do not assume a particular binary is currently installed.
2. In the reported emergency directory run `sha256sum -c SHA256SUMS`.
   Independently compare the digest of `original` and the contents of
   `commit` to the reviewed release inventory. If any check fails, retain
   the evidence and obtain a separately verified artifact.
3. Preserve the current database and files with a fresh WAL-safe backup.
   Repeat the preflight and isolated migration rehearsal against the current
   database using the verified absolute path to `original`. Resolve a missing
   or denied policy before installing anything. The retained copy grants
   no authority to override a block.
4. After approval, keep the emergency copy intact. Stage a separate verified
   executable on the live filesystem, verify the staged digest, and replace
   the stopped service binary atomically. Use the original service manager.
   Verify process digest, health commit, leaderboards, restricted replay access
   and web sessions before reopening traffic. Preserve the stage until the
   incident is resolved. This directory does not replace a data backup.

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

Supply a reviewed baseline and a historical fallback such as v0.4.9, plus
the retired and patched Modern artifacts. Omitting paths skips
the corresponding artifact checks. The technical compatibility harness
`scripts/test-rx-rollback.py` is a separate synthetic-data test. It deliberately
exercises older behavior and does not authorize a rollback.

```bash
# Modern A.3
python3 -B scripts/test-rollback-preflight.py --candidate "$baseline_0414" --fallback "$live_049" --retired-modern "$retired_modern" --sandbox-modern "$patched_modern_a3" --modern-revision a3

# Modern B.1
python3 -B scripts/test-rollback-preflight.py --candidate "$baseline_0414" --fallback "$live_049" --retired-modern "$retired_modern" --sandbox-modern "$patched_modern_b1" --modern-revision b1
```

#### Modern fallback privacy checks

The `modern-privacy` CI job builds the pinned v0.4.5 source with the privacy
patch. It uses fresh loopback databases and synthetic replays. It requires
Linux, Python 3.11+, Rust stable, Git history with the v0.4.5 tag and the
locked v0.4.5 dependencies in Cargo's cache. The workflow fetches that lockfile's
dependencies before the offline build. To repeat the runtime check locally
with the cache populated, use an isolated Cargo target directory.

```bash
CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  python3 -B scripts/test-round-a2.py --build-modern-privacy
```

This command accepts no external executable. Its digest is informational.
Only the separate pinned matrix accepts prebuilt binaries. Both M03 and M11
retain the shared-payload recovery check and repeat a separate privacy test
after two fallback restarts. Each restart checks 36 HTTP responses for four
unique replays, restricted and public accounts, web and osu!stable access,
expired sessions, exact replay contents, score IDs and cache directives.
The source job runs this privacy test independently of the historical matrix.

For M01–M18, supply all six reviewed binaries named `baseline-v0414`,
`candidate`, `v0413`, `gh-v0414`, `modern-compat` and `instrumented` in
`$bin_dir`. The test inventory in `scripts/test-round-a2.py` pins the exact
hashes. A rebuild requires separate review if its digest differs.
Include `scripts/test-round-a11-crash.py` from Round A.1.1 in the checkout
for M15. Missing it fails the full run before any server starts. Other
individual cases and the standalone checks can run without that file.

Use the reviewed synthetic fixture export or generate one in the full
Round A development checkout with the following commands. The export
contains both `distinct` and `shared` entries for mods 0 and 128.

```bash
fixtures=$(mktemp)
cargo test --locked --offline -p osu-aio-server --test replay_http_fixture --no-run
python3 -B - "$fixtures" <<'PY'
import json, runpy, sys
from pathlib import Path
distinct, shared = runpy.run_path("scripts/test-round-a11-crash.py")["load_fixtures"]()
Path(sys.argv[1]).write_text(json.dumps(dict(distinct=distinct, shared=shared)))
PY
# Historical Round B.1.1 matrix (direct CLI, no external wrapper)
python3 -B scripts/test-round-a2.py --inventory round-b11 --bin-dir "$bin_dir_b11" --fixtures-json "$fixtures"

# Round C matrix (named inventory or in-repo versioned JSON)
python3 -B scripts/test-round-a2.py --inventory round-c --bin-dir "$bin_dir_c" --fixtures-json "$fixtures"
python3 -B scripts/test-round-a2.py --pins-json scripts/inventories/round-c.json --bin-dir "$bin_dir_c" --fixtures-json "$fixtures"

# Offline CI identity controls (C2-I01..I20, C2-M01..M20, C21-R01..R20, C21-M01..M30)
python3 -B scripts/test-round-c2-identity.py
python3 -B scripts/test-round-c21-identity.py
```

All inventory loaders (`test-round-a2.py` CLI `--pins-json` and legacy
`load_pins()`) validate the complete 6-role artifact set against a reviewed
inventory, reject duplicate JSON keys, reject cross-revision mixing, and forbid
arbitrary digest overrides. CLI binary checks always verify role, file type,
and SHA-256 on the staged copy before executing `--version`.

For a focused check append `--case M03 --case M11`. Exit 2 reports a privacy
block. Any nonzero exit requires investigation. A passing test grants no
operational approval.

#### Post-deployment recovery for v0.4.9

Use Linux, Python 3.11+, GNU patch and readelf. Supply offline executable
copies and the original site plan. These tests create disposable databases
and private loopback servers. The plan drill also needs Linux pidfds.

```bash
python3 -B scripts/test-rx-rollback.py --post-deploy "$live_049" "$previous_048" "$modern_compat"
python3 -B scripts/test-deploy-recovery.py "$base_plan" "$live_049" "$previous_048" "$modern_compat"
```

The live and previous pins cover locally compiled Linux binaries at
`1ae1eaa` and `385abe6`. Locked release builds from the corresponding tags
matched both files except for the ELF build ID and the recorded modification
and creation times of the six embedded frontend assets. Compare those fields
against the source file metadata when reviewing provenance. The runtime gate
always checks the full file SHA256. GitHub release archives have separate
build identities and are outside these two pins.

For the new sandbox fallback, use the pinned v0.4.5 source and
all ten migrations. Build on the reviewed host toolchain with the same
profile as the historical matrix. The builder sets `SOURCE_DATE_EPOCH`
from the base commit for deterministic embedded asset timestamps. Keep the
original compatibility binary for the historical matrix.

```bash
CARGO_BUILD_JOBS=1 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  scripts/build-rx-fallback.sh "$patched_modern" --base modern
```

The historical commands above use the original artifacts in a private sandbox.
The post-deploy matrix exercises both downgrade paths, two re-upgrades per path,
session revocation and expiry, restrictions, audit history, Vanilla/RX stats,
replay downloads, restore and undo. It holds an SSE client open through
SIGTERM on v0.4.9. Disconnect SSE clients before stopping v0.4.8 since that
version predates the shutdown fix. The v0.4.5 compatibility build supports
replay download but lacks the newer viewer and SSE.

The historical deployment drill verifies the base plan and applies
`deploy/v0.4.9-recovery.patch` in a disposable directory. Current policy
must refuse the historical switches before shutdown. The technical v0.4.8
drill then uses the checksum-pinned policy from local Git commit `41c61c3`
inside that directory only. Keep the commit available locally. Never install
the archived policy. These tests exercise standalone mode and grant no
operational approval.

#### Off-site recovery

Treat snapshots on the server filesystem as local recovery only. To verify an
independent copy, check the remote storage job and its last successful upload,
then restore from the remote destination in an isolated directory. Compare
the snapshot and associated extras manifests, run SQLite integrity, foreign key
and migration checks, and verify replay/media reads before recording the
restore time and recovery point. Use encrypted storage with a separately
retained recovery key and independent retention. A provider-managed backup
needs confirmation from the provider even when no local scheduler is present.

##### Encrypted upload and failure alerts

Run from a checkout with Python 3.11+, age, rclone and the migration files.
The two shell entry points load `scripts/offsite.py`, `scripts/snapshot.py`
and `scripts/recovery_schema.py`. A scheduler must include the tool directories
in its PATH. Use the account that owns the backup files. Configure a dedicated
remote prefix and a public age recipient outside the checkout. Keep the
decryption identity separately on a recovery machine.

```bash
export REMOTE_NAME=backup
export REMOTE_PATH=example/server-snapshots
export RECIPIENT_FILE="$HOME/.config/backup/age-recipient.txt"
export OFFSITE_DISCORD_WEBHOOK_FILE="$HOME/.config/backup/discord-webhook.txt"
scripts/offsite-backup.sh
```

These are example settings. The uploader has no default remote or recipient.
Supply one native public recipient from `age-keygen -y`. Store only the
Discord webhook URL in a regular file owned by the backup account, mode
0600 or 0400, outside the repository. The file must contain a standard
`https://discord.com/api/webhooks/ID/TOKEN` URL. Do not put the URL in a
command, cron line or log. Unset the webhook file variable to disable alerts.
The uploader sends one failure message per failed run, limited to the
phase, validated UTC stamp and exit code. Mentions are disabled. A webhook
timeout, rejected URL or HTTP error records `discord=failed` and preserves
the original failure code. Monitor the scheduler separately for missed runs,
startup errors and invalid command arguments.

The uploader selects the newest UTC directory under `daily-backups/` or the
one named by `--stamp YYYYMMDD-HHMMSS`. It includes matching `extras/` when
present. It validates manifests and the SQLite ledger, then encrypts on
private temporary storage. The remote layout is
`<prefix>/<stamp>/rustmambo-<stamp>.tar.gz.age` and a sibling `.sha256`.
Allow temporary space for the plaintext, encrypted output and readback.

* On upload and before skipping an existing pair, rclone reads the **full**
  encrypted object back. The verifier checks the age header and the exact
  filename and SHA256. This costs one additional download per run.
* Uploads made by this version also save a private receipt in `ops/offsite/`
  binding the ciphertext digest to the recipient and input manifests. Keep
  this directory across upgrades. A legacy pair without a receipt can pass
  the consistency check (`receipt=0`). The checksum alone cannot prove its
  origin, recipient or decryptability. Run an independent restore drill.
* An incomplete pair, changed receipt, failed readback or malformed checksum
  stops the job. Inspect `ops/offsite/offsite-backup.log`. Preserve the remote
  files and confirm the intended key and snapshot before using
  `--stamp <stamp> --force` to replace a pair. A replacement is not atomic.
* Only a verified new upload triggers remote retention. `RETENTION_DAYS`
  defaults to 30 and `MIN_KEEP` to 7. Both must be positive. Retain the newest
  stamps and the current upload. Before pruning, check that each protected
  stamp contains a complete pair of nonempty files. This listing check does
  not re-download older archives. Only delete the two named files in an
  expired directory with exactly that pair. A skip does not prune.
* A concurrent invocation fails immediately on the shared lock. Do not
  schedule both the site helper and this replacement. No cron job is
  installed by these scripts.

##### Restore and sandbox verification

```bash
# Offline pack into a new, private directory. No alert or remote access.
out=$(mktemp -d)
scripts/offsite-backup.sh --pack-only "$out"
scripts/verify-offsite-restore.sh --local-dir "$out" --identity "$identity"

# On a recovery host with its own read access and offline identity
scripts/verify-offsite-restore.sh --remote "$REMOTE_NAME" --remote-path "$REMOTE_PATH" \
  --stamp "$stamp" --identity "$identity"

# Disposable data, new keys, a local rclone alias and mock Discord transport
python3 -B scripts/test-offsite.py
```

A successful drill prints `RESTORE_DRILL_OK`. It checks the outer digest,
decryption, safe extraction, full manifests, SQLite integrity, foreign keys,
reviewed migration checksums and media archives. It never replaces live data.
Pack-only and restore drills do not send notifications.

#### Release rollback matrix (sandbox only)

Run Python 3.11+ and GNU `readelf` in the development checkout. Use the original
Vanilla, v0.3.1 and v0.4.5 builds for the three starting schemas. All compatibility
builds must embed all ten migrations. The historical candidate is pinned to
v0.4.6 at `f6957db` independently of the current workspace version. The local Linux QA builds
use locked dependencies and the release profile with
`CARGO_PROFILE_RELEASE_LTO=false` and `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`. The harness checks each SHA256 against the reviewed
Release artifacts in `scripts/test-rx-rollback.py` before running any probe.
Rebuilding or changing the candidate commit requires review of the new
artifact and its provenance. Never copy pins from an unverified input.
The separate moderation allowlist remains authoritative for operational use.

```bash
python3 -B scripts/test-rollback-harness.py
python3 -B scripts/test-rx-rollback.py --matrix \
  "$vanilla" "$stable" "$candidate" "$stable_compat" "$vanilla_compat" "$modern" "$modern_compat"
# Single route
python3 -B scripts/test-rx-rollback.py "$modern" "$candidate" "$modern_compat"
```

| Initial database | Fallback after candidate upgrade | Recovery |
| --- | --- | --- |
| Vanilla 0002 | v0.3.1-compat | Candidate twice |
| Vanilla 0002 | Vanilla-compat | Candidate twice |
| v0.3.1 0006 | v0.3.1-compat | Candidate twice |
| Vanilla 0002 | v0.4.5-compat | Candidate twice |
| v0.3.1 0006 | v0.4.5-compat | Candidate twice |
| v0.4.5 0009 | v0.4.5-compat | Candidate twice |

The original five-path invocation runs only the first three routes. The
modern routes check real bearer sessions, logout, expiry, staff permissions,
restriction changes, public search and profile visibility, and audit history.
The 0009 route also carries a session from the original v0.4.5 server through
the migration to 0010.

Each route uses fresh temporary files and loopback ports. It checks the
moderation gate separately, then exercises the fallback on synthetic restricted
data. Registration is a real HTTP write. The additional RX score is a SQL
fixture. Recovery explicitly runs `--rebuild-stats` and checks the player ID,
username, scores, community data, migration checksums and SQLite integrity
after restarts. Each route also verifies public profile visibility and tests
online backup, offline restore, undo and restart.
Vanilla-compat can terminate by SIGTERM (reported as
`LEGACY_SIGNAL_TERMINATION`). All other builds must exit cleanly.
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

`docker-compose.yml` pins the default bridge network to `172.30.0.0/24` (gateway `172.30.0.1`) and sets `OSU_TRUSTED_PROXIES` to `172.30.0.1` so a host-side reverse proxy does not collapse every player onto one rate-limit IP. Keep these caveats in mind:

- `OSU_TRUSTED_PROXIES` accepts comma-separated IPs or CIDRs and overrides `trusted_proxies` in `config.toml` when non-empty.
- If `172.30.0.0/24` conflicts with another Docker network, update the subnet, gateway, and `OSU_TRUSTED_PROXIES` together.
- If the reverse proxy runs in its own container, set `OSU_TRUSTED_PROXIES` to that proxy container's IP instead of the gateway.
- If exposing the container directly with `OSU_BIND=0.0.0.0` (no host reverse proxy), do **not** trust the Docker gateway — set `OSU_TRUSTED_PROXIES=127.0.0.1` explicitly (an empty env var falls back to the Compose default `:-172.30.0.1`).

## Rollback / Fallback Binaries

Follow [the moderation preflight](#moderation-preflight) for every target. Building a fallback grants no automatic approval.

Use `scripts/build-rx-fallback.sh "$unused_absolute_path" --base modern`
to build the v0.4.5-compat release. The default is now `modern`. The explicit
`--base current` retains the historical v0.3.1 mapping and `--base vanilla`
selects the pre-RX base. The builder checks the full migration ledger before
export. Building a new executable does not add its digest to the trust list.

Beatmap mirrors: `beatmap_mirrors` (ordered https bases), optional `beatmap_download_mirror`, and `metrics_token_file` for `/metrics` bearer token file.

### Rollback Replay Flag Diagnostic (`v0.4.19` `A → B → A` Edge Case)

If rolling back from `v0.4.20` to `v0.4.19`, `v0.4.19`'s startup `reconcile_missing_replay_stealing_flags()` filters `p.user_id != s.user_id` before choosing `MIN(p.id)`, which can insert a false-positive `pending` flag against an original submitter `A` who played again after `B` copied the replay (`A → B → A`). Existing flags are intentionally preserved when upgrading back to `v0.4.20`. Run this read-only query to identify candidates for manual staff review (**never auto-delete or auto-dismiss flags**):

```sql
WITH earliest AS (
    SELECT beatmap_md5, replay_hash, MIN(id) AS first_score_id
    FROM scores
    WHERE replay_hash IS NOT NULL AND trim(replay_hash) != ''
    GROUP BY beatmap_md5, replay_hash
)
SELECT
    f.id AS flag_id,
    f.status AS flag_status,
    f.score_id AS flagged_score_id,
    f.user_id AS flagged_user_id,
    f.details AS recorded_details,
    e.first_score_id AS true_earliest_score_id,
    s0.user_id AS true_earliest_user_id
FROM score_flags f
JOIN scores s ON s.id = f.score_id
JOIN earliest e
  ON e.beatmap_md5 = s.beatmap_md5 AND e.replay_hash = s.replay_hash
JOIN scores s0 ON s0.id = e.first_score_id
WHERE f.flag_type = 'replay_stealing'
  AND s0.user_id = f.user_id
  AND e.first_score_id < f.score_id
ORDER BY f.id ASC;
```

## Offline recovery checks on Linux

Run these commands against detached sandbox copies only.

```bash
python3 -B scripts/recovery-report.py replay-flags /sandbox/closed.db
python3 -B scripts/recovery-report.py backup /sandbox/daily --max-age-hours 26
# Source checkout only, with a locally built release binary:
python3 -B scripts/test-replay-flag-rollback.py /sandbox/trusted/v0.4.19
python3 -B scripts/test-replay-flag-rollback.py /sandbox/trusted/v0.4.20
```

Use a consistent, closed SQLite snapshot without WAL, SHM or journal sidecars.
The read-only report lists pending replay flags where the first owner submitted
again after another account copied the replay (A → B → A). Staff must review
each case manually. The rollback harness uses synthetic data and a trusted
previous binary alongside the current release build.

The backup check inspects the newest daily snapshot. To also verify a downloaded
encrypted pair against a retained receipt, supply all three options together
(`--offsite /sandbox/pair --receipt /sandbox/receipt.json --recipient /sandbox/public.txt`).
This local check does not download, decrypt or restore anything.

The Linux release includes the offline report and its Python modules. The rollback
harness requires a source checkout and Python 3.11+. A freshness failure reports
`reason` as `future` or `stale`. Check UTC clocks before retrying a future snapshot.
