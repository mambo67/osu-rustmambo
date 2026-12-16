-- Separate Standard Relax (RX) statistics isolated from Vanilla rankings.
CREATE TABLE IF NOT EXISTS user_stats_rx (
    user_id INTEGER PRIMARY KEY,
    total_score INTEGER NOT NULL DEFAULT 0,
    ranked_score INTEGER NOT NULL DEFAULT 0,
    playcount INTEGER NOT NULL DEFAULT 0,
    accuracy REAL NOT NULL DEFAULT 100.0,
    pp REAL NOT NULL DEFAULT 0.0,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_user_stats_rx_pp ON user_stats_rx (pp DESC);

INSERT OR IGNORE INTO user_stats_rx (user_id)
SELECT id FROM users;
