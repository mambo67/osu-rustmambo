#!/usr/bin/env python3
"""Release-only technical rollback tests on disposable SQLite databases.

Single route: OLD CANDIDATE FALLBACK
All routes: --matrix VANILLA STABLE CANDIDATE STABLE_COMPAT VANILLA_COMPAT

Deliberately runs legacy code on synthetic restricted data. This is never
authorization to switch a live server. No external database is accepted.
"""
import argparse
from contextlib import closing
import hashlib
import http.client
import json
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
import tomllib
from typing import NamedTuple

REPO = Path(__file__).resolve().parents[1]
VANILLA = "60c41ff51b9b46b067003f81ae282f5b074ee3b3"
STABLE = "7cfffb65796f616287cb91b2c93e633e6a16eb4e"
EXPECTED_VERSION = tomllib.loads((REPO / "Cargo.toml").read_text())["workspace"]["package"]["version"]
HOST = "127.0.0.1"
ROUTES = (
    ("vanilla", "candidate", "stable-compat"),
    ("vanilla", "candidate", "vanilla-compat"),
    ("stable", "candidate", "stable-compat"),
)
# Reviewed SHA256 values from locked release builds. Test-only pins never grant
# moderation capability. A matching commit alone cannot distinguish dirty builds.
RELEASES = {
    "vanilla": "630160e8bfa0d2bc1b10facd426a3f8cdc4e84aabea00631d70b4fff1865d43b",
    "stable": "15d08095ef5a00081d3f674774430f004fdf1673196eea0591dbf705787db40b",
    "candidate": "a42d030336cb43277f66a689dcecd4232b31ca2a218df34655272688a2bdeab6",
    "stable-compat": "9564ca8ae538c0ce49f7069a31d1d0a0e3cc51cd1334c4368555c89eb0a87e9d",
    "vanilla-compat": "ddc56b453acb09b81fd4ee12bca0a10d60263e9675b2ee09f05d166d595105f2",
}
ROLES = {"old": ("vanilla", "stable"), "candidate": ("candidate",),
         "fallback": ("stable-compat", "vanilla-compat")}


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
    if name == "candidate":
        return command(["git", "rev-parse", "--verify", "HEAD"], REPO)
    base = VANILLA if name.startswith("vanilla") else STABLE
    return base + ("-compat" if name.endswith("-compat") else "")


def check_version(output, commit, name=None):
    base = commit.removesuffix("-compat")
    if not re.fullmatch("[a-f0-9]{40}", base) or base == "0" * 40:
        fail("invalid commit identity")
    version = EXPECTED_VERSION if name == "candidate" else (
        "0.1.0" if base == VANILLA else "0.3.1")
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
        if digest == RELEASES[name]:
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
        if name == "candidate" and (Path(tmp) / "data/osu_aio.db").exists():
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
    if tuple(names) not in ROUTES or len({RELEASES[k] for k in names}) != 3:
        fail("unsupported route or duplicate binary")


def http_json(port, path, payload=None):
    # Direct loopback only. Do not honor proxies or follow redirects.
    data = json.dumps(payload).encode() if payload is not None else None
    with closing(http.client.HTTPConnection(HOST, port, timeout=5)) as conn:
        conn.request("POST" if data else "GET", path, data, {"Content-Type": "application/json"})
        response = conn.getresponse()
        if response.status not in (200, 201):
            fail(f"{path} HTTP {response.status}")
        return response.status, json.loads(response.read())


def check_health(body, commit, port, name):
    expected = dict(status="ok", commit=commit, port=port, server_name=name)
    if not isinstance(body, dict) or any(body.get(k) != v for k, v in expected.items()):
        fail("health response does not identify the sandbox child")
    if "version" in body:
        version = "0.1.0" if commit.startswith(VANILLA) else EXPECTED_VERSION
        if body["version"] != version:
            fail("health version mismatch")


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

    def register(self):
        username = "FbQA" + secrets.token_hex(4)
        status, body = http_json(self.port, "/api/auth/register", {
            "username": username, "email": f"{username}@example.org",
            "password": secrets.token_hex(10), "country": "TH"})
        return registration_id(status, body, username), username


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


def ledger_check(db, level=7):
    files = sorted((REPO / "crates/core/migrations").glob("*.sql"))
    versions = [int(f.name.split("_", 1)[0]) for f in files]
    if versions != list(range(1, 8)):
        fail("expected the reviewed local migrations 0001-0007")
    expected = [(i, hashlib.sha384(f.read_bytes()).digest(), 1)
                for i, f in enumerate(files[:level], 1)]
    actual = db.execute("SELECT version, checksum, success FROM _sqlx_migrations "
                        "ORDER BY version").fetchall()
    if actual != expected:
        fail(f"SQLx migration versions, status or SHA384 mismatch through {level:04}")


def database(root, level=7):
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
    return db.execute("SELECT * FROM scores ORDER BY id").fetchall()


def totals(db):
    return db.execute("""
        SELECT v.total_score,v.playcount,r.total_score,r.playcount,r.ranked_score
        FROM user_stats v JOIN user_stats_rx r USING(user_id)
        WHERE v.user_id=2 AND v.mode=0
    """).fetchone()


def community(db):
    # Rank recomputation may update today's snapshots. Compare the historical
    # row and the complete contents of all other seeded community tables.
    tables = ("user_friends", "user_medals", "clans", "clan_members", "admin_audit_logs",
              "multiplayer_matches", "multiplayer_match_games", "multiplayer_match_scores")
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


def seed_community(db):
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


def run_route(root, old, candidate, fallback):
    route = (old.name, candidate.name, fallback.name)
    check_route(route)
    print("TEST " + " -> ".join((*route, "candidate")), flush=True)
    # The original Vanilla release runs SQLx before parsing --version and
    # does not implement --migrate-only.
    vanilla = old.name == "vanilla"
    command([old.path, "--version" if vanilla else "--migrate-only"], root)
    with closing(database(root, 2 if vanilla else 6)) as db:
        seed_scores(db)
        original = history(db)

    command([candidate.path, "--rebuild-stats"], root)
    with closing(database(root)) as db:
        if history(db) != original or totals(db) != (100, 1, 50, 1, 0):
            fail("candidate upgrade changed history/totals")
        seed_community(db)
        expected = community(db)

    def verify(stage_name, scores, written=None, rx_totals=None):
        with closing(database(root)) as db:
            if history(db) != scores or community(db) != expected:
                fail(f"{stage_name}: scores or community records changed")
            if written:
                check_user(db, *written)
            if rx_totals and totals(db) != rx_totals:
                fail(f"{stage_name}: incorrect Vanilla/RX stats")
        print(f"{stage_name}: ledger=0001-0007 integrity/FK=ok scores={len(scores)} "
              f"community=ok registration={'verified' if written else 'pending'}")

    with Runtime(candidate, root) as server:
        server.read()
    verify("upgraded", original, rx_totals=(100, 1, 50, 1, 0))
    policy_check(root, candidate, 0)
    policy_check(root, fallback, 2)

    with Runtime(fallback, root) as server:
        server.read()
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
    print("PASS " + " -> ".join((*route, "candidate")), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    options = parser.add_mutually_exclusive_group()
    options.add_argument("--negative", action="store_true")
    options.add_argument("--matrix", action="store_true")
    parser.add_argument("binary", nargs="+", type=Path)
    args = parser.parse_args()
    if args.negative:
        if len(args.binary) != 1:
            parser.error("--negative expects one binary")
        try:
            validate_binary(args.binary[0], role="fallback")
        except SystemExit as error:
            print(f"PASS: negative control rejected ({error})")
            return
        fail("negative control was accepted as a fallback binary")

    roles = ("old", "old", "candidate", "fallback", "fallback") if args.matrix else (
        "old", "candidate", "fallback")
    if len(args.binary) != len(roles):
        parser.error(f"expected {len(roles)} binaries")
    names = tuple(validate_binary(path, role=role) for path, role in zip(args.binary, roles))
    if args.matrix:
        if names != ("vanilla", "stable", "candidate", "stable-compat", "vanilla-compat"):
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
        for route in ROUTES if args.matrix else (names,):
            with tempfile.TemporaryDirectory(dir=root) as sandbox:
                run_route(Path(sandbox), *(builds[name] for name in route))


if __name__ == "__main__":
    try:
        main()
    except (OSError, sqlite3.Error, subprocess.SubprocessError,
            http.client.HTTPException, ValueError) as error:
        fail(f"matrix aborted ({type(error).__name__})")
