ALTER TABLE users ADD COLUMN restricted INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS admin_audit_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    actor_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    action TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_id TEXT NOT NULL,
    details TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_created ON admin_audit_logs(created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS multiplayer_matches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    room_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    mode INTEGER NOT NULL,
    team_type INTEGER NOT NULL,
    win_condition INTEGER NOT NULL,
    started_at TEXT NOT NULL DEFAULT (datetime('now')),
    ended_at TEXT
);

CREATE TABLE IF NOT EXISTS multiplayer_match_games (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    match_id INTEGER NOT NULL REFERENCES multiplayer_matches(id) ON DELETE CASCADE,
    beatmap_id INTEGER NOT NULL DEFAULT 0,
    beatmap_md5 TEXT NOT NULL DEFAULT '',
    beatmap_name TEXT NOT NULL,
    mode INTEGER NOT NULL,
    mods INTEGER NOT NULL DEFAULT 0,
    freemods INTEGER NOT NULL DEFAULT 0,
    played_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS multiplayer_match_scores (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    game_id INTEGER NOT NULL REFERENCES multiplayer_match_games(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    slot INTEGER NOT NULL,
    team INTEGER NOT NULL DEFAULT 0,
    mods INTEGER NOT NULL DEFAULT 0,
    score INTEGER NOT NULL DEFAULT 0,
    max_combo INTEGER NOT NULL DEFAULT 0,
    count_300 INTEGER NOT NULL DEFAULT 0,
    count_100 INTEGER NOT NULL DEFAULT 0,
    count_50 INTEGER NOT NULL DEFAULT 0,
    count_miss INTEGER NOT NULL DEFAULT 0,
    passed INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_mp_games_match ON multiplayer_match_games(match_id);
CREATE INDEX IF NOT EXISTS idx_mp_scores_game ON multiplayer_match_scores(game_id);
