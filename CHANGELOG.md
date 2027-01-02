# Changelog

## 0.4.21 (unreleased)

- Commit manual beatmap sync with its audit entry and reject a batch on a concurrent status change. Include all cached maps and report skipped lookups.
- Keep staff details available when a user search fails. Clear stale rows, improve mobile tables and bind replay shortcuts when the timeline appears.
- Include offline backup and replay flag diagnostics in Linux packages. Rehearse rollback against 0.4.19 and 0.4.20, keeping 0.4.21 disabled until artifact review.

## 0.4.20

### Features, hardening, audit integrity & performance

- Added a searchable command guide and an owner PP job dashboard with cancellation, retry, history and MD5 mismatch reporting.
- Shared accuracy weights between score submission and multiplayer. Separated start countdowns from reminders and fixed interrupted scrim rounds.
- Kept the 0.4.19 transactional flag queue, retry reconciliation and metrics. Both submission and recovery now identify the first submitter before comparing users. A skipped flag insert without matching evidence rolls back the submission.
- **Round C (admin audit, staff pagination & CI security):** Redacted `sha256:<12>` references for invites and reset tokens; added atomic `BEGIN IMMEDIATE` `*_with_audit` helpers, fail-closed `start_pp_job` and `sync_beatmaps` audits, `MapRecalcOutcome::AlreadyInflight`, and `Cache-Control: private, no-store` on sensitive admin endpoints; added snapshot-consistent paginated `GET /api/admin/users` (minimal payload without `email`/`bio`), `GET /api/admin/users/{id}`, and responsive Staff Panel pagination/filtering UI; added `npm audit` gates to CI.
- **Round D (performance & database):** Removed repeated per-row scalar subqueries from rank calculation and added `s.pp >= ?3` index-range seek (`idx_user_stats_mode_pp` / `idx_user_stats_rx_pp`), added single-pass `get_global_and_country_ranks`, reused `computed_rank` in rank-history snapshots, skipped idle zero-score rows in `rebuild_stats`, and rewrote `reselect_personal_bests_on_conn` to 1 SELECT + diff-only UPDATE; added per-instance `CheckedBeatmap` difficulty attribute caches (**21.3×** faster on 200-score benchmark with exact bit-for-bit PP SHA-256 parity); switched replay heuristics median calculation to `select_nth_unstable_by` and moved replay SHA-256 + heuristics into zero-clone `spawn_blocking`; added single-snapshot keyset-paginated `GET /api/matches/{id}` (`limit=50` default, `O(G+S)` grouping, **24.4×** faster and **-95.0%** smaller payload on 1,000-game match) with a `"Load more games"` deduplicating UI button.
- **Round E (read-only audit) & CI hygiene:** Completed FP/FN audit of `evaluate_replay_heuristics` (documented `cursor_teleport` `dt == 0` FN gap, TD/HT considerations, and `timewarp_cadence` Mania/Taiko DT sensitivity for a post-`0.4.20` tuning PR) and added a read-only SQL diagnostic for the `v0.4.19` `A → B → A` rollback flag edge case in `docs/operations.md`. Bumped the CI `recovery` job timeout from `5` to `15` minutes.

### Upgrade notes

No schema migration is required (`0001`–`0010` unchanged), no external dependencies were upgraded, and `frontend/src/api.ts` runtime exports are unchanged. `0.4.20` remains rollback-compatible with `v0.4.19`. When rolling back to `0.4.19`, review new replay alerts for a first submitter who played again after a copy using the read-only SQL query in `docs/operations.md` (existing staff decisions are preserved and must not be auto-deleted).

### Verification

Passed `scripts/check-version-consistency.sh v0.4.20`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked --offline -j1 -- -D warnings`, `293` Rust workspace unit & E2E tests (`0` failed, `0` ignored), `106` frontend tests + production build, and `8/8` runtime/QA/rollback checks (`ci-integration.sh` `2/2`, `test-pp-recalc.py` `7/7`, `test-seed-beatmaps.py` `9/9`, `test-replay-availability.py` `6/6`, `b-evidence.py` `2/2`, `swap.py` `204` scores/`changed=0`, `live.py` `18/18`, and `v0.4.19 ↔ v0.4.20` rollback drill).

## 0.4.19

### Reliability, data integrity & anti-cheat hardening

Addresses the four P1 findings from the `v0.4.18` independent audit (PR #58 and PR #59):

- **PP recalculation & beatmap MD5 integrity (P1-1):** Introduced single-read immutable `CheckedBeatmap` (`BeatmapLoadError`) to verify `.osu` MD5 before parsing, PP calculation, or replay simulation. Unified single-map and bulk recalculation (`--recalc-all-pp`, `POST /api/admin/recalculate-all-pp`, `!recalc`) to remove the unverified path fallback and prevent wrong-revision beatmap files from downgrading to `missing_file`. Wired `CheckedBeatmap` into legacy score re-verification and live score submission.
- **Atomic two-phase rank history snapshots (P1-4):** Replaced per-user rank updates with set-based SQL `ROW_NUMBER()` rank history (`snapshot_ruleset_rank_history_on_conn` with `WHERE 1 = 1` before `ON CONFLICT ... DO UPDATE`) plus 90-day pruning across `rebuild_stats`, `refresh_map_players`, legacy score re-verification, and beatmapset status changes so displaced players and ties are recorded accurately inside the same transaction.
- **Strict prior replay ownership ordering (P1-2):** Enforced strict `id < before_score_id` ordering for `replay_stealing` prior-owner detection (`find_prior_replay_hash_owner_on_conn`) so earlier scores are never retroactively flagged by later submissions.
- **Atomic & idempotent score flag persistence (P1-3):** Moved heuristic and `replay_stealing` flag recording inside the score submission transaction (`save_score_and_update_stats_with_medals_flags_and_commit_flag`) with idempotent `(score_id, flag_type)` deduplication across all flag statuses, startup reconciliation (`reconcile_missing_replay_stealing_flags`), and `/metrics` counters (`score_flags_recorded_total`, `score_flag_reconcile_failed_total`, `pending_score_flags`).

### Upgrade notes

No new SQLite migration is required (`0001`–`0010` unchanged) and no dependencies were changed. `0.4.19` remains rollback-compatible with `v0.4.18` / `v0.4.17`.

### Verification

Source commits for `0.4.19` (PR #58 + PR #59) passed `scripts/check-version-consistency.sh v0.4.19`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `276` Rust workspace unit & E2E tests (`0` failed, `0` ignored), `scripts/test-pp-recalc.py` (`7/7`), and `scripts/test-python-assert-guards.py` (`3/3`).

## 0.4.18

### Akatsuki-parity in-game Bancho command suite

Added the full zero-migration Akatsuki (`bancho.py`) in-game command suite (~48 commands across User, Staff, `!mp`, and `!clan`), unified across public channels, `#multiplayer`, `#spectator`, and BanchoBot PM with hidden-command privacy and backward compatibility with existing RustMambo commands:

- **User commands:** `!help` (`!`, `!h`, categorized & filtered by live privileges), `!roll [max]` (max `32767`, `0` -> `Roll what?`), `!block` / `!unblock` (in-memory per-session PM block, cap 200), `!reconnect [user]` (clean `Restart(0)` after queue drain), `!changename <new_name>` (Supporter+, Akatsuki validation, uniqueness check, audit log, and `Restart(0)`), `!maplink` (`!bloodcat`, `!beatconnect`, `!chimu`, `!q` with MP → spectator → `/np` priority), `!recent` (`!rs`, `!last`, `!r`), `!top <mode> [user]` (`vn!std`, `vn!taiko`, `vn!catch`, `vn!mania`, `rx!std`, rejecting impossible combinations while keeping legacy `[user] [rx]`), `!stats [user] [rx]`, `!np`/`!pp`, `!with`/`!w` (`<acc/nmiss/combo/mods ...>` with optional-combo full-combo PP fix), `!request` (`!req`), and `!server`.
- **Staff commands (fail-closed live DB authorization & audit logging):** `!requests` (`!reqs`), `!map <rank|approved|qualified|love|unrank> <map|set>` (single map or bulk beatmapset update, pending rank request resolution, and background PP recalc), `!sync`, `!rank`, `!user` (`!u`, never exposes email), `!restrict` / `!unrestrict` (Akatsuki shorthand reasons `aa`, `cc`, `3p`, `rx`, `tw`, `au` + session reset and web session revocation), `!alert`, `!alertuser` (`!alertu`), `!announce <msg|clear>`, `!recalc [all]` (reusing shared bulk recalc guard), `!addpriv` / `!rmpriv`, `!setrole`, `!stealth` (hides presence from non-staff), and `!debug`.
- **Multiplayer `!mp` referee & scrimmage upgrades:** Added `ServerPacketId::MatchAbort` (`106`) and `PacketWriter::write_restart` (`86`), per-room referee list (`!mp addref`, `rmref`, `listref`), `!mp randpw`, `!mp invite` (`inv`), `!mp lock` / `unlock`, `!mp teams`, `!mp condition` (`cond`), best-of-N scrimmage tracking (`!mp scrim`/`autoref`, `endscrim`/`end`, `rematch`/`rm`), `!mp start` ready-check/force/cancel (skipping host slot), `!mp abort` (`a`), and Admin/Owner-only `!mp force` (`f`).
- **Clan `!clan` commands:** `help` (`h`), `create` (`c`), `disband` (`delete`, `d` — owner + audited staff disband), `transfer` (`t`), `info` (`i` — hides restricted non-self members from non-staff), `join`, `leave`, and `list` (`l`).

### Upgrade notes

No new SQLite migration is required (`0001`–`0010` unchanged) and no dependencies were changed. `0.4.18` remains rollback-compatible with `v0.4.17` / `v0.4.16`.

### Verification

Source commits for `0.4.18` passed `scripts/check-version-consistency.sh v0.4.18`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `268` Rust workspace unit & E2E tests (`0` failed, `0` ignored), including the new `e2e_akatsuki_commands` suite (`7/7`) and restricted-staff fail-closed checks.

## 0.4.17

### PP calculation & bulk recalculation

- Aligned PP calculation with Akatsuki's live calculator split while keeping `rosu-pp` `check_suspicion()` active for all modes:
  - **Vanilla (modes 0–3, no RX/AP):** `rosu-pp` v4 classic stable (`.lazer(false)`) with beatmap conversion (`convert_ref`, including Mania key mods) and osu!stable `legacy_total_score` slider-break estimation (unwrapping 32-bit wrapped totals for long plays).
  - **`osu!standard` Relax (`mode == 0` with `RX`):** pinned `akatsuki-pp` `osu_2019::OsuPP` (`21174cab88168210e47980d6eb2716ad6183bbdb`) with safe accuracy-to-hit-count conversion to prevent debug integer underflow on small or edge maps.
  - **Other Relax / Autopilot:** `akatsuki-pp` classic stable performance calculator (`.lazer(false)`).
- Added safe server-wide PP recalculation across Ranked/Approved beatmaps (skips missing `.osu` files safely, excludes unranked mods except `osu!standard` RX, never holds DB write locks during CPU work, applies each map atomically, and logs an audit entry):
  - Owner-only API: `POST /api/admin/recalculate-all-pp`
  - Offline CLI: `--recalc-all-pp`

### Reliability, security & documentation

- Resolved the intermittent `f3_13_concurrent_8_repairs_cancel_during_ownership_transfer` and `h2_11` concurrency race noted in `0.4.16` by enforcing `OwnedStagedFile` drop ordering before per-score lock release and tightening waiter synchronization.
- Added a bounded 5-minute Bancho/`web_osu` Argon2 auth cache (4,096-entry cap, constant-time hash/digest comparison, BanchoBot rejected before cache lookup, periodic sweep, and immediate invalidation on password change/reset and account deletion).
- Added `OSU_TRUSTED_PROXIES` environment override and pinned the default Docker Compose bridge network (`172.30.0.0/24`, gateway `172.30.0.1`).
- Documented the TLS requirement for `osu!stable` MD5 authentication, Caddy/nginx `CF-Connecting-IP` stripping, heuristic anti-cheat coverage/staff policy, and expanded `docs/architecture.md`.
- Updated minor Cargo dependencies (`rosu-map 0.2.2`, `tokio 1.55.0`).

### Upgrade notes

No new SQLite migration is required (`0001`–`0010` unchanged). Existing Ranked/Approved scores can be recalculated under the Akatsuki PP model after upgrading via `--recalc-all-pp` (offline) or Owner-only `POST /api/admin/recalculate-all-pp`.

### Verification

Source commits for `0.4.17` passed `scripts/check-version-consistency.sh v0.4.17`, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `258` Rust workspace tests (`0` failed, `0` ignored), and `43` Docker workflow mock tests. Release binary packaging, Linux recovery drills, Docker container runtime checks, and live `osu!stable` client verification are run via GitHub CI/Release workflows and post-release rehearsal.

## 0.4.16

### Portal and configuration

- The default server name, page title and header fallback are now **RustMambo**. A custom server name in `config.toml` still takes precedence for the server and the header. The executable name and CLI version format are unchanged.
- The Mambo Autumn theme adds a responsive home banner, a chibi home button, server statistics icons and refreshed leaderboard and sign-in panels. Both illustrations ship in the web bundle.
- The portal now uses English only. The former language switch and translation provider were removed. A saved language preference no longer changes the interface.

### Dashboard behavior

- The five dashboard requests each have a 10-second deadline covering the response body. Sections that load successfully remain available when another endpoint fails.
- Changing rulesets cancels superseded requests. Background refreshes skip overlapping work. The existing 30-second polling interval still applies to visible tabs.
- Publishing an announcement or resolving a staff queue item refreshes statistics through one shared path. Failures show a warning, which clears after a successful retry.

### Refactor and compatibility

| Pass | Change |
| --- | --- |
| 0 | Recorded browser behavior, database invariants, replay lifecycle and the validation matrix. Added client export, request and media upload tests. |
| 1 | Removed unused labels, styles and a chart callback parameter. Enabled TypeScript checks for unused locals and parameters. |
| 2 | Split theme tokens, layout, controls and Autumn overrides into separate stylesheets. |
| 3 | Separated client transport, errors, authentication and endpoint modules while preserving the public exports of `frontend/src/api.ts`. |
| 4 | Extracted URL parsing, browser history, dashboard, session and profile hooks. Split the main view and sidebar from `App.tsx`. Added tests for route priority and URL round trips. |

No new SQLite migration, ranking formula, game protocol or dependency upgrade is required. The Windows replay test harness preserves beatmap bytes and uses an isolated console for graceful shutdown. Unix-only test helpers are conditionally compiled.

### Local verification

The final Windows run passed 97 frontend tests, 236 Rust workspace tests, 2 sandbox integration tests, 6 replay availability tests and 9 beatmap seeder tests. TypeScript, Rustfmt, Clippy and the release build also passed. Six browser captures matched the pre-refactor UI under the [documented comparison conditions](docs/testing-matrix.md).

One intermediate run of `f3_13_concurrent_8_repairs_cancel_during_ownership_transfer` reported a remaining reference during replay repair. The unchanged full suite passed on rerun and in subsequent passes. The cause remains unresolved.

These results cover local testing. Linux recovery drills, Docker runtime checks and a live osu!stable client session were outside this validation run.
