ALTER TABLE scores ADD COLUMN replay_hash TEXT;
CREATE INDEX IF NOT EXISTS idx_scores_md5_replay_hash ON scores(beatmap_md5, replay_hash) WHERE replay_hash IS NOT NULL;
CREATE TABLE IF NOT EXISTS beatmap_rank_requests (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    beatmap_md5 TEXT NOT NULL REFERENCES beatmaps(md5),
    requested_by INTEGER NOT NULL REFERENCES users(id),
    target_status INTEGER NOT NULL DEFAULT 2,
    note TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending',
    reviewed_by INTEGER REFERENCES users(id),
    reviewed_at TEXT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_rank_requests_status_created ON beatmap_rank_requests(status, created_at DESC);
CREATE UNIQUE INDEX IF NOT EXISTS idx_rank_requests_open_md5 ON beatmap_rank_requests(beatmap_md5) WHERE status = 'pending';
CREATE TABLE IF NOT EXISTS score_flags (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    score_id INTEGER NOT NULL REFERENCES scores(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id),
    flag_type TEXT NOT NULL,
    severity TEXT NOT NULL DEFAULT 'medium',
    details TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending',
    reviewed_by INTEGER REFERENCES users(id),
    reviewed_at TEXT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_score_flags_status_created ON score_flags(status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_score_flags_user ON score_flags(user_id);
