#!/usr/bin/env python3
"""Release-only technical rollback tests on disposable SQLite databases.

Post-deploy: --post-deploy LIVE_049 PREVIOUS_048 MODERN_COMPAT
Single route: OLD CANDIDATE FALLBACK
All routes: --matrix VANILLA STABLE CANDIDATE STABLE_COMPAT VANILLA_COMPAT MODERN MODERN_COMPAT
The original five-argument --matrix invocation runs only the three legacy routes.

Deliberately runs legacy code on synthetic restricted data. This is never
authorization to switch a live server. No external database is accepted.
"""
import argparse
from contextlib import closing
import hashlib
import http.client
import json
import lzma
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from typing import NamedTuple

import recovery_identity as history
import snapshot
from recovery_schema import CURRENT, InvalidDatabase, check_ledger

CANDIDATE = "f6957db5df9445f63249886b69b7edaac31f71af"
REPO = Path(__file__).resolve().parents[1]
VANILLA = "60c41ff51b9b46b067003f81ae282f5b074ee3b3"
STABLE = "7cfffb65796f616287cb91b2c93e633e6a16eb4e"
MODERN = "3584f82ce27c75a38d81ac0caab4c49b225124fd"
# The historical matrix must remain runnable after workspace version bumps.
EXPECTED_VERSION = "0.4.6"
LIVE = "1ae1eaa728e28cbea83e5e1a657e06f59bcd7421"
PREVIOUS = "385abe69009b54bea1316956501cdc5bcdac3133"
POST_DEPLOY = ("live", "previous", "modern-rebuild")
HOST = "127.0.0.1"
LEGACY_ROUTES = (
    ("vanilla", "candidate", "stable-compat"),
    ("vanilla", "candidate", "vanilla-compat"),
    ("stable", "candidate", "stable-compat"),
)
MODERN_ROUTES = tuple((base, "candidate", "modern-compat")
                      for base in ("vanilla", "stable", "modern"))
ROUTES = LEGACY_ROUTES + MODERN_ROUTES
# Reviewed SHA256 values from locked release builds. Test-only pins never grant
# moderation capability. A matching commit alone cannot distinguish dirty builds.
RELEASES = {
    "modern-rebuild": "7393d5f7e759f3b4248fde2da37014611a3072b0a1fac7857d52686e49ca3d6e",
    "live": "eac7199e8ace6ba8dfd66d9e97e29a2c9e2659b72f09915af8b5253b3102747e",
    "previous": "e84a2283f589af4d7c0c4044df0c4da1dc7c3e4cc4dc49c5bed84fb652071c62",
    "modern": "b2133e11a45e3a1da3405fc022fe5af2656aa70f861545655420f5a96d09de83",
    "modern-compat": "346655fb3bfcc59cf96bfe5cf82d920bcfdee6d827c5a081a4ba2e75df886be5",
    "vanilla": "8d3c8eb07a956b39d962b653b385f4de4877ae54200defc62bf6f98b9d91983b",
    "stable": "ebe3b85fe865f1382259bcbb993c3bc882fe777f093a108d47f18780cfb443bb",
    "candidate": "2bfbe7e41d01edcbc63682c8bf4984a5b938b1a7e10c9bdfd666e92d85551e49",
    "stable-compat": "0ced8c640f701e7212ab173bce5bbf5124f071f1ae8f258323a054cc697772c1",
    "vanilla-compat": "428c0079cef7a14a9cedb96808c366dcdf3cfea4250468ecee7a2643950e846a",
}
ROLES = {**{name: (name,) for name in POST_DEPLOY},
         "old": ("vanilla", "stable", "modern"), "candidate": ("candidate",),
         "fallback": ("stable-compat", "vanilla-compat", "modern-compat")}


class Build(NamedTuple):
    name: str
    path: Path
    commit: str


def fail(message):
    raise SystemExit(f"FAIL: {message}")


def clean_env(root=None):
    env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "TOKIO_WORKER_THREADS": "2"}
    if root:
        env.update(HOME=str(root), TMPDIR=str(root))
    return env


def command(args, root, timeout=40):
    result = subprocess.run(args, cwd=root, env=clean_env(root), timeout=timeout,
                            stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if result.returncode != 0:
        fail(f"{Path(args[0]).name} {args[1]} exited {result.returncode}")
    return result.stdout.strip()


def expected_commit(name):
    if name == "modern-rebuild":
        return MODERN + "-compat"
    if name in ("live", "previous"):
        return LIVE if name == "live" else PREVIOUS
    if name == "candidate":
        return CANDIDATE
    base = {"vanilla": VANILLA, "stable": STABLE, "modern": MODERN}[name.removesuffix("-compat")]
    return base + ("-compat" if name.endswith("-compat") else "")


def check_version(output, commit, name=None, *, health=False):
    base = commit.removesuffix("-compat")
    if not re.fullmatch("[a-f0-9]{40}", base) or base == "0" * 40:
        fail("invalid commit identity")
    if name and expected_commit(name) != commit:
        fail("unexpected release role or source commit")
    version = {VANILLA: "0.1.0", STABLE: "0.3.1", MODERN: "0.4.5",
               CANDIDATE: EXPECTED_VERSION, LIVE: "0.4.9", PREVIOUS: "0.4.8"}.get(base)
    # Only source-built sandbox health probes can report the rewritten SHA.
    # Archived release roles still require their exact original commits.
    if health and name is None and commit == history.PINS["v0.4.5"].source + "-compat":
        version = "0.4.5"
    if not version:
        fail("unreviewed source commit")
    if output != f"osu!RustMambo {version} ({commit})":
        fail("version, base commit or compatibility suffix mismatch")
    return version


def validate_binary(path, *, role):
    path = Path(path)
    if path.is_symlink() or not path.is_file() or not os.access(path, os.X_OK):
        fail(f"{role} must be a regular executable")
    with path.open("rb") as src:
        digest = hashlib.file_digest(src, "sha256").hexdigest()
    for name in ROLES[role]:
        if digest == RELEASES.get(name):
            return name
    fail(f"unreviewed {role} release digest")


def stage(path, role, root):
    name = validate_binary(path, role=role)
    binary = root / name
    with path.open("rb") as src, binary.open("xb") as dst:
        shutil.copyfileobj(src, dst)
    binary.chmod(0o500)
    if validate_binary(binary, role=role) != name:
        fail("artifact changed during staging")
    commit = expected_commit(name)
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        # Vanilla migrates even on --version. Always probe in a fresh directory.
        version = check_version(command([binary, "--version"], tmp), commit, name)
        if name in ("candidate", "live", "previous") and (Path(tmp) / "data/osu_aio.db").exists():
            fail("candidate --version unexpectedly created a database")
        info = command(["readelf", "--version-info", binary], tmp)
        symbols = re.findall(r"GLIBC_(\d+)\.(\d+)", info)
        if not symbols:
            fail("missing GLIBC version information")
        glibc = max((int(a), int(b)) for a, b in symbols)
        if glibc > (2, 35):
            fail("release requires GLIBC newer than 2.35")
    print(f"release {name} {version} ({commit}) GLIBC={glibc[0]}.{glibc[1]} sha256={RELEASES[name]}")
    return Build(name, binary, commit)


def check_route(names):
    if (tuple(names) not in ROUTES or any(k not in RELEASES for k in names)
            or len({RELEASES[k] for k in names}) != 3):
        fail("unsupported route or duplicate binary")


def http_json(port, path, payload=None, *, method=None, token=None, expected=(200, 201)):
    # Direct loopback only. Do not honor proxies or follow redirects.
    data = json.dumps(payload).encode() if payload is not None else None
    with closing(http.client.HTTPConnection(HOST, port, timeout=5)) as conn:
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = f"Bearer {token}"
        conn.request(method or ("POST" if data else "GET"), path, data, headers)
        response = conn.getresponse()
        if response.status not in expected:
            fail(f"{path} HTTP {response.status}")
        return response.status, json.loads(response.read()) if response.status < 400 else None


def check_health(body, commit, port, name):
    expected = dict(status="ok", commit=commit, port=port, server_name=name)
    if not isinstance(body, dict) or any(body.get(k) != v for k, v in expected.items()):
        fail("health response does not identify the sandbox child")
    if "version" in body:
        check_version(f"osu!RustMambo {body['version']} ({commit})", commit, health=True)


class Runtime:
    def __init__(self, build, sandbox):
        self.build, self.sandbox = build, sandbox
        self.expected_commit = build.commit
        self.role = "fallback" if build.name.endswith("-compat") else build.name

    def __enter__(self):
        with socket.socket() as sock:
            sock.bind((HOST, 0))
            self.port = sock.getsockname()[1]
        name = secrets.token_hex(12)
        (self.sandbox / "config.toml").write_text(
            f'host = "{HOST}"\nport = {self.port}\nserver_name = "{name}"\n'
            'domain = "localhost"\ndata_dir = "data"\nregistration_enabled = true\n'
            'database_url = "sqlite://data/osu_aio.db"\n'
        )
        self.proc = subprocess.Popen([self.build.path], cwd=self.sandbox,
                                     env=clean_env(self.sandbox), stdin=subprocess.DEVNULL,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if self.proc.poll() is not None:
                    fail(f"server exited early with code {self.proc.returncode}")
                try:
                    status, body = http_json(self.port, "/api/health")
                except ConnectionRefusedError:
                    time.sleep(0.05)
                    continue
                if status != 200:
                    fail("health HTTP status")
                check_health(body, self.expected_commit, self.port, name)
                return self
            fail("health deadline expired")
        except BaseException:
            if self.proc.poll() is None:
                self.proc.kill()
            self.proc.wait()
            raise

    def __exit__(self, *_):
        self.stop()

    def stop(self):
        if self.proc.poll() is not None:
            fail(f"server exited early with code {self.proc.returncode}")
        self.proc.terminate()
        try:
            code = self.proc.wait(timeout=40)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
            fail("shutdown timed out")
        if code == -15 and self.role == "fallback" and self.expected_commit == VANILLA + "-compat":
            print("LEGACY_SIGNAL_TERMINATION vanilla-compat exit=-15")
        elif code != 0:
            fail(f"{self.role} shutdown exit code {code}")
        else:
            print(f"{self.role} shutdown exit=0")

    def read(self, written=None):
        status, rows = http_json(self.port, "/api/leaderboard?mode=0")
        if status != 200 or not isinstance(rows, list):
            fail("leaderboard read failed")
        if written:
            user_id, username = written
            status, body = http_json(self.port, f"/api/users/{user_id}?mode=0")
            user = body.get("user") if isinstance(body, dict) else None
            if (status != 200 or not isinstance(user, dict)
                    or (user.get("id"), user.get("username")) != (user_id, username)):
                fail("profile does not match fallback registration")

    def check_visibility(self, restricted):
        for user_id, expected in ((2, 200), (3, 404 if restricted else 200)):
            with closing(http.client.HTTPConnection(HOST, self.port, timeout=5)) as conn:
                conn.request("GET", f"/api/users/{user_id}?mode=0")
                response = conn.getresponse()
                if response.status != expected:
                    fail(f"{self.build.name} unexpected public profile visibility")
                if expected == 200 and json.loads(response.read())["user"]["id"] != user_id:
                    fail("public profile identity mismatch")

    def register(self):
        return self.new_session()[:2]

    def new_session(self):
        username = "FbQA" + secrets.token_hex(4)
        status, body = http_json(self.port, "/api/auth/register", {
            "username": username, "email": f"{username}@example.org",
            "password": secrets.token_hex(10), "country": "TH"})
        return registration_id(status, body, username), username, body["token"]


def registration_id(status, body, username):
    user = body.get("user") if isinstance(body, dict) else None
    if (status not in (200, 201) or not isinstance(user, dict)
            or type(user.get("id")) is not int or user["id"] <= 0
            or user.get("username") != username
            or not isinstance(body.get("token"), str) or not body["token"]):
        fail("invalid registration status or identity")
    return user["id"]


def check_user(db, user_id, username):
    rows = db.execute("SELECT id, username FROM users WHERE id=? OR username=?",
                      (user_id, username)).fetchall()
    if rows != [(user_id, username)]:
        fail("fallback registration missing, changed or duplicated")


def ledger_check(db, level=CURRENT):
    try:
        check_ledger(db, level)
    except InvalidDatabase as exc:
        fail(str(exc))


def database(root, level=CURRENT):
    path = root / "data/osu_aio.db"
    if not path.is_file() or path.resolve() != path:
        fail("missing or redirected sandbox database")
    db = sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)
    try:
        db.execute("PRAGMA foreign_keys=ON")
        if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
            fail("SQLite integrity check failed")
        if db.execute("PRAGMA foreign_key_check").fetchone():
            fail("SQLite foreign key check failed")
        ledger_check(db, level)
        return db
    except BaseException:
        db.close()
        raise


def history(db):
    rows = db.execute("SELECT * FROM scores ORDER BY id")
    # Migration 0010 appends a nullable column. Compare every legacy field
    # and require the new value to be NULL for each migrated score.
    if "replay_hash" not in [column[0] for column in rows.description]:
        return [(*row, None) for row in rows]
    return rows.fetchall()


def totals(db):
    return db.execute("""
        SELECT v.total_score,v.playcount,r.total_score,r.playcount,r.ranked_score
        FROM user_stats v JOIN user_stats_rx r USING(user_id)
        WHERE v.user_id=2 AND v.mode=0
    """).fetchone()


def community(db, static_only=False):
    # Rank recomputation may update today's snapshots. Compare the historical
    # row and the complete contents of all other seeded community tables.
    tables = ("user_friends", "user_medals", "clans", "clan_members", "admin_audit_logs",
              "multiplayer_matches", "multiplayer_match_games", "multiplayer_match_scores",
              "invite_codes", "password_reset_tokens", "web_sessions",
              "beatmap_rank_requests", "score_flags")
    if static_only:
        # Only these two tables receive intentional writes in the modern drill.
        # Their new rows are checked explicitly by verify_db.
        tables = tuple(t for t in tables if t not in ("admin_audit_logs", "web_sessions"))
    return (
        db.execute("SELECT id, username, restricted FROM users WHERE id<=3 ORDER BY id").fetchall(),
        db.execute("SELECT * FROM user_rank_history WHERE pp=123.5").fetchall(),
        [db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall() for table in tables],
    )


def seed_scores(db):
    db.executescript("""
        INSERT INTO users(id,username,safe_name,email,password_hash)
            VALUES(2,'Player','player','player@example.org','!');
        INSERT INTO user_stats(user_id,mode,total_score,playcount)
            VALUES(2,0,150,2);
        INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,
            count_300,count_100,count_50,count_miss,mods,grade,accuracy,
            status,verification_status) VALUES
            (2,'a',0,100,1,1,0,0,0,0,'X',100,2,'simulated_verified'),
            (2,'b',0,50,1,1,0,0,0,128,'X',100,1,'cursor_simulated');
    """)


def seed_community(db, level=CURRENT):
    db.executescript("""
        INSERT INTO users(id,username,safe_name,email,password_hash,restricted)
            VALUES(3,'Friend','friend','friend@example.org','!',1);
        INSERT INTO user_friends(user_id,friend_id) VALUES(2,3);
        INSERT INTO user_medals(user_id,medal_id) VALUES(2,'first_pass');
        INSERT INTO clans(id,name,tag,owner_id) VALUES(1,'QA Clan','QA',2);
        INSERT INTO clan_members(clan_id,user_id,role) VALUES(1,2,'owner');
        INSERT INTO user_rank_history(user_id,mode,rx,day,global_rank,pp)
            VALUES(2,0,0,date('now','-1 day'),1,123.5);
        INSERT INTO admin_audit_logs(actor_id,action,target_type,target_id,details)
            VALUES(2,'restrict_user','user','3','qa');
        INSERT INTO multiplayer_matches(id,room_id,name,mode,team_type,win_condition)
            VALUES(1,7,'QA Room',0,0,0);
        INSERT INTO multiplayer_match_games(id,match_id,beatmap_name,mode)
            VALUES(1,1,'Artist - Song [Insane]',0);
        INSERT INTO multiplayer_match_scores(game_id,user_id,slot,score)
            VALUES(1,2,0,900000);
        INSERT INTO invite_codes(code,created_by,max_uses,uses) VALUES('qa',2,3,1);
        INSERT INTO password_reset_tokens(token_id,token_hash,user_id,created_by,expires_at)
            VALUES('qa','qa-reset',3,2,'2099-01-01');
        INSERT INTO web_sessions(token_hash,user_id,expires_at)
            VALUES('qa-session',2,'2099-01-01');
    """)
    if level == CURRENT:
        seed_queues(db)


def seed_queues(db):
    db.executescript("""
        INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator,status)
            VALUES(7,7,'qa','Song','Artist','Hard','Mapper',0);
        INSERT INTO beatmap_rank_requests(beatmap_md5,requested_by) VALUES('qa',2);
        INSERT INTO score_flags(score_id,user_id,flag_type) VALUES(1,2,'replay_stealing');
        UPDATE scores SET replay_hash='qa-replay' WHERE id=1;
    """)


def simulate_fallback_score(db):
    db.executescript("""
        INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,
            count_300,count_100,count_50,count_miss,mods,grade,accuracy,
            status,verification_status)
            VALUES(2,'c',0,25,1,1,0,0,0,136,'X',100,1,'unverified');
        UPDATE user_stats SET total_score=total_score+25,
            playcount=playcount+1 WHERE user_id=2 AND mode=0;
    """)


def policy_check(root, target, expected):
    # This gate is a separate assertion. The technical test below always
    # uses disposable synthetic fixtures, never a DB supplied by a caller.
    result = subprocess.run(
        [sys.executable, "-B", REPO / "scripts/rollback-preflight.py",
         root / "data/osu_aio.db", target.path],
        cwd=root, env=clean_env(root), capture_output=True, text=True, timeout=20,
    )
    decision = result.stdout.strip().splitlines()
    prefix = "ALLOWED " if expected == 0 else "BLOCKED:"
    if result.returncode != expected or not decision or not decision[-1].startswith(prefix):
        fail(f"{target.name} unexpected preflight result {result.returncode}")
    print(f"preflight {target.name}: {decision[-1]}")


def check_session(server, account, restricted=False):
    uid, username, token = account
    _, data = http_json(server.port, "/api/auth/me", token=token, expected=(200,))
    user = data["user"]
    if (user["id"], user["username"]) != (uid, username) or user["restricted"] is not restricted:
        fail("session identity or restriction changed")
    http_json(server.port, f"/api/users/{uid}", expected=(404 if restricted else 200,))
    _, rows = http_json(server.port, f"/api/users/search?q={username}", expected=(200,))
    if not isinstance(rows, list) or any(row["id"] == uid for row in rows) == restricted:
        fail("public search ignored account visibility")


def restrict(server, actor, subject, value):
    _, data = http_json(server.port, f"/api/admin/users/{subject[0]}/restrict",
                        {"restricted": value}, method="PATCH", token=actor[2], expected=(200,))
    if data["user"]["id"] != subject[0] or data["user"]["restricted"] is not value:
        fail("incorrect moderation write")
    check_session(server, subject, value)


def check_session_row(db, account, present=True):
    uid, _, token = account
    digest = hashlib.sha256(token.encode()).hexdigest()
    rows = db.execute("SELECT user_id,token_hash FROM web_sessions WHERE token_hash IN (?,?)",
                      (digest, token)).fetchall()
    if rows != ([(uid, digest)] if present else []):
        fail("unexpected persisted web session")


def check_replay(server, payload):
    with closing(http.client.HTTPConnection(HOST, server.port, timeout=5)) as conn:
        conn.request("GET", "/api/replays/1")
        response = conn.getresponse()
        if response.status != 200 or payload not in response.read():
            fail("downloaded replay differs from fixture")
    if server.build.name in ("live", "previous"):
        _, data = http_json(server.port, "/api/replays/1/data")
        if data["score"]["id"] != 1 or len(data["frames"]) != 6 or data["truncated"]:
            fail("replay viewer frames lost")


def check_stream_shutdown(build, root):
    # Keep the client open across SIGTERM. Closing it first masks the old hang.
    with closing(http.client.HTTPConnection(HOST, timeout=5)) as conn:
        with Runtime(build, root) as server:
            conn.port = server.port
            conn.request("GET", "/api/scores/stream")
            response = conn.getresponse()
            if response.status != 200 or response.headers.get_content_type() != "text/event-stream":
                fail("SSE subscription failed")
            start = time.monotonic()
        if time.monotonic() - start > 5 or response.read() != b"":
            fail("active SSE did not close promptly and cleanly")
    print("active SSE SIGTERM and EOF ok")


def post_deploy(root, live, fallback):
    command([live.path, "--migrate-only"], root)
    with closing(database(root)) as db:
        seed_scores(db)
        seed_community(db)
        scores = history(db)
    command([live.path, "--rebuild-stats"], root)
    replay = lzma.compress(b"16|100|200|1," * 6, format=lzma.FORMAT_ALONE)
    path = root / "data/replays/1.osr"
    path.parent.mkdir(exist_ok=True)
    path.write_bytes(replay)
    check_stream_shutdown(live, root)
    modern_recovery(root, live, fallback, None, scores, replay)
    if path.read_bytes() != replay:
        fail("replay bytes changed after restore and undo")
    check_stream_shutdown(live, root)
    print(f"PASS live -> {fallback.name} -> live")


def modern_recovery(root, candidate, fallback, owner, scores, replay=None):
    # Keep credentials in process memory only. Snapshots are taken after logout
    # so the restore drill cannot revive the revoked token.
    if owner is None:
        with Runtime(candidate, root) as server:
            owner = server.new_session()
    command([candidate.path, "--promote-owner", owner[1]], root)
    with Runtime(candidate, root) as server:
        server.check_visibility(True)
        check_session(server, owner)
        player = server.new_session()
        revoked = server.new_session()
        check_session(server, player)
        restrict(server, owner, player, True)
    expired = secrets.token_hex(24)
    with closing(database(root)) as db:
        for account in (owner, player, revoked):
            check_session_row(db, account)
        db.execute("INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES(?,?,'2000-01-01')",
                   (hashlib.sha256(expired.encode()).hexdigest(), player[0]))
        db.commit()
        preserved = community(db, static_only=True)
        prior_audit = db.execute("SELECT * FROM admin_audit_logs ORDER BY id").fetchall()
        prior_sessions = db.execute("SELECT * FROM web_sessions ORDER BY token_hash").fetchall()
        removed = {hashlib.sha256(t.encode()).hexdigest() for t in (expired, revoked[2])}
        retained = [row for row in prior_sessions if row[0] not in removed]

    policy_check(root, candidate, 2)
    # These archived digests predate replay privacy enforcement.
    # Only the synthetic historical drill may exercise them.
    policy_check(root, fallback, 2)
    with Runtime(fallback, root) as server:
        server.check_visibility(True)
        check_session(server, owner)
        check_session(server, player, True)
        check_session(server, revoked)
        http_json(server.port, "/api/auth/me", token=expired, expected=(401,))
        http_json(server.port, f"/api/admin/users/{player[0]}/restrict", {"restricted": False},
                  method="PATCH", token=revoked[2], expected=(403,))
        restrict(server, owner, player, False)
        restrict(server, owner, player, True)
        http_json(server.port, "/api/auth/logout", {}, token=revoked[2], expected=(200,))
        written = server.new_session()

    def verify_sessions(server):
        if replay is not None:
            check_replay(server, replay)
        server.check_visibility(True)
        check_session(server, owner)
        check_session(server, player, True)
        check_session(server, written)
        for token in (revoked[2], expired):
            http_json(server.port, "/api/auth/me", token=token, expected=(401,))
        server.read(written[:2])

    def verify_db(expected_scores, expected_totals):
        with closing(database(root)) as db:
            if community(db, static_only=True) != preserved or history(db) != expected_scores:
                fail("modern recovery changed history or community data")
            if totals(db) != expected_totals:
                fail("incorrect modern Vanilla/RX stats")
            for account in (owner, player, written):
                check_session_row(db, account)
            check_session_row(db, revoked, False)
            if db.execute("SELECT * FROM admin_audit_logs ORDER BY id LIMIT ?",
                          (len(prior_audit),)).fetchall() != prior_audit:
                fail("pre-existing audit rows changed")
            sessions = db.execute("SELECT * FROM web_sessions ORDER BY token_hash").fetchall()
            if any(row not in sessions for row in retained):
                fail("session lost or expiry changed")
            changes = db.execute("""SELECT actor_id,action FROM admin_audit_logs
                WHERE target_type='user' AND target_id=? ORDER BY id""", (str(player[0]),)).fetchall()
            if changes != [(owner[0], action) for action in
                           ("restrict_user", "unrestrict_user", "restrict_user")]:
                fail("moderation audit history differs")

    initial = (100, 1, 50, 1, 0)
    final = (100, 1, 75, 2, 0)
    with Runtime(fallback, root) as server:
        verify_sessions(server)
        snapshot.backup(root, root / "backups")
    verify_db(scores, initial)
    with closing(database(root)) as db:
        simulate_fallback_score(db)
        updated = history(db)
        if updated[:-1] != scores:
            fail("invalid modern score fixture")
    for cycle in (1, 2):
        command([candidate.path, "--rebuild-stats"], root)
        with Runtime(candidate, root) as server:
            verify_sessions(server)
        verify_db(updated, final)
        print(f"modern re-upgrade {cycle}: session identity, logout, expiry, restrict, audit, RX ok")

    snapshot.restore(next((root / "backups").glob("20*")), root)
    verify_db(scores, initial)
    with Runtime(candidate, root) as server:
        verify_sessions(server)
    snapshot.undo(next((root / "rollback").glob("restore-*")))
    verify_db(updated, final)
    with Runtime(candidate, root) as server:
        verify_sessions(server)
    print("modern restore and undo: web sessions, restrictions and 0010 data ok")


def run_route(root, old, candidate, fallback):
    route = (old.name, candidate.name, fallback.name)
    check_route(route)
    print("TEST " + " -> ".join((*route, "candidate")), flush=True)
    # The original Vanilla release runs SQLx before parsing --version and
    # does not implement --migrate-only.
    vanilla = old.name == "vanilla"
    command([old.path, "--version" if vanilla else "--migrate-only"], root)
    level = {"vanilla": 2, "stable": 6, "modern": 9}[old.name]
    owner = None
    with closing(database(root, level)) as db:
        seed_scores(db)
        if level == 9:
            seed_community(db, level)
        original = history(db)
    if level == 9:
        with Runtime(old, root) as server:
            server.check_visibility(True)
            owner = server.new_session()
            check_session(server, owner)
        with closing(database(root, level)) as db:
            check_session_row(db, owner)
        policy_check(root, old, 2)

    command([candidate.path, "--rebuild-stats"], root)
    with closing(database(root)) as db:
        if history(db) != original or totals(db) != (100, 1, 50, 1, 0):
            fail("candidate upgrade changed history/totals")
        if level == 9:
            seed_queues(db)
        else:
            seed_community(db)
        original = history(db)
        expected = community(db)

    if route in MODERN_ROUTES:
        modern_recovery(root, candidate, fallback, owner, original)
        print("PASS " + " -> ".join((*route, "candidate")), flush=True)
        return

    def verify(stage_name, scores, written=None, rx_totals=None):
        with closing(database(root)) as db:
            if history(db) != scores or community(db) != expected:
                fail(f"{stage_name}: scores or community records changed")
            if written:
                check_user(db, *written)
            if rx_totals and totals(db) != rx_totals:
                fail(f"{stage_name}: incorrect Vanilla/RX stats")
        print(f"{stage_name}: ledger=0001-{CURRENT:04} integrity/FK=ok scores={len(scores)} "
              f"community=ok registration={'verified' if written else 'pending'}")

    with Runtime(candidate, root) as server:
        server.read()
        server.check_visibility(restricted=True)
        snapshot.backup(root, root / "backups")
    verify("upgraded", original, rx_totals=(100, 1, 50, 1, 0))
    policy_check(root, candidate, 2)
    policy_check(root, fallback, 2)

    with Runtime(fallback, root) as server:
        server.read()
        server.check_visibility(restricted=False)
        written = server.register()
        server.read(written)
    verify("fallback write", original, written)
    with Runtime(fallback, root) as server:
        server.read(written)
    verify("fallback restart", original, written)

    # Deliberately separate the synthetic score fixture from the actual API write.
    with closing(database(root)) as db:
        simulate_fallback_score(db)
        updated = history(db)
        if len(updated) != len(original) + 1 or updated[:-1] != original:
            fail("invalid fallback score fixture")

    for cycle in (1, 2):
        command([candidate.path, "--rebuild-stats"], root)
        verify(f"re-upgrade {cycle}", updated, written, (100, 1, 75, 2, 0))
        with Runtime(candidate, root) as server:
            server.read(written)
        verify(f"restart {cycle}", updated, written, (100, 1, 75, 2, 0))
    # All sandbox writers are stopped. Exercise an actual restore and undo,
    # distinguishing the snapshot from the checkpoint by the later API write.
    snapshot.restore(next((root / "backups").glob("20*")), root)
    verify("restored", original, rx_totals=(100, 1, 50, 1, 0))
    with closing(database(root)) as db:
        if db.execute("SELECT 1 FROM users WHERE id=? OR username=?", written).fetchone():
            fail("post-backup registration appeared in restored snapshot")
    snapshot.undo(next((root / "rollback").glob("restore-*")))
    verify("undo restore", updated, written, (100, 1, 75, 2, 0))
    with Runtime(candidate, root) as server:
        server.read(written)
        server.check_visibility(restricted=True)
    print("PASS " + " -> ".join((*route, "candidate")), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    options = parser.add_mutually_exclusive_group()
    options.add_argument("--post-deploy", action="store_true")
    options.add_argument("--negative", action="store_true")
    options.add_argument("--matrix", action="store_true")
    parser.add_argument("binary", nargs="+", type=Path)
    args = parser.parse_args()
    if args.post_deploy:
        if len(args.binary) != len(POST_DEPLOY):
            parser.error("--post-deploy expects v0.4.9 v0.4.8 v0.4.5-compat")
        with tempfile.TemporaryDirectory(prefix="post-deploy-") as tmp:
            root = Path(tmp).resolve()
            live, *fallbacks = [stage(path, role, root)
                                for path, role in zip(args.binary, POST_DEPLOY)]
            for fallback in fallbacks:
                with tempfile.TemporaryDirectory(dir=root) as work:
                    post_deploy(Path(work), live, fallback)
        return
    if args.negative:
        if len(args.binary) != 1:
            parser.error("--negative expects one binary")
        try:
            validate_binary(args.binary[0], role="fallback")
        except SystemExit as error:
            print(f"PASS: negative control rejected ({error})")
            return
        fail("negative control was accepted as a fallback binary")

    routes = ROUTES
    roles = ("old", "candidate", "fallback")
    if args.matrix:
        order = ("vanilla", "stable", "candidate", "stable-compat", "vanilla-compat")
        if len(args.binary) == 5:
            print("Legacy matrix only. Supply both v0.4.5 binaries for all routes.")
            routes = LEGACY_ROUTES
        else:
            order += ("modern", "modern-compat")
        roles = tuple(next(role for role, allowed in ROLES.items() if name in allowed)
                      for name in order)
    if len(args.binary) != len(roles):
        parser.error(f"expected {len(roles)} binaries")
    names = tuple(validate_binary(path, role=role) for path, role in zip(args.binary, roles))
    if args.matrix:
        if names != order:
            fail("matrix binaries are duplicated or out of order")
    else:
        check_route(names)
    with tempfile.TemporaryDirectory(prefix="rollback-matrix-") as tmp:
        root = Path(tmp).resolve()
        builds = {}
        for name, path, role in zip(names, args.binary, roles):
            build = stage(path, role, root)
            if name != build.name:
                fail("artifact changed after validation")
            builds[name] = build
        for route in routes if args.matrix else (names,):
            with tempfile.TemporaryDirectory(dir=root) as sandbox:
                run_route(Path(sandbox), *(builds[name] for name in route))


if __name__ == "__main__":
    try:
        main()
    except (OSError, sqlite3.Error, subprocess.SubprocessError,
            http.client.HTTPException, ValueError) as error:
        fail(f"matrix aborted ({type(error).__name__})")
