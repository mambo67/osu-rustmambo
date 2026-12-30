# Changelog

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
