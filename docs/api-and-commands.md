# Commands, Ranking Policy & Web API

Back to [README](../README.md).

## In-Game Commands

Open **Commands** or visit `/commands` for a searchable reference. Search by command, alias or example, then copy the example and edit it before sending it in game. The guide uses the signed-in account's privileges. Bancho checks permissions again when a command runs, including room and clan roles.

Send commands in `#osu` (public channels), `#multiplayer`, `#spectator`, or via PM to **BanchoBot** (Akatsuki `bancho.py` command parity, zero DB migration):

### User Commands

| Command | Aliases | Role | Description |
| --- | --- | --- | --- |
| `!help` | `!`, `!h` | All | Show categorized commands available for your live privileges (hidden) |
| `/np` *(PM to BanchoBot)* | — | All | Show Star Rating and FC PP (`100% / 99% / 98% / 95%`) and record map for `!with`/`!request`/`!map` |
| `!np [+mods]` | `!pp` | All | Calculate Star Rating and PP breakdown for the selected beatmap |
| `!with <acc/nmiss/combo/mods ...>` | `!w` | All | Custom PP calculation for `/np` (e.g. `!with 98.5% 1m 450x HDDT`, or `!with HDDT` for FC breakdown) |
| `!recent [user] [rx]` | `!rs`, `!last`, `!r` | All | Most recent score (add `rx` for latest Relax play; hides restricted non-self players) |
| `!top <mode> [user]` / `!top [user] [rx]` | — | All | Top 10 plays by Akatsuki mode (`vn!std`, `vn!taiko`, `vn!catch`, `vn!mania`, `rx!std`) or legacy top 3 |
| `!stats [user] [rx]` | — | All | Global/country rank, PP, accuracy, and playcount (never email) |
| `!maplink` | `!bloodcat`, `!beatconnect`, `!chimu`, `!q` | All | Download link for current map (priority: multiplayer → spectator → last `/np`) |
| `!request` | `!req` | All | Submit a beatmap rank request for the last `/np` pending map |
| `!roll [max]` | — | All | Roll a random number between `1` and `max` (default `100`, max `32767`; `0` returns `Roll what?`) |
| `!block <user>` / `!unblock <user>` | — | All | Block or unblock private messages from a player for the current session (hidden) |
| `!reconnect [user]` | — | All (Admin for others) | Send `Restart(0)` and reconnect cleanly |
| `!changename <new_name>` | — | Supporter+ | Change username atomically (Akatsuki validation, audit log, reconnect; hidden) |
| `!server` | — | All | Server version, uptime, online count, total users, beatmaps, and scores |

### Staff Commands (live DB fail-closed auth; hidden except `!map`/`!sync`/`!rank`)

| Command | Aliases | Role | Description |
| --- | --- | --- | --- |
| `!requests` | `!reqs` | Nominator (BAT)+ | List pending beatmap rank requests |
| `!map <rank\|approved\|qualified\|love\|unrank> <map\|set>` | — | Nominator (BAT)+ | Update a single beatmap or whole beatmapset status, resolve pending requests, and trigger PP recalc |
| `!sync` | — | Admin / Owner | Re-sync the selected beatmap's metadata and status from Bancho mirrors |
| `!rank <status>` | — | Admin / Owner | Set selected beatmap status (`ranked`, `approved`, `qualified`, `loved`, `unranked`) |
| `!user [name]` | `!u` | Admin / Owner | Inspect player summary (privileges, clan, channels, match, spectating, last `/np`; never email) |
| `!restrict <name> <reason>` / `!unrestrict <name> <reason>` | — | Admin / Owner | Restrict/unrestrict with Akatsuki shorthand reasons (`aa`, `cc`, `3p`, `rx`, `tw`, `au`), audited + session reset |
| `!alert <msg>` | — | Admin / Owner | Broadcast a live Bancho notification to all online players (audited) |
| `!alertuser <name> <msg>` | `!alertu` | Admin / Owner | Send a live Bancho notification to one online player (audited) |
| `!announce <msg\|clear>` | — | Admin / Owner | Broadcast a live Bancho notification and pin/clear the homepage announcement banner |
| `!recalc [all]` | — | Owner | Recalculate PP for the last `/np` ranked map or queue server-wide bulk recalculation (`!recalc all`) |
| `!addpriv <name> <priv...>` / `!rmpriv <name> <priv...>` | — | Owner | Add or remove privilege bits (`player`, `supporter`, `bat`/`nominator`, `mod`, `developer`, `admin`, `owner`) atomically |
| `!setrole <user> <role>` | — | Owner | Assign a user's role (`owner`, `admin`, `mod`, `bat`, `supporter`, `player`) |
| `!stealth` | — | Owner | Toggle owner stealth visibility against non-staff players |
| `!debug` | — | Owner | Toggle debug flag and display safe server counters |

### Clan Commands (`!clan`)

| Command | Aliases | Role | Description |
| --- | --- | --- | --- |
| `!clan help` | `h` | All | Show clan command help |
| `!clan create <tag> <name>` | `c` | All | Create a clan (`tag` 2–6 ASCII alphanumeric, `name` 3–24 chars) |
| `!clan disband [tag]` | `delete`, `d` | Owner / Staff | Disband your own clan (or any clan by tag as Admin/Owner) |
| `!clan transfer <username>` | `t` | Clan Owner | Transfer clan ownership to another member |
| `!clan info <tag>` | `i` | All | Show clan details and members (restricted non-self members hidden from non-staff) |
| `!clan join <tag>` | — | All | Join an existing clan |
| `!clan leave` | — | All | Leave your current clan (owners with members must transfer or disband first) |
| `!clan list [page]` | `l` | All | List clans paginated (25 per page) |

### Spectator Mode

Spectator mode uses the standard Bancho packets (`StartSpectating`/`StopSpectating`/`SpectateFrames` capped at 64 KiB/`CantSpectate`); frames are forwarded to the host's spectators and `#spectator` chat is isolated per host. Medals (First Steps, Perfectionist, Flawless, 100/200/300pp Club, 4★/5★/6★ Clear, Relaxed, Modded) unlock automatically on verified passed scores and show on profiles. The optional Discord score feed (`score_webhook_url_file` + `score_webhook_min_pp` in `config.toml`, see `config.example.toml`) posts embeds for new map #1s and high-PP PBs; the webhook URL is read from a permission-600 file, only `discord.com`/`discordapp.com` webhook URLs are accepted, and the URL is never logged or exposed via the API.

### Multiplayer Lobby

A scheduled start (`!mp start 30`) and a reminder (`!mp timer 30`) can run independently. Cancel the start with `!mp start cancel` and the reminder with `!mp aborttimer`. Starting a game immediately or transferring the host cancels a pending start. An aborted round cannot restart from its old countdown.

For `!mp condition acc`, scrims use the room's ruleset and the same hit weights as submitted scores. Failed players and missing judgements contribute zero. If a player disconnects before finishing an active scrim, their partial score does not count. When the last unfinished player leaves, the remaining room gets one round result.

The existing `!mp condition pp` flag does not calculate PP for scrim results. Use score, accuracy, combo or ScoreV2 for now.

Full osu!stable multiplayer (Bancho v19) runs in memory on the server: lobby listing with masked room passwords (`""` = open, `" "` = protected; the real password is only sent to room members), create/join/part, slot move/lock (locking an occupied slot kicks), ready/not-ready/no-map, team switching, host settings/password changes (resetting Ready), freemods with speed mods on the match, host transfer, invites via `osump://` PM links, and the full gameplay lifecycle (start → load complete → all loaded → skip → score frames with the slot byte forced to the sender's real slot → failed → complete → back to lobby). `#multiplayer` chat is isolated per room and supports the full Akatsuki `!mp` referee command set (host, room referee, or active Admin/Owner): `!mp help` (`h`), `!mp settings`, `!mp map <beatmap_id>`, `!mp mods <mods|freemod>`, `!mp freemods <on|off>` (`freemod`, `fm`, `fmods`), `!mp start [seconds|force|cancel]` (`st`, `f`, `c`), `!mp abort` (`a`, sends `MatchAbort`), `!mp timer <seconds>`, `!mp aborttimer`, `!mp host <username>`, `!mp kick <username>`, `!mp hostrotate <on|off>`, `!mp randpw`, `!mp invite <username>` (`inv`), `!mp addref <username>`, `!mp rmref <username>`, `!mp listref`, `!mp lock`, `!mp unlock`, `!mp teams <ffa|tag|teams|tag-teams>`, `!mp condition <score|acc|combo|scorev2|pp>` (`cond`), `!mp scrim <bo#>` (`autoref`), `!mp endscrim` (`end`), `!mp rematch` (`rm`), and Admin/Owner-only `!mp force <username>` (`f`, hidden). Finished games are persisted as **Match History** (`GET /api/matches`, `GET /api/matches/{id}` — scores per game, never room passwords or emails) and shown under the live rooms on the web **Multiplayer** tab.

## Ranking Policy, Anti-Cheat & osu!standard (RX)

### Replay Verification & Ranking Eligibility

- Every submitted replay (`.osr` header or raw osu!stable LZMA stream) is decompressed safely via `lzma-rs` (16 MiB cap) and validated against `bmk` beatmap MD5 (full `.osr` headers also cross-check mode byte, player name, hit counts, score, max combo, and mods; raw LZMA carries no header to cross-check). All four native modes are simulated against the cached `.osu` file (`rosu-pp` / `rosu-map`) to earn `simulated_verified`: **osu!standard** (circles, slider heads/ticks/repeats/LastTick, spinners, OD hit windows, combo, ScoreV1 bounds; `MOD_RELAX` uses `cursor_simulated` with `mod_score_multiplier = 0.0`), **osu!taiko** (Don/Kat key rising edges and OD hit windows), **osu!catch** (catcher X reach across fruits and juice stream droplets/repeats/tail), and **osu!mania** (column bitmask rising edges, mirror mod, and hold notes). Converted `osu!standard` diffs played in another mode, `Autopilot`, and empty inputs receive structural verification only (`structural_only`).
- Scores record explicit verification tiers (`simulated_verified`, `cursor_simulated`, `structural_only`, `unverified`) and follow strict, ruleset-isolated ranking eligibility policies:
  - **Vanilla Competitive Ranking (`is_score_ranking_eligible`):** Competitive PP, `ranked_score`, `top_scores`, `/api/leaderboard`, `global_rank`, and Bancho rankings include *only* personal-best ranked plays (`status = 2`) with no unranked mods (`Relax`, `Autoplay`, `Autopilot`, `Cinema`, `Target`, `ScoreV2`) and `verification_status = 'simulated_verified'` (native `osu!standard`, `osu!taiko`, `osu!catch`, and `osu!mania`).
  - **Standalone `osu!standard (RX)` Leaderboard (`is_score_rx_ranking_eligible`, `user_stats_rx`):** Personal-best ranked `osu!standard` plays with `MOD_RELAX` (`mods & 128 != 0`), excluding `Autoplay`/`Autopilot`/`Cinema`/`Target`/`ScoreV2`, and verified via `cursor_simulated` earn `akatsuki-pp` `osu_2019` Relax PP in a dedicated `user_stats_rx` table exposed via `?rx=1` (`/api/leaderboard?mode=0&rx=1`, `/api/users/{id}?mode=0&rx=1`, `/api/scores/recent?rx=1`), keeping Vanilla stats and Bancho Vanilla sessions isolated. RX plays submitted without a replay payload are saved as `'unverified'` history with `ranking_eligible: false` and `0` PP.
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
- `Autopilot` and converted `osu!standard` beatmaps played in another mode are not frame-simulated; `structural_only` plays remain in score history as unranked (excluded from competitive leaderboards and global rank).
- In `osu!catch`, tiny droplets (`count_50`) and banana showers are not simulated; anti-tamper checks compare caught fruits and droplets (`count_300 + count_100`) and combo.
- In `osu!taiko`, drumrolls and swells do not contribute to simulated `300`/`100`/`miss` or combo.
- Behavioral heuristics v2 (`timewarp_cadence`, `duration_shortfall`, `cursor_teleport`, and `replay_stealing` via SHA-256 `replay_hash`) run **flag-only** and feed the Staff Review Queue (`GET /api/admin/flags`) for manual review (download `.osr`, Dismiss, or Restrict User). Flags never trigger automatic rejection or restriction.
  - `timewarp_cadence` separates steady-state cursor ticks (`keys == prev.keys`) from key-edge bursts to avoid false positives on dense Mania/Taiko DT chords; it flags extreme cadence (`<2.0ms`, `high`) across modes `0..=3`, realistic osu!standard timewarp (`<13.5ms` wall-clock over `>=120` steady frames, `medium`), and osu!standard key-toggle spam evasion (`<2.0ms` over `>=80` positive deltas, `high`).
  - `duration_shortfall` checks passed native plays across modes `0..=3` using object end times (including osu!standard spinners/sliders and Mania hold notes; Taiko swells conservatively use `start_time`), while converted beatmaps and Autopilot (`span = None`) remain exempt.
  - `cursor_teleport` checks osu!standard (`mode == 0`) excluding TouchDevice (`MOD_TD`, bit `4`), scales `dt` by clock rate (`DT`/`NC` `1.5×`, `HT` `0.75×`), and catches instant `dt == 0` teleports (`0 <= dt / rate <= 4.0ms`, distance `>=240px`, `n >= 3`).
  - The first score ID for the same map and nonempty replay hash identifies the original submitter across Vanilla and RX. Only later submissions by other users receive a replay reuse flag. The score, statistics, medals and pending flags commit together. If evidence storage fails, the request returns HTTP 500 and the transaction rolls back. Retrying a committed submission restores missing evidence without duplicating flags or reopening reviewed cases. Startup recovery applies the same first-submitter rule to missing replay flags. Existing flags remain available for staff review.

#### Detection coverage & staff policy

- Frame simulation blocks clearly invalid or impossible plays (mismatched hit counts, impossible combos, missing inputs, or forged replay metadata).
- Heuristics v2 are **triage signals, not proof**: subtle human-like aim assist, small timing manipulations within tolerance, or external hardware assists cannot be reliably detected automatically.
- A flag does not prove cheating, and the absence of flags does not guarantee a score is legitimate. Staff should review the actual replay (starting from `high` severity flags) and use human judgment before restricting an account. Automatic banning is intentionally disabled.

### Owner PP dashboard

Open **PP recalculation** above the Owner Control Panel. Confirm **Recalculate all** to rebuild eligible scores. Downloading missing beatmap files from configured mirrors is opt-in. Cancelling stops before the next beatmap and keeps committed updates. Closing the browser does not stop a dashboard job.

The dashboard, in-game `!recalc all` and synchronous bulk endpoint share one server-wide guard. A second bulk start returns `409`. Only dashboard jobs can be cancelled from the web. Offline maintenance is separate.

Each map is checked against its stored MD5 before recalculation. A mismatch leaves PP unchanged and counts as a failed map. The job status includes mismatch_count and mismatch (up to 50 map IDs). Restore the matching file before retrying. Daily rank history is refreshed after all affected player statistics have been updated.

**Retry failed** and **Retry missing** use the server's pending map lists and recheck ranking eligibility. The page shows up to 50 IDs per list. A retry considers the full list and preserves the other category. A new full run or a server restart resets the lists. Run summaries remain in the audit log. An interrupted process does not resume unfinished work automatically.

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
| `GET /api/scores/stream` | Server-Sent Events (SSE) live score feed (keep-alive every 15s, bounded broadcast buffer) |
| `GET /api/scores/{id}` | Full public score detail: player, beatmap metadata, hit counts (`300/100/50/Miss`), mods, grade, accuracy, PP, `rx`, verification tier, `ranking_eligible`, `has_replay` (never `email`; BanchoBot scores and unknown ids return `404`) |
| `GET /api/replays/{score_id}` | Download a stored `.osr` replay |
| `GET /api/replays/{score_id}/data` | Decoded 4-mode replay viewer JSON payload (metadata, hit objects incl. `hit_sound` and Mania `hold` notes with `end_time`, `key_count`, `catcher_width`, frames capped at 60,000 + `truncated`; restricted players require staff auth) |
| `GET /metrics` | Prometheus metrics endpoint (requires staff Bearer session or `metrics_token_file` constant-time token) |
| `GET /api/users/search?q=&limit=` | Case-insensitive player search (public fields only; BanchoBot excluded) |
| `GET /api/users/{id}?mode=0..3&rx=1` | Public player profile (never `email`), stats, top and recent scores (with `beatmap_set_id`), plus `bio`, `global_rank`, `country_rank` (same eligibility rules, `null` when Unranked), `grade_counts` (`{ssh, ss, sh, s, a}` from best ranking-eligible PBs), `has_banner`, `rank_history` (daily `{day, global_rank, pp, accuracy}` snapshots, last 90 days), `medals` (unlocked achievements) and `clan` (`{id, tag, name}` or `null`) |
| `GET /api/clans` | Clan leaderboard by total member PP (`total_pp DESC, member_count DESC`); `GET /api/leaderboard` and `GET /api/scores/recent` rows also carry `clan_tag` |
| `GET /api/clans/{id}` | Clan detail + members (`clan_role`, `pp`, `online`; never `email`) |
| `GET /api/multiplayer` | Live multiplayer rooms (`has_password` only — never the room `password` or `email`), slots with status/team/user/mods |
| `GET /api/matches` | Recent multiplayer match history (public summary; never room passwords or emails) |
| `GET /api/matches/{id}` | Single multiplayer match detail including paginated per-game scores (`?limit=50&after_game_id=&offset=0`, `limit` clamped to `1..=100`). Returns existing match fields plus `limit`, `has_more`, and `next_after_game_id` (`game_count` is always the total games in the match; never room passwords or emails; `404` if unknown) |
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
| `GET /api/users/me/export` | User | Download sanitized account JSON export (`profile`, `stats`, `rx_stats`, deduplicated `scores`, `medals`, `clan`, `rank_history`, `friends`, `match_scores`, `rank_requests`) |
| `DELETE /api/users/me` | User | Self-delete account (`password` + `confirm_username` verified; blocks BanchoBot, Owner, and restricted accounts) |
| `GET /api/users/me/friends` | User | Own friends (`id`, `username`, `country`, `role`, `online`, `mutual`; never `email`) |
| `POST /api/users/{id}/friend` | User | Add a friend; syncs the Bancho `FriendsList` packet when online. Returns `{ok, friend: true, mutual}` |
| `DELETE /api/users/{id}/friend` | User | Remove a friend; syncs Bancho when online. Returns `{ok, friend: false, mutual: false}` |
| `POST /api/clans` | User | Create a clan (`name` 3–24 chars, `tag` 2–6 ASCII alphanumeric, `description` ≤ 200); creator becomes owner. `409` when name/tag is taken or already in a clan |
| `POST /api/clans/{id}/join` | User | Join a clan (`404` missing, `409` already in a clan) |
| `POST /api/clans/leave` | User | Leave current clan; owner transfers to earliest member, last member deletes the clan |
| `DELETE /api/clans/{id}` | User | Disband own clan (owner only, `403` otherwise) |
| `POST /api/beatmaps/{md5}/rank-request` | User | Request Ranked (`2`) or Loved (`5`) status for a cached beatmap (`note` ≤ 140 chars; rate-limited 5/min/user; `409` if already pending) |
| `POST /api/beatmaps/sync?md5=` | Admin/Owner | Re-sync one beatmap (with `md5`) or all cached beatmaps from the Bancho mirrors. Bulk responses include `selected`, `synced` and `skipped`. HTTP 409 cancels the entire batch if a fetched map changed status while waiting for mirrors. |
| `POST /api/admin/scores/reverify` | Admin/Owner | Re-simulate legacy passed `structural_only` native Taiko/Catch/Mania scores against locally cached `.osu` and stored `.osr` files, promoting passing scores to `simulated_verified`, recomputing Ranked/Approved PP, refreshing PBs/stats, and recording an audit row. Optional JSON `{mode: 1|2|3, limit: 1..=2000}`; returns `409` while another run is active |
| `GET /api/admin/pp-jobs` | Owner | Latest online run, processed and total counts, active beatmap ID, outcome totals and pending retry lists. Returns `job: null` before the first run. |
| `POST /api/admin/pp-jobs` | Owner | Start a background run with `{}`. Returns `202` with the job ID. Optional `fetch_missing` defaults to false. To retry a subset, send `{"job_id":"…","retry":"failed"}` or use `"missing"`. |
| `POST /api/admin/pp-jobs/{id}/cancel` | Owner | Stop a dashboard run after the current beatmap. A stale ID, a finished job or a non-dashboard run returns `409`. |
| `GET /api/admin/pp-jobs/history` | Owner | Last ten bulk run summaries from the database audit log, newest first. |
| `POST /api/admin/recalculate-all-pp` | Owner | Recompute PP across all Ranked/Approved beatmaps with eligible scores using the Akatsuki-parity calculators (Vanilla `rosu-pp` v4 classic stable with `legacy_total_score` + mode conversion, Standard Relax `akatsuki-pp` `osu_2019`, other Relax/Autopilot `akatsuki-pp`). Optional JSON `{fetch_missing: false\|true}`; fails closed if the start audit log write fails, updates each beatmap atomically without holding DB write locks during CPU calculation, separates `maps_skipped_inflight` from `maps_skipped_status_changed`, records a completion audit row, and returns `409` while another bulk run is active. Also available offline via `--recalc-all-pp` |
| `GET /api/admin/rank-requests` | Admin/Owner | List beatmap rank requests (`status=pending` or `all`, `limit` 1..=100) |
| `POST /api/admin/rank-requests/{id}/resolve` | Admin/Owner | Approve (updates map status, records audit log, triggers PP recalc for Ranked/Approved) or reject a rank request |
| `GET /api/admin/flags` | Admin/Owner | List flag-only anti-cheat heuristic flags (`status=pending` or `all`, `limit` 1..=100) for manual review |
| `POST /api/admin/flags/{id}/resolve` | Admin/Owner | Dismiss a flag or restrict the flagged player (blocks BanchoBot/self/Owner; audited; kicks active sessions) |
| `GET /api/admin/users` | Admin/Owner | Paginated user listing (`{items, total, page, limit, offset, total_pages}`) for the Staff panel with optional `q` (username or `#id`), `role`, `restricted`, `page`, `limit` (`1..=100`, default `25`), and `offset` filters; omits `email` and `bio` and returns `Cache-Control: private, no-store` |
| `GET /api/admin/users/{id}` | Admin/Owner | Private detail lookup for a single non-bot account including `email` and `bio` with `Cache-Control: private, no-store` |
| `PATCH /api/admin/users/{id}/role` | Owner | Change a user's role |
| `PATCH /api/admin/users/{id}/restrict` | Admin/Owner | Restrict or unrestrict a player (cannot target BanchoBot, yourself, or Owners); kicks active Bancho/multiplayer/spectator sessions |
| `GET /api/admin/audit` | Admin/Owner | List recent admin audit log entries (`Cache-Control: private, no-store`; invite codes and reset tokens are redacted to deterministic `sha256:<12>` refs) |
| `POST /api/admin/users/{id}/reset-token` | Admin/Owner | Issue a single-use 1-hour password reset token for a user (disallows BanchoBot; Admins cannot reset Admins/Owners; atomic with redacted audit log; `private, no-store`) |
| `PUT /api/admin/announcement` | Admin/Owner | Set (`message`) or clear (`null`/empty) the live homepage announcement banner and broadcast via Bancho only after atomic DB + audit commit |
| `POST /api/admin/invites` | Admin/Owner | Create an invite code (`max_uses` 1..=100, `expires_in_hours` 1..=720; atomic with redacted `sha256:<12>` audit ref; `private, no-store`) |
| `GET /api/admin/invites` | Admin/Owner | List invite codes and their usage/revocation status (`Cache-Control: private, no-store`) |
| `DELETE /api/admin/invites/{code}` | Admin/Owner | Revoke an invite code (atomic with redacted `sha256:<12>` audit ref) |
| `PATCH /api/admin/beatmaps/{md5}/status` | Admin/Owner | Override a cached beatmap's ranked status |

### PP calculation (Akatsuki parity)

PP calculation follows Akatsuki's live calculator split while running `rosu-pp` `check_suspicion()` before every calculation:

- **Vanilla (all modes, no Relax/Autopilot):** `rosu-pp` v4 classic osu!stable (`.lazer(false)`) with beatmap mode conversion (`convert_ref`, including Mania key mods) and osu!stable `legacy_total_score` slider-break estimation (unwrapping 32-bit wrapped totals for long plays).
- **osu!standard Relax (`mode == 0` with `RX`):** `akatsuki-pp` `osu_2019::OsuPP` formula.
- **Other Relax / Autopilot (`mode != 0` with `RX`, or `AP`):** `akatsuki-pp` classic osu!stable performance calculator (`.lazer(false)`).

Non-finite outputs are clamped to `0.0`. Unranked mods (Autopilot, Autoplay, Cinema, Target, ScoreV2, and non-standard Relax) remain excluded from PP recalculation and leaderboards.

### Mirror negative cache

Beatmap lookups that do reach the Bancho mirrors (score submission, osu!direct, in-game `!np`, admin sync) use a negative cache so repeated misses do not hammer the mirrors: when every mirror explicitly answers **404/410**, the miss is cached for **15 minutes**; transient failures (timeouts, 5xx, network errors) are cached for only **30 seconds**. An explicit re-sync — the in-game `!sync` command or `POST /api/beatmaps/sync` — bypasses the negative cache and always re-queries the mirrors, and a successful fetch evicts the cached miss.
