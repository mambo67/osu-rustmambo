# osu!RustMambo — All-in-One osu!stable Private Server in Rust

An all-in-one **osu!stable** private server compiled into a **single binary**:

- **Bancho Protocol Server** (`crates/bancho-protocol`, `crates/server`) — Login, presence (252-country mapping + Cloudflare GeoIP), chat & channels, in-game commands (`!help`, `/np`, `!rs`, `!top`, `!stats`, `!with`, `!roll`, `!sync`, `!rank`, `!announce`, `!setrole`), friends, spectator mode, multiplayer rooms + referee commands + match history, medals, clans, and optional Discord score-feed webhook.
- **Score Submission, Replays & osu!direct** (`crates/core`, `crates/server`) — Rijndael-256 CBC decryption, mirror caching (`catboy.best` / `osu.direct`) with negative cache & atomic MD5 verification, **rosu-pp** calculation, `.osr` simulation & heuristic flag queue, isolated `osu!standard (RX)` leaderboards, and in-game osu!direct search.
- **Embedded SQLite & Role System** (`crates/core`) — **SQLite** (WAL mode, compile-time embedded migrations `0001`–`0010`), Argon2id + MD5 auth, SHA-256 persisted web sessions, invite codes, password reset tokens, and bitflag roles (`Owner`, `Admin`, `Mod`, `BAT`, `Supporter`, `Player`).
- **Web Server & Embedded React SPA** (`crates/server`, `frontend/`) — **Axum** backend + **React / TypeScript / Vite** SPA bundled into the binary via `rust-embed`, with security headers/CSP, global & RX leaderboards, beatmap browser, player profiles (`#1 First Places`, avatars/banners), rank requests, and Staff Panel queues.

## Project Structure

```text
osu!RustMambo/
├── Cargo.toml
├── Dockerfile               # Multi-stage build (Node 22 + Rust) -> non-root Debian runtime
├── LICENSE
├── SECURITY.md              # Vulnerability reporting policy & scope
├── config.example.toml
├── docker-compose.yml       # Localhost-bound Compose setup with named volume & hardening
├── start.sh                 # Helper script to run osu-aio-server + cloudflared
├── docs/                    # Detailed API, operations, and CI/release documentation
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
└── frontend/                # React + TypeScript + Vite SPA (built into frontend/dist/)
```

## Prerequisites

- **Rust toolchain** (`rustup` / `cargo` 1.90+)
- **C compiler / linker** (`build-essential` / `gcc` on Ubuntu/Debian for `libsqlite3-sys`)
- **Node.js 22+ & npm** (for rebuilding the React UI in `frontend/` — prebuilt assets are included in `frontend/dist/`)
- **cloudflared** (optional, for exposing the server over HTTPS via Cloudflare Tunnel)

## Build & Run

```bash
# 1. (Ubuntu/Debian) Install C compiler and pkg-config if missing
sudo apt update && sudo apt install -y build-essential pkg-config

# 2. (Optional) Create a custom config file to change server_name, domain, or port
cp config.example.toml config.toml

# 3. (Optional) Rebuild the React frontend into frontend/dist/
cd frontend && npm install && npm run build && cd ..

# 4. Compile and run the all-in-one server (auto-creates data/osu_aio.db)
cargo run --release --bin osu-aio-server
```

Useful CLI flags: `--version`, `--migrate-only`, `--rebuild-stats`, `--promote-owner <username>`. New passwords must be 8–128 characters.

With Cloudflare Tunnel, store the token in a mode-`600` file (default `~/.config/cloudflared/tunnel.token`) and run `./start.sh`. Open the Web UI at `http://localhost:8080`.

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

## Documentation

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

Licensed under the [MIT License](LICENSE).

> **Disclaimer:** `osu!RustMambo` is an independent community project and is not affiliated with or endorsed by ppy Pty Ltd or osu!.

Mania (mode 3) replays are simulated (column key bitmask) and can be SimulatedVerified/ranked; Taiko/Catch remain StructuralOnly beta/unranked. Live score feed: GET /api/scores/stream (SSE). Metrics: GET /metrics (staff or metrics_token_file). Replay viewer data: GET /api/replays/{id}/data.
