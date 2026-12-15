-- Track whether each stored score passed .osu replay simulation, cursor-only check,
-- structural LZMA/header check, or has no verified replay.
ALTER TABLE scores ADD COLUMN verification_status TEXT NOT NULL DEFAULT 'unverified';
