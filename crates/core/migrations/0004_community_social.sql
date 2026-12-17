-- Community & social features: profile bio, friends, daily rank/PP history.
-- Additive only: existing Production users/scores upgrade in place.
ALTER TABLE users ADD COLUMN bio TEXT NOT NULL DEFAULT '';

CREATE TABLE IF NOT EXISTS user_friends (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    friend_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (user_id, friend_id),
    CHECK (user_id != friend_id)
);
CREATE INDEX IF NOT EXISTS idx_user_friends_friend ON user_friends(friend_id);

CREATE TABLE IF NOT EXISTS user_rank_history (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    mode INTEGER NOT NULL,
    rx INTEGER NOT NULL DEFAULT 0,
    day TEXT NOT NULL,
    global_rank INTEGER,
    pp REAL NOT NULL DEFAULT 0.0,
    accuracy REAL NOT NULL DEFAULT 100.0,
    PRIMARY KEY (user_id, mode, rx, day)
);
