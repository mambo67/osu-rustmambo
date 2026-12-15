-- Initial schema for osu!aio single-package server

CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    safe_name TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    privileges INTEGER NOT NULL DEFAULT 1,
    country TEXT NOT NULL DEFAULT 'TH',
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS user_stats (
    user_id INTEGER NOT NULL,
    mode INTEGER NOT NULL,
    total_score INTEGER NOT NULL DEFAULT 0,
    ranked_score INTEGER NOT NULL DEFAULT 0,
    playcount INTEGER NOT NULL DEFAULT 0,
    accuracy REAL NOT NULL DEFAULT 100.0,
    pp REAL NOT NULL DEFAULT 0.0,
    PRIMARY KEY (user_id, mode),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS beatmaps (
    id INTEGER PRIMARY KEY,
    set_id INTEGER NOT NULL,
    md5 TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    version TEXT NOT NULL,
    creator TEXT NOT NULL,
    mode INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 2,
    stars REAL NOT NULL DEFAULT 0.0,
    bpm REAL NOT NULL DEFAULT 0.0,
    max_combo INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS scores (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    beatmap_md5 TEXT NOT NULL,
    mode INTEGER NOT NULL,
    score INTEGER NOT NULL,
    max_combo INTEGER NOT NULL,
    count_300 INTEGER NOT NULL,
    count_100 INTEGER NOT NULL,
    count_50 INTEGER NOT NULL,
    count_miss INTEGER NOT NULL,
    count_katu INTEGER NOT NULL DEFAULT 0,
    count_geki INTEGER NOT NULL DEFAULT 0,
    perfect INTEGER NOT NULL DEFAULT 0,
    mods INTEGER NOT NULL DEFAULT 0,
    grade TEXT NOT NULL,
    accuracy REAL NOT NULL,
    pp REAL NOT NULL DEFAULT 0.0,
    status INTEGER NOT NULL DEFAULT 2,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_scores_beatmap_mode ON scores (beatmap_md5, mode, status, score DESC);
CREATE INDEX IF NOT EXISTS idx_user_stats_mode_pp ON user_stats (mode, pp DESC);

CREATE TABLE IF NOT EXISTS channels (
    name TEXT PRIMARY KEY,
    topic TEXT NOT NULL,
    auto_join INTEGER NOT NULL DEFAULT 1
);

INSERT OR IGNORE INTO channels (name, topic, auto_join) VALUES
    ('#osu', 'General osu! chat', 1),
    ('#announce', 'Server announcements and new ranked maps', 1);

INSERT OR IGNORE INTO users (id, username, safe_name, email, password_hash, privileges, country)
VALUES (1, 'BanchoBot', 'banchobot', 'bot@localhost', '!locked!', 31, 'XX');

INSERT OR IGNORE INTO user_stats (user_id, mode) VALUES
    (1, 0), (1, 1), (1, 2), (1, 3);
