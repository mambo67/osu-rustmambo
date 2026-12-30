# RustMambo architecture

RustMambo compiles into a single Axum executable that serves the `osu!stable` game protocols, the JSON API, and the embedded React SPA on one port.

## Crate boundaries & dependency direction

```text
bancho-protocol  ──┐
                   ├──►  osu-aio-server  ◄──  frontend/dist (via rust-embed)
osu-aio-core     ──┘
```

- **`crates/bancho-protocol`**: Binary Bancho v19 packet reader/writer with bounds checks and LEB128 overflow guards. No database or HTTP dependencies.
- **`crates/core`**: Configuration (`ServerConfig`, env overrides, SSRF validation), domain models, Argon2id/MD5 auth, Rijndael-256 score decryption, SQLite persistence (`sqlx`, embedded migrations `0001`–`0010`), Akatsuki-parity PP (`rosu-pp` v4 + `akatsuki-pp` `osu_2019` RX), `.osr` parsing, 4-mode replay simulation, and flag-only heuristics.
- **`crates/server`**: Axum router, security headers/CSP, REST handlers (`api/`), Bancho session/command handling (`bancho/`), `/web/*` `osu!stable` endpoints (`web_osu/`), multiplayer rooms (`multiplayer/`), beatmap mirror cache (`beatmap_cache/`), replay staging/journal/recovery (`replay_availability.rs`), and embedded static asset serving (`assets.rs`).
- **`frontend/`**: React 19 + TypeScript + Vite SPA built into `frontend/dist/` before `rust-embed` packages it. Unknown browser routes fall back to `index.html`; unknown `/api/*` routes return JSON `404` so API callers never mistake HTML for JSON.

## Traffic & protocol flows

- **Web portal (`GET/POST/PATCH/DELETE /api/*`, `/a/{id}`, `/b/{id}`, `/d/{set_id}`, `/metrics`)**: Calls REST endpoints over HTTP, subscribes to live scores via SSE (`/api/scores/stream`), and fetches player avatars/banners with `nosniff`.
- **`osu!stable` client (`POST /` on `c.*` host or `osu!` UA, `/web/*.php`)**: Exchanges binary Bancho v19 packets for presence, chat, spectator, and multiplayer. Gameplay endpoints (`/web/osu-osz2-getscores.php`, `/web/osu-submit-modular-selector.php`, `/web/osu-getreplay.php`) authenticate using the client's MD5 password digest, backed by a bounded 5-minute Argon2 auth cache bound to the stored password hash.
- **Reverse proxy / client IP**: `extract_client_ip` only trusts `CF-Connecting-IP` or `X-Forwarded-For` when the TCP peer matches `trusted_proxies` (overrideable in Docker via `OSU_TRUSTED_PROXIES`).

## Score submission & replay lifecycle

1. **Decrypt & validate**: Decrypt score payload (Rijndael-256 CBC), validate beatmap mode, combo, hit counts, and mod rules.
2. **Simulate & score PP**: Run `rosu-pp` suspicion checks, compute Akatsuki-parity PP, simulate `.osr` frames against the cached `.osu` file, and generate flag-only heuristic entries when warranted.
3. **Stage durably**: Write verified replay bytes to staging under a per-score lock and record journal state before committing the SQLite write.
4. **Commit atomically**: Persist the score, personal best selection (Vanilla and `osu!standard (RX)` isolated), ranking stats, and medals inside a `BEGIN IMMEDIATE` transaction.
5. **Publish & recover**: Publish the replay to its final path and clear the journal. On startup, pending journals are reconciled safely against committed DB state.

## Operational scope

- Single-process **SQLite WAL** backend with compile-time embedded migrations (`0001`–`0010`), suited for personal and small community servers (tens to low hundreds of concurrent players).
- Rate-limit windows, live Bancho/multiplayer sessions, and the Bancho Argon2 auth cache are stored in memory and cleared on restart.
- Web bearer sessions are SHA-256 hashed and persisted in SQLite (`0009_web_sessions.sql`).

See [the pass plan](refactoring-plan.md), [browser contracts](behavior-contracts.md), [frontend boundaries](frontend-architecture.md), [database invariants](database-invariants.md), [replay lifecycle](replay-lifecycle.md) and [validation](testing-matrix.md).
