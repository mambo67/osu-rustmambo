# Changelog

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
