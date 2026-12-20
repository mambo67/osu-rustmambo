# osu!RustMambo — All-in-One osu!stable Private Server in Rust

An all-in-one **osu!stable** private server compiled into a **single binary**:

- **Bancho Protocol Server** (`crates/bancho-protocol`, `crates/server`) — Supports client login, presence (with 252-country Bancho mapping and Cloudflare GeoIP headers), player stats, public/private chat, channels, in-game chat commands (`!help`, `!np`, `!rs`, `!top`, `!stats`, `!with`, `!roll`, `!sync`, `!rank`, `!setrole`), friends (Bancho `FriendAdd`/`FriendRemove` packets, `osu-getfriends.php`, web API), spectator mode (start/stop/frames/cant-spectate packets with an isolated per-host `#spectator` chat), in-game Friends (`v=3`) and Country (`v=4`) leaderboard tabs, medals/achievements, clans with `[TAG]` badges, an optional Discord score-feed webhook, and `BanchoBot` `/np` Star Rating & PP breakdown (`100% / 99% / 98% / 95%`).
- **Score Submission, Replays & osu!direct** (`crates/core`, `crates/server`) — Decrypts Rijndael-256 CBC (`osu!-scoreburgr---------`) score payloads, automatically fetches & caches beatmap metadata and `.osu` files from Bancho mirrors (`catboy.best` / `osu.direct`) with Bancho-accurate ranked statuses, computes PP via **rosu-pp**, saves & serves `.osr` replays (`/web/osu-getreplay.php`), supports in-game **osu!direct** search (`/web/osu-search.php`, `/web/osu-search-set.php`), and recalculates weighted PP and global ranks in real time.
- **Embedded Database & Role System** (`crates/core`) — **SQLite** (`sqlx` with WAL mode and compile-time embedded migrations, including isolated `user_stats_rx` for `osu!standard (RX)`), Argon2id + MD5 authentication, and bitflag roles (`Owner`, `Admin`, `Mod`, `BAT`, `Supporter`, `Player`).
- **Web Server & Embedded React SPA** (`crates/server`, `frontend/`) — **Axum** backend + **React / TypeScript / Vite** frontend bundled directly into the Rust executable via `rust-embed`, featuring `osu!standard` and standalone `osu!standard (RX)` leaderboards, player profiles (`Global Rank: Unranked` when no eligible scores exist), recent verified plays, connection guide, registration/login, and an Owner/Staff control panel.
- **Community & Beatmap Browser** — Public player search (`GET /api/users/search`), a Beatmaps tab (`?view=beatmaps`) backed by `GET /api/beatmaps/search` over locally cached metadata (title/artist/difficulty/mapper search with mode, status and star-range filters, pagination, and per-map score counts), per-beatmap leaderboards (`GET /api/beatmaps/{md5}`) with a friendly "metadata not cached / unsubmitted" state for unknown maps, and custom avatars: uploads (PNG/JPEG/WebP, ≤ 2 MiB) are center-cropped and resized to **256×256 PNG** and served from `GET /a/{id}` for both the web UI and the osu!stable client.

## Project Structure

```text
osu!RustMambo/
├── Cargo.toml
├── Dockerfile               # Multi-stage build (Node 22 + Rust) -> non-root Debian runtime
├── LICENSE
├── SECURITY.md              # Vulnerability reporting policy & scope
├── config.example.toml
├── docker-compose.yml       # Localhost-bound Compose setup with named volume
├── start.sh                 # Helper script to run osu-aio-server + cloudflared
├── crates/
│   ├── bancho-protocol/     # Binary packet reader/writer & Bancho packet codec
│   ├── core/                # Config, Auth, Rijndael-256, SQLite (sqlx + migrations), rosu-pp, replay simulator
│   └── server/              # Axum entrypoint, Bancho, /web/*, beatmap cache, /api/*, E2E/stress tests, rust-embed
├── deploy/                  # systemd unit templates for server and cloudflared
├── scripts/                 # WAL backup/restore, healthcheck, Docker gate, and rollback/preflight helpers
└── frontend/                # React + TypeScript + Vite SPA (built into frontend/dist/)
```

## Prerequisites

- **Rust toolchain** (`rustup` / `cargo` 1.90+)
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

Stats are rebuilt automatically only when the stats schema version changes
(recorded in `server_meta`), so restarts are fast. To force a full stats
rebuild, run `./osu-aio-server --rebuild-stats` (exits after rebuilding).
New passwords must be 8–128 characters.

If using Cloudflare Tunnel, store the token in a file owned by the service user with mode `600` (default: `~/.config/cloudflared/tunnel.token`) and start both the server and tunnel together:

```bash
./start.sh
```

`start.sh` passes the file with `--token-file`, so the token is not exposed in `ps` or `/proc/<pid>/cmdline`. If no token file exists, it falls back to the `TUNNEL_TOKEN` environment variable, which `cloudflared` reads from the environment and which is never placed in argv. Override the path with `CLOUDFLARED_TOKEN_FILE` or `TUNNEL_TOKEN_FILE`.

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

## In-Game Commands

Send commands in `#osu` (public channels) or via PM to **BanchoBot**:

| Command | Role | Description |
|---|---|---|
| `/np` *(PM to BanchoBot)* | All | Show Star Rating and FC PP (`100% / 99% / 98% / 95%`) for the current beatmap & mods |
| `!np [+mods]` / `!pp [+mods]` | All | Calculate Star Rating and PP for the selected beatmap (e.g., `!np +HDHR`) |
| `!rs [user] [rx]` / `!last [user] [rx]` | All | Most recent score (add `rx` for the latest Relax play) |
| `!top [user] [rx]` | All | Top 3 ranking-eligible plays (Vanilla, or Relax with `rx`) |
| `!stats [user] [rx]` | All | Global/country rank, PP, accuracy and playcount (never email) |
| `!with <mods>` | All | Star Rating + FC PP (`100% / 99% / 98% / 95%`) for the last `/np` or selected map with other mods (e.g. `!with HDDT`, `!with NM`) |
| `!roll [max]` | All | Roll a random number between `1` and `max` (default `100`) |
| `!help` | All | List available commands for your role |
| `!sync` | Admin / Owner | Re-sync the selected beatmap's metadata and status from Bancho mirrors |
| `!rank <status>` | Admin / Owner | Set beatmap status (`ranked`, `approved`, `qualified`, `loved`, `unranked`) |
| `!announce <msg\|clear>` | Admin / Owner | Broadcast a live Bancho notification and pin/clear the homepage announcement banner |
| `!setrole <user> <role>` | Owner | Assign a user's role (`owner`, `admin`, `mod`, `bat`, `supporter`, `player`) |

### Spectator Mode

Spectator mode uses the standard Bancho packets (`StartSpectating`/`StopSpectating`/`SpectateFrames` capped at 64 KiB/`CantSpectate`); frames are forwarded to the host's spectators and `#spectator` chat is isolated per host. Medals (First Steps, Perfectionist, Flawless, 100/200/300pp Club, 4★/5★/6★ Clear, Relaxed, Modded) unlock automatically on verified passed scores and show on profiles. The optional Discord score feed (`score_webhook_url_file` + `score_webhook_min_pp` in `config.toml`, see `config.example.toml`) posts embeds for new map #1s and high-PP PBs; the webhook URL is read from a permission-600 file, only `discord.com`/`discordapp.com` webhook URLs are accepted, and the URL is never logged or exposed via the API.

### Multiplayer Lobby

Full osu!stable multiplayer (Bancho v19) runs in memory on the server: lobby listing with masked room passwords (`""` = open, `" "` = protected; the real password is only sent to room members), create/join/part, slot move/lock (locking an occupied slot kicks), ready/not-ready/no-map, team switching, host settings/password changes (resetting Ready), freemods with speed mods on the match, host transfer, invites via `osump://` PM links, and the full gameplay lifecycle (start → load complete → all loaded → skip → score frames with the slot byte forced to the sender's real slot → failed → complete → back to lobby). `#multiplayer` chat is isolated per room and supports the full referee command set (host/admin): `!mp help`, `!mp settings`, `!mp map <beatmap_id>`, `!mp mods <mods|freemod>`, `!mp freemod <on|off>`, `!mp kick <username>`, `!mp start [seconds]` (cancellable countdown), `!mp timer <seconds>`, `!mp aborttimer`, `!mp abort`, `!mp host <username>` and `!mp hostrotate <on|off>` (auto-rotate host after each finished game). Finished games are persisted as **Match History** (`GET /api/matches`, `GET /api/matches/{id}` — scores per game, never room passwords or emails) and shown under the live rooms on the web **Multiplayer** tab.

## Ranking Policy, Anti-Cheat & osu!standard (RX)

### Replay Verification & Ranking Eligibility

- Every submitted replay (`.osr` header or raw osu!stable LZMA stream) is decompressed safely via `lzma-rs` (16 MiB cap) and validated against `bmk` beatmap MD5 (full `.osr` headers also cross-check mode byte, player name, hit counts, score, max combo, and mods; raw LZMA carries no header to cross-check). For `osu!standard` (`simulated_verified`) and standard Relax (`cursor_simulated`) the replay is additionally simulated against the `.osu` file (`rosu-pp` / `rosu-map`) covering **Hit Circles, Slider Heads/Ticks/Repeats/LastTick, Spinners, OD hit windows, achievable combo, and ScoreV1 bounds** (keeping `mod_score_multiplier = 0.0` for `MOD_RELAX` to match real `osu!stable` Relax scoring). Taiko/Catch/Mania replays currently receive only structural verification (`structural_only`: LZMA/.osr structure and frame syntax, plus a submitted-mode vs difficulty-mode check where osu!standard difficulties may convert) with no frame-by-frame simulation.
- Scores record explicit verification tiers (`simulated_verified`, `cursor_simulated`, `structural_only`, `unverified`) and follow strict, ruleset-isolated ranking eligibility policies:
  - **Vanilla Competitive Ranking (`is_score_ranking_eligible`):** Competitive PP, `ranked_score`, `top_scores`, `/api/leaderboard`, `global_rank`, and Bancho rankings include *only* personal-best ranked plays (`status = 2`) with no unranked mods (`Relax`, `Autoplay`, `Autopilot`, `Cinema`, `Target`, `ScoreV2`) and `verification_status = 'simulated_verified'` (currently `osu!standard` `mode = 0`; subsidiary modes `Taiko`/`Catch`/`Mania` are unranked until frame simulation is implemented).
  - **Standalone `osu!standard (RX)` Leaderboard (`is_score_rx_ranking_eligible`, `user_stats_rx`):** Personal-best ranked `osu!standard` plays with `MOD_RELAX` (`mods & 128 != 0`), excluding `Autoplay`/`Autopilot`/`Cinema`/`Target`/`ScoreV2`, and verified via `cursor_simulated` earn `rosu-pp` Relax PP in a dedicated `user_stats_rx` table exposed via `?rx=1` (`/api/leaderboard?mode=0&rx=1`, `/api/users/{id}?mode=0&rx=1`, `/api/scores/recent?rx=1`), keeping Vanilla stats and Bancho Vanilla sessions isolated. RX plays submitted without a replay payload are saved as `'unverified'` history with `ranking_eligible: false` and `0` PP.
  - **Unranked & History Preservation:** Players with zero ranking-eligible scores in a ruleset receive `global_rank: null` (`Unranked`) and are omitted from competitive leaderboards. Legacy `'unverified'` and non-eligible plays remain preserved in `recent_scores` and score history — never deleted, never reclassified, and never allowed to inflate competitive stats.
- **Map Status Rules:** Qualified and Loved maps can retain local personal bests (`pp = 0.0`), while only Ranked and Approved cached maps count toward global rank, competitive PP, ranked score, and eligible activity. Legacy PBs with no cached metadata retain their prior classification until a map is cached. Updating a map's status recalculates the affected players in the same transaction; when a map is promoted to Ranked/Approved (admin panel or `!rank`), a background task recomputes PP from the cached `.osu` for existing scores on that map and refreshes the affected players' Vanilla/RX stats without blocking the admin response.

### osu!standard (RX) Web & In-Game Beatmap Leaderboards

- On the song selection screen in `osu!stable`, select `osu!standard` and enable Relax. The `/web/osu-osz2-getscores.php` request with `m=0` and the Relax bit in `mods` selects the separate RX board (other mods can accompany RX; turning Relax off returns to Vanilla).
- The Mods view (`v=2`) filters stored personal bests by the exact mod combination and does not promote a lower, non-PB play.
- The board orders RX map scores by **`pp DESC, score DESC, id ASC`** (and selects RX personal bests by higher `pp` first, tie-broken by `score`, since `osu!stable` Relax does not scale score with combo or difficulty mods). Vanilla map scores continue ordering by `score DESC, id ASC`.
- The top 50 and the player's own row use the same ranking, even when the player is outside that page (a missing personal best leaves the row blank). Global PP rankings and live Bancho stats are unchanged by opening the board.

### Known Replay Limitations

- Beatmap stack offsets (`+8.0px` tolerance), ScoreV1 notelock overlaps, and sub-frame spinner bonus spin precision use conservative tolerances.
- `Relax` only checks cursor/slider reachability (`cursor_simulated`).
- `Taiko`, `Catch`, `Mania`, and `Autopilot` are not frame-simulated. Subsidiary-mode `structural_only` plays are saved in score history as unranked (excluded from competitive leaderboards and global rank until frame simulation is implemented), because raw LZMA frames cannot be bound to the claimed hit counts/score the way `osu!standard` simulation binds them.
- Behavioral heuristics v1 (`timewarp_cadence`, `duration_shortfall`, `cursor_teleport`, and `replay_stealing` via SHA-256 `replay_hash`) run **flag-only** and feed the Staff Review Queue (`GET /api/admin/flags`) for manual review (download `.osr`, Dismiss, or Restrict User). Scores are never auto-rejected or auto-restricted.

## Web API

All JSON error responses use the shape `{ "error": "..." }`. Public endpoints never expose private account data (such as `email`, password hashes, or session tokens).

### Public endpoints

| Endpoint | Description |
| --- | --- |
| `GET /api/health` | Server status, name, domain, port and embedded Git commit |
| `GET /api/stats` | Online/registered users, total scores and cached beatmaps |
| `GET /api/online` | Players currently online on Bancho |
| `GET /api/leaderboard?mode=0..3&limit=&rx=1&country=TH` | Global leaderboard (`rx=1` selects the isolated osu!standard Relax board). Optional `country` (2 ASCII letters, case-insensitive, otherwise `400`) filters to that country with ranks restarting at 1 |
| `GET /api/scores/recent?limit=&rx=1` | Recent ranking-eligible score activity (each row includes `beatmap_set_id` for cover art, `null` when the map is not cached) |
| `GET /api/scores/{id}` | Full public score detail: player, beatmap metadata, hit counts (`300/100/50/Miss`), mods, grade, accuracy, PP, `rx`, verification tier, `ranking_eligible`, `has_replay` (never `email`; BanchoBot scores and unknown ids return `404`) |
| `GET /api/replays/{score_id}` | Download a stored `.osr` replay |
| `GET /api/users/search?q=&limit=` | Case-insensitive player search (public fields only; BanchoBot excluded) |
| `GET /api/users/{id}?mode=0..3&rx=1` | Public player profile (never `email`), stats, top and recent scores (with `beatmap_set_id`), plus `bio`, `global_rank`, `country_rank` (same eligibility rules, `null` when Unranked), `grade_counts` (`{ssh, ss, sh, s, a}` from best ranking-eligible PBs), `has_banner`, `rank_history` (daily `{day, global_rank, pp, accuracy}` snapshots, last 90 days), `medals` (unlocked achievements) and `clan` (`{id, tag, name}` or `null`) |
| `GET /api/clans` | Clan leaderboard by total member PP (`total_pp DESC, member_count DESC`); `GET /api/leaderboard` and `GET /api/scores/recent` rows also carry `clan_tag` |
| `GET /api/clans/{id}` | Clan detail + members (`clan_role`, `pp`, `online`; never `email`) |
| `GET /api/multiplayer` | Live multiplayer rooms (`has_password` only — never the room `password` or `email`), slots with status/team/user/mods |
| `GET /api/matches` | Recent multiplayer match history (public summary; never room passwords or emails) |
| `GET /api/matches/{id}` | Single multiplayer match detail including per-game scores (never room passwords or emails; `404` if unknown) |
| `GET /api/beatmaps` | Cached beatmap list (used by the Staff panel) |
| `GET /api/beatmaps/search?q=&mode=&status=&min_stars=&max_stars=&sort=&has_scores=&limit=&offset=` | Beatmap browser search over locally cached metadata only (never queries a mirror). `q` matches title/artist/version/creator as a case-insensitive substring (LIKE wildcards are escaped); `mode` is `0..=3`; `status` is `2`=Ranked, `3`=Approved, `4`=Qualified, `5`=Loved, `0`=Pending; `sort` is `default` (scores first, then Ranked → Approved → Qualified → Loved → Pending, then stars), `stars_desc`, `stars_asc`, `bpm_desc`, or `title_asc`; `has_scores=1` (or `true`) keeps only maps with real player scores on this server; `limit` defaults to 24 (clamped to `1..=50`), `offset` defaults to 0. Returns `{ "items": [...], "total": n, "limit": n, "offset": n }`, where each item has the public map fields plus `score_count` (scores stored on this server, excluding BanchoBot) |
| `GET /api/beatmaps/{md5}?mode=0..3&rx=1&limit=` | Beatmap metadata plus its local leaderboard and `difficulties` (all cached difficulties of the same `set_id`, ordered by mode then stars, for the difficulty switcher; `[]` when `set_id <= 0`). Returns `404` when the map is not cached locally (never synced or unsubmitted); this public endpoint deliberately does not fetch from a mirror on demand |
| `GET /a/{id}` | Player avatar image with `X-Content-Type-Options: nosniff` (also served on the `a.` avatar subdomain for osu!stable); falls back to a generated default avatar when none was uploaded |
| `GET /b/{id}` | Custom profile banner image with `X-Content-Type-Options: nosniff`; `404` when the player has no banner (check `has_banner` on the profile first) |

### Authenticated endpoints

Send the web session token as `Authorization: Bearer <token>`.

| Endpoint | Auth | Description |
| --- | --- | --- |
| `POST /api/auth/register` | — | Register an account and receive a session token (requires `invite_code` when `require_invite = true`) |
| `POST /api/auth/login` | — | Log in and receive a session token |
| `POST /api/auth/reset-password` | — | Consume a single-use admin-issued reset token (`new_password` 8–128 chars, rate-limited); revokes all web sessions and disconnects Bancho |
| `GET /api/auth/me` | User | Current account (includes the account's own email) |
| `POST /api/auth/logout` | User | Invalidate the current session token |
| `POST /api/users/me/avatar` | User | Upload a custom avatar (multipart field `avatar` or raw body). Accepts PNG/JPEG/WebP up to 2 MiB; the image is decoded with allocation/dimension limits, center-cropped to a square, resized to **256×256**, encoded as **PNG** (preserving transparency) and stored atomically. Returns a versioned `avatar_url` |
| `DELETE /api/users/me/avatar` | User | Remove the custom avatar and return to the default |
| `POST /api/users/me/banner` | User | Upload a custom profile banner (multipart field `banner` or raw body). Accepts PNG/JPEG/WebP up to 4 MiB; decoded with allocation/dimension limits, center-cropped, resized to **1200×320**, encoded as **PNG** and stored atomically under `data/banners/` (included in backup snapshots). Returns a versioned `banner_url` |
| `DELETE /api/users/me/banner` | User | Remove the custom profile banner |
| `PATCH /api/users/me/profile` | User | Edit own `bio` (plain text, ≤ 500 chars, no control characters except newlines) and/or `country` (2-letter code, not `XX`); syncs the Bancho session country when online |
| `POST /api/users/me/password` | User | Change password (`current_password` verified, `new_password` 8–128 chars, rate-limited); revokes the account's other web sessions and disconnects any active Bancho session |
| `GET /api/users/me/friends` | User | Own friends (`id`, `username`, `country`, `role`, `online`, `mutual`; never `email`) |
| `POST /api/users/{id}/friend` | User | Add a friend; syncs the Bancho `FriendsList` packet when online. Returns `{ok, friend: true, mutual}` |
| `DELETE /api/users/{id}/friend` | User | Remove a friend; syncs Bancho when online. Returns `{ok, friend: false, mutual: false}` |
| `POST /api/clans` | User | Create a clan (`name` 3–24 chars, `tag` 2–6 ASCII alphanumeric, `description` ≤ 200); creator becomes owner. `409` when name/tag is taken or already in a clan |
| `POST /api/clans/{id}/join` | User | Join a clan (`404` missing, `409` already in a clan) |
| `POST /api/clans/leave` | User | Leave current clan; owner transfers to earliest member, last member deletes the clan |
| `DELETE /api/clans/{id}` | User | Disband own clan (owner only, `403` otherwise) |
| `POST /api/beatmaps/{md5}/rank-request` | User | Request Ranked (`2`) or Loved (`5`) status for a cached beatmap (`note` ≤ 140 chars; rate-limited 5/min/user; `409` if already pending) |
| `POST /api/beatmaps/sync?md5=` | Admin/Owner | Re-sync one beatmap (with `md5`) or all cached beatmaps from the Bancho mirrors |
| `GET /api/admin/rank-requests` | Admin/Owner | List beatmap rank requests (`status=pending` or `all`, `limit` 1..=100) |
| `POST /api/admin/rank-requests/{id}/resolve` | Admin/Owner | Approve (updates map status, records audit log, triggers PP recalc for Ranked/Approved) or reject a rank request |
| `GET /api/admin/flags` | Admin/Owner | List flag-only anti-cheat heuristic flags (`status=pending` or `all`, `limit` 1..=100) for manual review |
| `POST /api/admin/flags/{id}/resolve` | Admin/Owner | Dismiss a flag or restrict the flagged player (blocks BanchoBot/self/Owner; audited; kicks active sessions) |
| `GET /api/admin/users` | Admin/Owner | List accounts for the Staff panel |
| `PATCH /api/admin/users/{id}/role` | Owner | Change a user's role |
| `PATCH /api/admin/users/{id}/restrict` | Admin/Owner | Restrict or unrestrict a player (cannot target BanchoBot, yourself, or Owners); kicks active Bancho/multiplayer/spectator sessions |
| `GET /api/admin/audit` | Admin/Owner | List recent admin audit log entries (role changes, restrict/unrestrict, beatmap status overrides) |
| `POST /api/admin/users/{id}/reset-token` | Admin/Owner | Issue a single-use 1-hour password reset token for a user (disallows BanchoBot; Admins cannot reset Admins/Owners; audited) |
| `PUT /api/admin/announcement` | Admin/Owner | Set (`message`) or clear (`null`/empty) the live homepage announcement banner and broadcast via Bancho (audited) |
| `POST /api/admin/invites` | Admin/Owner | Create an invite code (`max_uses` 1..=100, `expires_in_hours` 1..=720; audited) |
| `GET /api/admin/invites` | Admin/Owner | List invite codes and their usage/revocation status |
| `DELETE /api/admin/invites/{code}` | Admin/Owner | Revoke an invite code (audited) |
| `PATCH /api/admin/beatmaps/{md5}/status` | Admin/Owner | Override a cached beatmap's ranked status |

### Mirror negative cache

Beatmap lookups that do reach the Bancho mirrors (score submission, osu!direct, in-game `!np`, admin sync) use a negative cache so repeated misses do not hammer the mirrors: when every mirror explicitly answers **404/410**, the miss is cached for **15 minutes**; transient failures (timeouts, 5xx, network errors) are cached for only **30 seconds**. An explicit re-sync — the in-game `!sync` command or `POST /api/beatmaps/sync` — bypasses the negative cache and always re-queries the mirrors, and a successful fetch evicts the cached miss.

## Security, Backup & Operations

See [SECURITY.md](SECURITY.md) for reporting vulnerabilities.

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

## Continuous Integration

The `.github/workflows/ci.yml` workflow is configured to run on pushes to `main`, pull requests targeting `main`, and manual dispatches. It uses GitHub-hosted Ubuntu runners and `contents: read` permissions only.

- **Frontend job:** installs with `npm ci`, runs `npm test`, type-checks with `npx tsc --noEmit -p tsconfig.json`, builds `frontend/dist`, and uploads the result for `rust-embed`.
- **Rust job:** downloads the frontend artifact, verifies version consistency, runs `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, and `cargo build --release --locked --bin osu-aio-server`.
- The Rust job then runs the frontend integration suite with `scripts/ci-integration.sh` and a real-binary backup/restore drill against a temporary loopback server.
- **Docker job (`ubuntu-24.04`):** runs the workflow mock suite (`python3 -B scripts/test-docker-workflow.py`) and `scripts/docker-runtime-gate.sh` (builds the image once, tests health/commit, non-root user, registration, avatar/banner/replay persistence across restart and container recreation, graceful shutdown, and offline SQLite/migration-ledger verification; never pushes).
- **Supply chain (`audit` / `msrv` / Dependabot):** runs `cargo audit`, checks MSRV (`1.90.0`) against `frontend-dist`, and keeps Cargo, npm, and GitHub Actions updated weekly via `.github/dependabot.yml`.

CI does not use production secrets, the production VPS, or the production database. The workflow results should be checked in the GitHub Actions run; a local pass does not by itself prove the hosted workflow passed.

### Local Development Checks

Run the same high-level checks locally before opening a pull request:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked --bin osu-aio-server

cd frontend
npm ci
npm test
npx tsc --noEmit -p tsconfig.json
npm run build
```

Build the frontend before a Rust release build because `rust-embed` reads `frontend/dist` during compilation. If the Cargo cache contains an older server build, `cargo clean -p osu-aio-server` forces the embedded assets to be refreshed.

## Integration Testing

`frontend/tests/integration/api.integration.ts` covers dashboard loading, legacy HTML fallback handling, profiles in all four modes, Vanilla/RX leaderboard isolation, registration/login/logout, session errors, staff authorization, privacy keys, API 404 handling, and SPA fallback.

The production endpoint is **not** used by the automated test. The compatibility test runs against an in-process legacy fixture, and the main API test runs against `SANDBOX_API_BASE`.

```bash
SERVER_BIN=target/release/osu-aio-server scripts/ci-integration.sh
```

`scripts/ci-integration.sh` creates its own temporary directory, SQLite database, and `config.toml`, waits for `/api/health` instead of sleeping, and fails if any test is skipped or fails. It can also be run manually against a sandbox server:

```bash
cd frontend
SANDBOX_API_BASE=http://127.0.0.1:18080 npm run test:integration
```

## Release Process

Release tags must use `vX.Y.Z` or a prerelease form such as `vX.Y.Z-rc.1`. Before a tag is pushed, the workspace version in `Cargo.toml`, the locked workspace versions in `Cargo.lock`, `frontend/package.json`, and `frontend/package-lock.json` must all match:

```bash
bash scripts/check-version-consistency.sh v0.4.6
```

The `.github/workflows/release.yml` workflow:

1. Resolves the requested tag, validates its format, and supports both annotated and lightweight tags.
2. Checks out the tag itself, verifies `HEAD` is the tag's commit, and checks version consistency before building.
3. Builds on **Ubuntu 22.04** with the resolved commit SHA embedded through `OSU_GIT_COMMIT`.
4. Verifies `--version`, the embedded commit, `file`, `readelf --version-info`, the maximum required GLIBC symbol, a temporary migration, `/api/health`, SPA assets, API 404 fallback, SPA fallback, and the public community endpoints (player/beatmap search, unknown-beatmap 404, avatar `nosniff`, and unauthenticated avatar-upload 401) — all offline against the temporary loopback server.
5. Verifies the packaged archive on **Ubuntu 24.04** before publishing.
6. Rechecks that the tag still points to the verified commit, verifies checksums again, and only then publishes the GitHub Release.
7. Refuses to overwrite an existing release unless a manual dispatch explicitly sets `overwrite=true`.
8. Builds the Docker image on **Ubuntu 24.04** through `scripts/docker-runtime-gate.sh` and, only if the gate passes, logs in to GHCR and publishes that exact verified image ID via `scripts/docker-publish-tested.sh` (skipping `:latest` for prereleases).

### Manual Release Dispatch

Use an existing tag; the workflow does not create tags. Manual dispatch requires a tag that includes the release verification scripts (`v0.1.2` onward; earlier tags `v0.1.0` and `v0.1.1` predate them):

```bash
gh workflow run release.yml -f tag=v0.4.6
```

To intentionally replace an existing release, add `-f overwrite=true`. Leave it unset for a normal release. The workflow re-checks the tag and commit immediately before publishing.

## Supported Linux / GLIBC Compatibility

Release binaries are built on Ubuntu 22.04 and are expected to require GLIBC 2.35 at most, which covers Ubuntu 22.04, Ubuntu 24.04 (GLIBC 2.39), and Debian 12. The release workflow fails if the maximum required `GLIBC_*` symbol exceeds 2.35 and then verifies the packaged binary again on Ubuntu 24.04.

Do not switch release builds back to `ubuntu-latest` without new compatibility evidence, because older releases built there required GLIBC 2.43 and could not run on Ubuntu 24.04.

## Artifact Checksum Verification

Each release archive contains a `SHA256SUMS` file for its files, and the `.tar.gz` has its own outer `SHA256SUMS` in the release assets:

Download both the `.tar.gz` and the release `SHA256SUMS` asset, then verify the archive before extracting it:

```bash
sha256sum -c SHA256SUMS
tar -xzf osu-rustmambo-v0.4.6-linux-x86_64.tar.gz
cd osu-rustmambo-v0.4.6-linux-x86_64
sha256sum -c SHA256SUMS
./osu-aio-server --version
```

Also compare the archive digest shown in the release notes with the downloaded file.

## Release Package Contents

The Linux release archive contains:

- `osu-aio-server`
- `config.example.toml`
- `README.md`
- `LICENSE`
- `SHA256SUMS`
- `scripts/backup.sh`
- `scripts/restore.sh`
- `scripts/snapshot.py`
- `scripts/healthcheck.sh`
- `deploy/osu-rustmambo.service`
- `deploy/cloudflared-osu-rustmambo.service`

Production-only files such as `config.toml`, `.env`, tokens, databases, `data/`, `backups/`, `rollback/`, logs, `node_modules/`, and `.git/` are deliberately excluded.

The bundled systemd templates assume the extracted package is installed at `/opt/osu-rustmambo` with the binary at `/opt/osu-rustmambo/osu-aio-server`. Adjust `WorkingDirectory`, `ExecStart`, and `User` if you install it elsewhere; the release package does not include a real `config.toml`. Store the tunnel token at `/home/YOUR_USER/.config/cloudflared/tunnel.token` with mode `600` (or change the path in the unit and in `start.sh`). The units use `--token-file`; never use `--token`, because process arguments are visible to other local users and may be captured by logs.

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

## Next Milestones

- (none currently)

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
