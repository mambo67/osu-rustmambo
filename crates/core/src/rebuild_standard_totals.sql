-- Rebuild on startup, including plays submitted while running the Vanilla fallback.
-- Count all attempts, just like save_score_and_update_stats. Do not rewrite scores.
INSERT OR IGNORE INTO user_stats_rx (user_id) SELECT id FROM users;
UPDATE user_stats SET total_score = 0, playcount = 0 WHERE mode = 0;
UPDATE user_stats_rx SET total_score = 0, playcount = 0;
CREATE TEMP TABLE standard_totals AS
SELECT user_id,
       SUM(CASE WHEN mods & 128 = 0 THEN score ELSE 0 END) AS vanilla_total,
       SUM((mods & 128) = 0) AS vanilla_count,
       SUM(CASE WHEN mods & 128 != 0 THEN score ELSE 0 END) AS rx_total,
       SUM((mods & 128) != 0) AS rx_count
FROM scores WHERE mode = 0 GROUP BY user_id;
UPDATE user_stats SET total_score = t.vanilla_total, playcount = t.vanilla_count
FROM standard_totals t WHERE user_stats.user_id = t.user_id AND user_stats.mode = 0;
UPDATE user_stats_rx SET total_score = t.rx_total, playcount = t.rx_count
FROM standard_totals t WHERE user_stats_rx.user_id = t.user_id;
DROP TABLE temp.standard_totals;
