# osu!RustMambo — All-in-One osu!stable Private Server in Rust

An all-in-one **osu!stable** private server compiled into a **single binary**:

- **Bancho Protocol Server** (`crates/bancho-protocol`, `crates/server`) — Supports client login, presence (with 252-country Bancho mapping and Cloudflare GeoIP headers), player stats, public/private chat, channels, in-game chat commands (`!help`, `!np`, `!roll`, `!sync`, `!rank`, `!setrole`), and `BanchoBot` `/np` Star Rating & PP breakdown (`100% / 99% / 98% / 95%`).
- **Score Submission, Replays & osu!direct** (`crates/core`, `crates/server`) — Decrypts Rijndael-256 CBC (`osu!-scoreburgr---------`) score payloads, automatically fetches & caches beatmap metadata and `.osu` files from Bancho mirrors (`catboy.best` / `osu.direct`) with Bancho-accurate ranked statuses, computes PP via **rosu-pp**, saves & serves `.osr` replays (`/web/osu-getreplay.php`), supports in-game **osu!direct** search (`/web/osu-search.php`, `/web/osu-search-set.php`), and recalculates weighted PP and global ranks in real time.
- **Embedded Database & Role System** (`crates/core`) — **SQLite** (`sqlx` with WAL mode and compile-time embedded migrations), Argon2id + MD5 authentication, and bitflag roles (`Owner`, `Admin`, `Mod`, `BAT`, `Supporter`, `Player`).
- **Web Server & Embedded React SPA** (`crates/server`, `frontend/`) — **Axum** backend + **React / TypeScript / Vite** frontend bundled directly into the Rust executable via `rust-embed`, featuring leaderboards, player profiles, registration/login, and an Owner/Staff control panel.

## Project Structure

```text
osu!RustMambo/
├── Cargo.toml
├── LICENSE
├── config.example.toml
├── start.sh                 # Helper script to run osu-aio-server + cloudflared
├── crates/
│   ├── bancho-protocol/     # Binary packet reader/writer & Bancho packet codec
│   ├── core/                # Config, Auth, Rijndael-256, SQLite (sqlx + migrations), rosu-pp, replay simulator
│   └── server/              # Axum entrypoint, Bancho, /web/*, beatmap cache, /api/*, E2E/stress tests, rust-embed
├── deploy/                  # systemd unit templates for server and cloudflared
├── scripts/                 # Online SQLite WAL backup, integrity-checked restore, and healthcheck scripts
└── frontend/                # React + TypeScript + Vite SPA (built into frontend/dist/)
```

## Prerequisites

- **Rust toolchain** (`rustup` / `cargo` 1.80+)
- **C compiler / linker** (`build-essential` / `gcc` on Ubuntu/Debian for compiling `libsqlite3-sys` and linking)
- **Node.js 22+ & npm** (for rebuilding the React UI in `frontend/` — prebuilt assets are included in `frontend/dist/`)
- **cloudflared** (optional, for exposing the server over HTTPS via Cloudflare Tunnel)

## Build & Run

```bash
# 1. (Ubuntu/Debian) Install C compiler and pkg-config if missing
sudo apt update && sudo apt install -y build-essential pkg-config

# 2. (Optional) Create a custom config file to change server_name, domain, or port
cp config.example.toml config.toml

# 3. (Optional) Rebuild the React frontend into frontend/dist/
cd frontend
npm install && npm run build
cd ..

# 4. Compile and run the all-in-one server (auto-creates data/osu_aio.db)
cargo run --release --bin osu-aio-server
```

If using Cloudflare Tunnel with a token stored in `~/.config/cloudflared/tunnel.token` (or the `CLOUDFLARED_TOKEN` environment variable), start both the server and tunnel together:

```bash
./start.sh
```

Open the Web UI (Leaderboards, Profiles, Registration/Login, Owner Panel) at `http://localhost:8080` (or your configured domain, e.g., `https://osu.example.com`).

## Connecting osu!stable

1. Register an account via the Web UI, then promote your account to **Owner** safely via CLI:
   ```bash
   cargo run --release --bin osu-aio-server -- --promote-owner YourUsername
   ```
   *(Or set `owner_username = "YourUsername"` in `config.toml`.)*
2. Launch `osu!.exe` with the `-devserver` flag pointing to your server host:
   ```text
   osu!.exe -devserver localhost:8080
   ```
   *(Or `-devserver osu.example.com` when routed through Cloudflare Tunnel.)*
3. Log in with your registered username and password.

## Security, Anti-Cheat, Ranking Policy & Backup

- **Network, Auth & Role Safety:**
  - `config.example.toml` and `ServerConfig::default()` bind to `127.0.0.1:8080` by default when running behind a local Cloudflare Tunnel / reverse proxy.
  - Public user endpoints strip private emails; `/api/auth/login` and `/api/auth/register` only honor `CF-Connecting-IP` / `X-Forwarded-For` when the TCP peer matches `trusted_proxies` (loopback by default).
  - Web bearer sessions expire after 24h, CORS enforces exact `allowed_origins` (no wildcard subdomains), and role edits use `BEGIN IMMEDIATE` atomic transactions (`update_user_role_atomic`) preventing concurrent self-demotion or removing the last Owner.
- **Replay Verification & Ranking Eligibility Policy:**
  - Every submitted replay (`.osr` header or raw osu!stable LZMA stream) is decompressed safely via `lzma-rs` (16 MiB cap), validated against `bmk` beatmap MD5, and simulated against the `.osu` file (`rosu-pp` / `rosu-map`) covering **Hit Circles, Slider Heads/Ticks/Repeats/LastTick, Spinners, OD hit windows, achievable combo, and ScoreV1 bounds**.
  - Scores record explicit verification tiers (`simulated_verified`, `cursor_simulated`, `structural_only`, `unverified`) and follow a strict ranking eligibility rule (`is_score_ranking_eligible`):
    - **Competitive PP, `ranked_score`, `top_scores`, `/api/leaderboard`, `global_rank`, and Bancho beatmap leaderboards** include *only* personal-best ranked plays (`status = 2`) with no unranked mods (`Relax`, `Autoplay`, `Autopilot`, `Cinema`, `Target`, `ScoreV2`) and `verification_status = 'simulated_verified'` for `osu!standard` (`mode = 0`), or `'simulated_verified' | 'structural_only'` for non-standard modes (`Taiko`/`Catch`/`Mania`).
    - Legacy `'unverified'` plays and Relax `'cursor_simulated'` plays remain preserved in `recent_scores`, `total_score`, and `playcount` with `ranking_eligible: false` — never deleted, never reclassified, and never allowed to inflate Standard ranked stats.
  - *Known replay limitations:* beatmap stack offsets (`+8.0px` tolerance), ScoreV1 notelock overlaps, and sub-frame spinner bonus spin precision use conservative tolerances; `Relax` only checks cursor/slider reachability; `Taiko`/`Catch`/`Mania`/`Autopilot` are not frame-simulated; and behavioral heuristics (aim-assist/timewarp/replay-stealing) are not yet implemented.
- **SQLite WAL Concurrency, Backup & Restore:**
  - Score persistence (`save_score_and_update_stats`) and startup stat recalculation (`recalculate_all_ranking_stats`) use `BEGIN IMMEDIATE` transactions with a 5-second `busy_timeout` to avoid SQLite WAL read-to-write upgrade deadlocks under concurrent load.
  - Run `./scripts/backup.sh` to capture a `chmod 700/600` online SQLite WAL snapshot + `.osr` archive (14-day retention) and `./scripts/restore.sh <backup_dir>` to restore with stale WAL/SHM cleanup and `PRAGMA integrity_check;`.
- **Healthcheck, Build Tracking & Testing:** Use `./scripts/healthcheck.sh`, `--version`, or `GET /api/health` to verify the embedded Git commit SHA (`OSU_GIT_COMMIT`), run `cargo test` for the full E2E (`Login → Play → Submit → Replay Validation → PP → Leaderboard → Replay Download`) and concurrent stress suite, and see `deploy/*.service` for `systemd` unit templates.

## In-Game Commands

Send commands in `#osu` (public channels) or via PM to **BanchoBot**:

| Command | Role | Description |
|---|---|---|
| `/np` *(PM to BanchoBot)* | All | Show Star Rating and FC PP (`100% / 99% / 98% / 95%`) for the current beatmap & mods |
| `!np [+mods]` / `!pp [+mods]` | All | Calculate Star Rating and PP for the selected beatmap (e.g., `!np +HDHR`) |
| `!roll [max]` | All | Roll a random number between `1` and `max` (default `100`) |
| `!help` | All | List available commands for your role |
| `!sync` | Admin / Owner | Re-sync the selected beatmap's metadata and status from Bancho mirrors |
| `!rank <status>` | Admin / Owner | Set beatmap status (`ranked`, `approved`, `qualified`, `loved`, `unranked`) |
| `!setrole <user> <role>` | Owner | Assign a user's role (`owner`, `admin`, `mod`, `bat`, `supporter`, `player`) |

## Next Milestones

- Multiplayer lobbies (`Match` packets) and Spectator streaming
- Discord Webhook score notifications
- Automated CI/CD release builds and Docker packaging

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
- **[md5](https://github.com/stainless-steel/md5)** (`0.7.0`) — MD5 digest compatibility for osu!stable client logins
- **[rand_core](https://github.com/rust-random/rand)** (`0.6.4`) — Cryptographic RNG trait (`OsRng`) for password salts
- **[serde](https://github.com/serde-rs/serde)** (`1.0.230`) — Serialization and deserialization framework
- **[serde_json](https://github.com/serde-rs/json)** (`1.0.157`) — JSON parser and serializer
- **[toml](https://github.com/toml-rs/toml)** (`0.8.23`) — TOML parser for `config.toml`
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
