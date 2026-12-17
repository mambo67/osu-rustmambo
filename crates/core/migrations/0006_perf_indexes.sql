CREATE INDEX IF NOT EXISTS idx_scores_user_mode_status
    ON scores (user_id, mode, status);
CREATE TABLE IF NOT EXISTS server_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
