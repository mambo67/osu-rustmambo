# RustMambo

RustMambo runs an **osu!stable private server** and its web portal from one Rust executable. It stores player data in SQLite and serves the React frontend on the same port as the game API.

**Server platform: Linux only.** Build, test and run the server on Linux. This requirement applies to the server host, not to players connecting through osu!stable or a browser.

[Quick start](#build--run) · [Connect osu!stable](#connecting-osustable) · [Docker](#docker-quickstart) · [Changelog](CHANGELOG.md) · [Architecture](docs/architecture.md)

![RustMambo dashboard with the Autumn theme, leaderboard and sign-in panel](docs/images/dashboard.webp)

## 0.4.21 development preview

- Manual beatmap sync now checks for concurrent status changes, updates rank history once per affected ruleset and commits metadata with the audit entry.
- Staff searches no longer cancel unrelated panel updates. See [offline recovery checks](docs/operations.md#offline-recovery-checks-on-linux) for snapshot and replay diagnostics.

- See [Commands](docs/api-and-commands.md) in the portal at `/commands` for examples filtered by account permissions.
- Owners can monitor PP recalculations, cancel a job, inspect failed maps and retry after restoring a matching file.
- Scrims use the room's accuracy rules. Countdown cancellation and disconnect handling prevent stale starts and duplicate results.
- Replay checks and startup recovery use the first submission on the map as the reference. Staff retain control of all review decisions.

## What's new in 0.4.19

- Hardened PP recalculation, legacy score re-verification, and live score submission with single-read immutable `CheckedBeatmap` MD5 verification (`BeatmapLoadError`), removing unverified path fallbacks and preventing wrong-revision `.osu` files from being reported as `missing_file`.
- Replaced per-user rank history updates with atomic two-phase set-based `ROW_NUMBER()` snapshots and 90-day pruning across `rebuild_stats`, `refresh_map_players`, legacy re-verification, and beatmapset status changes so displaced players and ties are recorded accurately.
- Enforced strict `id < before_score_id` ordering for `replay_stealing` prior-owner checks so earlier scores are never retroactively flagged by later submissions.
- Moved heuristic and `replay_stealing` score flags into the score submission transaction with idempotent `(score_id, flag_type)` deduplication across all statuses, startup reconciliation (`reconcile_missing_replay_stealing_flags`), and `/metrics` counters (`score_flags_recorded_total`, `score_flag_reconcile_failed_total`, `pending_score_flags`).

**Upgrading from 0.4.18** — No new database migration is required (`0001`–`0010` unchanged); rollback to `v0.4.18` / `v0.4.17` remains compatible. See the [change log and verification notes](CHANGELOG.md).

## Features

- **Bancho Protocol Server** (`crates/bancho-protocol`, `crates/server`) — Login, presence (252-country mapping + Cloudflare GeoIP), chat & channels, Akatsuki-parity in-game command suite (`!help`, `/np`, `!with`, `!rs`, `!top`, `!stats`, `!maplink`, `!request`, `!roll`, `!block`, `!reconnect`, `!changename`, `!server`, `!clan`, `!mp`, and staff commands), friends, spectator mode, multiplayer rooms + referee/scrimmage commands + match history, medals, clans, and optional Discord score-feed webhook.
- **Score Submission, Replays & osu!direct** (`crates/core`, `crates/server`) — Rijndael-256 CBC decryption, mirror caching (`catboy.best` / `osu.direct`) with negative cache & atomic MD5 verification, Akatsuki-parity PP (**rosu-pp** v4 + **akatsuki-pp** `osu_2019` RX), 4-mode `.osr` simulation (`osu!standard`, `Taiko`, `Catch`, and `Mania`) & heuristic flag queue, isolated `osu!standard (RX)` leaderboards, and in-game osu!direct search.
- **Embedded SQLite & Role System** (`crates/core`) — **SQLite** (WAL mode, compile-time embedded migrations `0001`–`0010`), Argon2id + MD5 auth, SHA-256 persisted web sessions, invite codes, password reset tokens, and bitflag roles (`Owner`, `Admin`, `Mod`, `BAT`, `Supporter`, `Player`).
- **Web Server & Embedded React SPA** (`crates/server`, `frontend/`) — **Axum** backend + **React / TypeScript / Vite** SPA bundled into the binary via `rust-embed`, with security headers/CSP, global & RX leaderboards, beatmap browser, player profiles (`#1 First Places`, avatars/banners), Canvas Replay Viewer, live SSE score feed (`/api/scores/stream`), Prometheus `/metrics`, account JSON export & self-deletion, rank requests, and Staff Panel queues.

## Project Structure

```text
osu-rustmambo/
├── CHANGELOG.md             # Version history and upgrade notes
├── Cargo.toml
├── Dockerfile               # Multi-stage build (Node 22 + Rust) -> non-root Debian runtime
├── LICENSE
├── SECURITY.md              # Vulnerability reporting policy & scope
├── config.example.toml
├── docker-compose.yml       # Localhost-bound Compose setup with named volume & hardening
├── start.sh                 # Helper script to run osu-aio-server + cloudflared
├── docs/                    # API, operations, CI/release docs and concise architecture/invariant references
│   ├── architecture.md
│   ├── frontend-architecture.md
│   ├── testing-matrix.md
│   ├── api-and-commands.md
│   ├── development.md
│   └── operations.md
├── crates/
│   ├── bancho-protocol/     # Binary packet reader/writer & Bancho v19 codec
│   ├── core/                # Config, auth, Rijndael-256, rosu-pp, db/, replay/
│   │   └── src/
│   │       ├── db/          # SQLite modules (users, stats, scores, beatmaps, clans, matches, sessions, moderation, tests)
│   │       └── replay/      # OSR parsing, .osu simulation, heuristics, tests
│   └── server/              # Axum library & binary, Bancho, /web/*, beatmap cache, rust-embed
│       ├── src/
│       │   ├── api/         # Modular REST handlers (auth, users, scores, beatmaps, community, admin)
│       │   └── multiplayer/ # Room lifecycle, referee commands, match history persistence, tests
│       └── tests/           # Integration & E2E test suites (gameplay, community, multiplayer, auth/admin)
├── deploy/                  # systemd unit templates for server and cloudflared
├── scripts/                 # WAL backup/restore, healthcheck, Docker gate, and rollback/preflight helpers
└── frontend/
    ├── src/
    │   ├── api.ts           # Stable client exports
    │   ├── api/             # HTTP client, errors and endpoint modules
    │   ├── components/      # Header, active view, sidebar and feature panels
    │   ├── hooks/           # Session, navigation, dashboard, profiles and admin
    │   ├── routing/         # Query parsing and URL construction
    │   └── styles/          # Theme tokens, layout, controls and Autumn theme
    ├── tests/               # Node tests and sandbox integration tests
    └── dist/                # Prebuilt assets embedded by Rust
```

## Prerequisites

- **Rust toolchain** (`rustup` / `cargo` 1.90+)
- **C compiler / linker** (`build-essential` / `gcc` on Ubuntu/Debian for `libsqlite3-sys`)
- **Node.js 22+ & npm** (for rebuilding the React UI in `frontend/` — prebuilt assets are included in `frontend/dist/`)
- **cloudflared** (optional for local testing; **required** alongside another TLS reverse proxy for internet-facing deployments because `osu!stable` sends MD5 password digests)

## Build & Run

```bash
# 1. (Ubuntu/Debian) Install C compiler and pkg-config if missing
sudo apt update && sudo apt install -y build-essential pkg-config

# 2. (Optional) Create a custom config file to change server_name, domain, or port
cp config.example.toml config.toml

# 3. (Optional) Rebuild the React frontend into frontend/dist/
cd frontend && npm ci && npm run build && cd ..

# 4. Compile and run the all-in-one server (auto-creates data/osu_aio.db)
cargo run --release --locked --bin osu-aio-server
```

Open [the local dashboard](http://127.0.0.1:8080) after the server starts. For live UI development, run `npm run dev` in `frontend/` and open [Vite](http://localhost:5173). Rebuild the frontend before compiling a release binary after UI changes.

Useful CLI flags include `--version`, `--migrate-only`, `--rebuild-stats`, `--recalc-all-pp`, `--promote-owner <username>`. New passwords must be 8–128 characters.

With Cloudflare Tunnel, store the token in a mode-`600` file (default `~/.config/cloudflared/tunnel.token`) and run `./start.sh`. Open the Web UI at `http://localhost:8080`. For internet-facing deployments, always place the server behind HTTPS/TLS (see [docs/operations.md](docs/operations.md#security-backup--operations)).

## Connecting osu!stable

1. Register an account via the Web UI, then promote it to **Owner**:
   ```bash
   cargo run --release --bin osu-aio-server -- --promote-owner YourUsername
   ```
   *(Or set `owner_username = "YourUsername"` in `config.toml`.)*
2. Launch `osu!.exe` with `-devserver`:
   ```text
   osu!.exe -devserver localhost:8080
   ```
3. Log in with your registered username and password.

## Docker Quickstart

```bash
docker compose up -d                 # builds the image, serves on 127.0.0.1:8080
OSU_BIND=0.0.0.0 OSU_PORT=8080 OSU_DOMAIN=example.com docker compose up -d
```

See [docs/operations.md](docs/operations.md#docker) for volume ownership, capability hardening, and GHCR release tags.

## Development checks

From the repository root, run the following checks before submitting a change.

```bash
(cd frontend && npm ci && npm test && npm run build)
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked --bin osu-aio-server
```

Run `SERVER_BIN=target/release/osu-aio-server bash scripts/ci-integration.sh` for a temporary server and database. See [the testing matrix](docs/testing-matrix.md) for browser checks and [development notes](docs/development.md) for the rest of CI.

## Documentation

- [Architecture](docs/architecture.md) and [frontend boundaries](docs/frontend-architecture.md)
- [Refactor passes](docs/refactoring-plan.md) and [browser behavior](docs/behavior-contracts.md)
- [Database invariants](docs/database-invariants.md) and [replay lifecycle](docs/replay-lifecycle.md)

- **[Commands, Ranking Policy & Web API](docs/api-and-commands.md)** — In-game commands, spectator & multiplayer lobby, replay verification tiers, RX ranking rules, and full `/api/*` endpoint reference.
- **[Security, Operations & Rollback](docs/operations.md)** — Network/auth hardening, SQLite WAL backup & restore, moderation preflight, rollback matrix, healthchecks, systemd templates, and Docker details.
- **[CI, Testing & Release Process](docs/development.md)** — GitHub Actions workflows, local check commands, integration testing, release tagging, GLIBC compatibility, checksums, and archive contents.
- **[SECURITY.md](SECURITY.md)** — Vulnerability disclosure policy and scope.

---

## Credits & Upstream Repositories

This project is built with the following open-source libraries, tools, and protocol references:

### Rust Dependencies (`crates.io`)

- **[axum](https://github.com/tokio-rs/axum)** (`0.8.9`) — Ergonomic, modular web framework built with Tokio and Tower
- **[tokio](https://github.com/tokio-rs/tokio)** (`1.54.2`) — Asynchronous Rust runtime
- **[tower-http](https://github.com/tower-rs/tower-http)** (`0.6.11`) — HTTP middleware (CORS, request tracing)
- **[sqlx](https://github.com/launchbadge/sqlx)** (`0.8.6`) — Async SQLite driver and embedded migrations
- **[rosu-pp](https://github.com/MaxOhn/rosu-pp)** (`4.0.1`) & **[rosu-map](https://github.com/MaxOhn/rosu-map)** (`0.2.1`) — Beatmap `.osu` curve/tick/timing parsing and fast difficulty & performance points (PP) calculation for all osu! modes
- **[rust-embed](https://pyrossh.dev/repos/rust-embed)** (`8.14.0`) — Embeds `frontend/dist/` directly into the compiled binary
- **[dashmap](https://github.com/xacrimon/dashmap)** (`6.2.1`) — Concurrent hash map for in-memory Bancho and web sessions
- **[reqwest](https://github.com/seanmonstar/reqwest)** (`0.12.28`) — HTTP client for beatmap mirror lookups and `.osu` downloads
- **[argon2](https://github.com/RustCrypto/password-hashes/tree/master/argon2)** (`0.5.3`) — Argon2id password hashing
- **[lzma-rs](https://github.com/gendx/lzma-rs)** (`0.3.0`) — Pure-Rust LZMA replay stream decompression and verification
- **[image](https://github.com/image-rs/image)** (`0.25.10`) — Image decoding, resizing, and PNG re-encoding for custom avatars and banners
- **[md5](https://github.com/stainless-steel/md5)** (`0.8.1`) — MD5 digest compatibility for osu!stable client logins
- **[rand_core](https://github.com/rust-random/rand)** (`0.6.4`) — Cryptographic RNG trait (`OsRng`) for password salts
- **[serde](https://github.com/serde-rs/serde)** (`1.0.230`) — Serialization and deserialization framework
- **[serde_json](https://github.com/serde-rs/json)** (`1.0.157`) — JSON parser and serializer
- **[toml](https://github.com/toml-rs/toml)** (`1.2.3`) — TOML parser for `config.toml`
- **[bytes](https://github.com/tokio-rs/bytes)** (`1.12.2`) — Byte buffer utilities for Bancho binary packet framing
- **[base64](https://github.com/marshallpierce/rust-base64)** (`0.22.1`) — Base64 decoding for score submission payloads
- **[chrono](https://github.com/chronotope/chrono)** (`0.4.46`) — Date and time handling for session tracking
- **[uuid](https://github.com/uuid-rs/uuid)** (`1.29.3`) — UUID generation for Bancho/web session tokens and `!roll`
- **[mime_guess](https://github.com/abonander/mime_guess)** (`2.0.5`) — MIME type detection for embedded static assets
- **[tracing](https://github.com/tokio-rs/tracing)** (`0.1.45`) & **[tracing-subscriber](https://github.com/tokio-rs/tracing)** (`0.3.24`) — Structured logging and diagnostics
- **[anyhow](https://github.com/dtolnay/anyhow)** (`1.0.105`) — Ergonomic error handling in the server binary
- **[thiserror](https://github.com/dtolnay/thiserror)** (`2.0.21`) — Derive macro for typed errors in `core` and `bancho-protocol`

### Frontend Dependencies (`npm`)

- **[react](https://github.com/facebook/react)** & **[react-dom](https://github.com/facebook/react)** (`19.3.1`) — UI component library
- **[vite](https://github.com/vitejs/vite)** (`6.4.6`) — Frontend build tool and dev server
- **[@vitejs/plugin-react](https://github.com/vitejs/vite-plugin-react)** (`4.7.0`) — Official Vite React plugin
- **[typescript](https://github.com/microsoft/TypeScript)** (`5.9.3`) — Static type checking
- **[@types/react](https://github.com/DefinitelyTyped/DefinitelyTyped)** (`19.3.4`) & **[@types/react-dom](https://github.com/DefinitelyTyped/DefinitelyTyped)** (`19.3.0`) — TypeScript type definitions

### Tools, Mirrors & Protocol References

- **[cloudflared](https://github.com/cloudflare/cloudflared)** (`2026.12.0`) — Cloudflare Tunnel daemon used to expose the local server over HTTPS
- **[bancho.py](https://github.com/osuAkatsuki/bancho.py)** — Reference osu!stable Bancho server implementation (used to verify the 252-country Bancho numeric ID table and endpoint formats)
- **[catboy.best](https://catboy.best)** & **[osu.direct](https://osu.direct)** — Beatmap mirror APIs used for metadata lookup, `.osu` file caching, and `/d/{set_id}` downloads

## Contributors

- **[mambo67](https://github.com/mambo67)** — Project owner & maintainer
- **[Claude](https://github.com/claude)** — AI co-author & code review
- **[Gemini](https://github.com/gemini-code-assist)** — AI co-author & architecture/implementation
- **[ChatGPT](https://chatgpt.com)** — AI co-author & QA/security review

## License

The source code is licensed under the [MIT License](LICENSE). The portal features Matikanetannhauser from *Umamusume: Pretty Derby*. Character and artwork rights belong to their respective owners.

> **Disclaimer:** `RustMambo` is an independent community project and is not affiliated with or endorsed by ppy Pty Ltd or osu!.
