"""Exercise three actual binaries on a disposable database. No live config or DB."""
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

old, candidate, fallback = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
with tempfile.TemporaryDirectory(prefix="rx-version-") as version_dir:
    subprocess.run([candidate, "--version"], cwd=version_dir, check=True)
    assert not (Path(version_dir) / "data").exists(), "--version must not create data/ or touch SQLite"

with tempfile.TemporaryDirectory(prefix="rx-rollback-") as sandbox:
    def boot(binary, flag="--version"):
        # ServerConfig defaults to a relative SQLite file.
        subprocess.run([binary, flag], cwd=sandbox, check=True)

    boot(old)
    db = sqlite3.connect(Path(sandbox) / "data/osu_aio.db")
    db.executescript("""
        INSERT INTO users(id,username,safe_name,email,password_hash)
            VALUES(2,'Player','player','player@example.org','!');
        INSERT INTO user_stats(user_id,mode,total_score,playcount) VALUES(2,0,150,2);
        INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,
            count_50,count_miss,mods,grade,accuracy,status,verification_status) VALUES
            (2,'a',0,100,1,1,0,0,0,0,'X',100,2,'simulated_verified'),
            (2,'b',0,50,1,1,0,0,0,128,'X',100,1,'cursor_simulated');
    """)

    def history():
        return db.execute("SELECT * FROM scores ORDER BY id").fetchall()

    def totals():
        return db.execute("""
            SELECT v.total_score,v.playcount,r.total_score,r.playcount,r.ranked_score
            FROM user_stats v JOIN user_stats_rx r USING(user_id)
            WHERE v.user_id=2 AND v.mode=0
        """).fetchone()

    original = history()
    boot(candidate, "--migrate-only")
    assert history() == original and totals() == (100, 1, 50, 1, 0)
    boot(fallback)
    assert history() == original
    # Model an additional RX history row during the Vanilla fallback.
    db.executescript("""
        INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,
            count_50,count_miss,mods,grade,accuracy,status,verification_status)
            VALUES(2,'c',0,25,1,1,0,0,0,136,'X',100,1,'unverified');
        UPDATE user_stats SET total_score=total_score+25,playcount=playcount+1
            WHERE user_id=2 AND mode=0;
    """)
    updated = history()
    for _ in range(2):
        boot(candidate, "--migrate-only")
        assert history() == updated and totals() == (100, 1, 75, 2, 0)
    assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
    assert not db.execute("PRAGMA foreign_key_check").fetchall()
    db.close()
    print("PASS: upgrade, compatible fallback, re-upgrade, restart, history and totals")
