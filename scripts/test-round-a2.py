#!/usr/bin/env python3
"""Pinned sandbox recovery matrix. No live DB, deployment, or trust policy writes.

python3 -B scripts/test-round-a2.py --bin-dir DIR --fixtures-json FILE
DIR contains the six named executables in PINS. FILE is the shared/distinct
export from replay_http_fixture. Exit 2 means a route is privacy-blocked,
1 is an unexpected failure. Use --case M01 (repeatable) for a subset.
"""
import argparse
import base64
import contextlib
import hashlib
import http.client
import json
import lzma
import os
from pathlib import Path
import runpy
import shutil
import sqlite3
import struct
import subprocess
import sys
import tempfile
from types import SimpleNamespace

import recovery_identity
import recovery_schema as schema
import snapshot

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
import test_identity as identity
rx = SimpleNamespace(**runpy.run_path(str(HERE / "test-rx-rollback.py")))
gate = SimpleNamespace(**runpy.run_path(str(HERE / "rollback-preflight.py")))
CRASH_SCRIPT = HERE / "test-round-a11-crash.py"

# Immutable read-only defaults derived from the shared test_identity registry.
# A dirty build shares its commit with baseline. Never infer trust from --version.
DEFAULT_INVENTORY = identity.get_inventory("historical-a3")
PINS = dict(DEFAULT_INVENTORY.pins())
VERSIONS = {role: (spec.version, spec.commit) for role, spec in DEFAULT_INVENTORY.artifacts.items()}
BASE = "baseline-v0414"
CAND = "candidate"
COMPAT = "modern-compat"
MAP = "a" * 32
DB = "data/osu_aio.db"


class Failure(Exception):
    pass


def require(condition, message):
    if not condition:
        raise Failure(message)


def sha(path):
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


IMMUTABLE_ROLES = ("baseline-v0414", "v0413", "modern-compat", "gh-v0414")
OVERRIDABLE_ROLES = ("candidate", "instrumented")
# Reviewed sandbox-only modern-compat digests (NONE approved for Production TARGETS).
REVIEWED_MODERN_COMPAT = {
    rev: spec.sha256 for rev, spec in identity.MODERN_REVISIONS.items()
}
RETIRED_MODERN_COMPAT = identity.RETIRED_MODERN_DIGESTS


def is_hex64(value):
    return identity._is_hex64(value)


def load_pins(path):
    """Strict wrapper returning {role: sha256} for a whole-set reviewed inventory."""
    try:
        inv = identity.load_inventory_file(path)
    except identity.IdentityError as exc:
        raise Failure(str(exc)) from exc
    return inv.pins()


def check_identity(path, expected_sha, role, other_sha=None, pins=None):
    active_pins = PINS if pins is None else pins
    if not expected_sha or active_pins.get(role) != expected_sha or role not in identity.EXPECTED_ROLES:
        return "IDENTITY FAIL"
    version, commit = VERSIONS.get(role, ("0.4.14", identity.V14_COMMIT))
    spec = identity.ArtifactSpec(role=role, sha256=expected_sha, version=version, commit=commit)
    try:
        identity.verify_binary_pre_exec(path, spec, other_sha=other_sha)
    except identity.IdentityError:
        return "IDENTITY FAIL"
    return "IDENTITY PASS"


def stage(path, role, root, pins=None, inventory=None):
    resolved_inv = inventory
    if resolved_inv is None:
        active_pins = PINS if pins is None else pins
        try:
            resolved_inv = identity.resolve_inventory_by_pins(active_pins)
        except identity.IdentityError as exc:
            raise Failure(str(exc)) from exc
    spec = resolved_inv.artifacts.get(role)
    if spec is None:
        raise Failure(f"IDENTITY FAIL: unknown role {role!r}")
    inv_label = resolved_inv.name
    try:
        identity.stage_artifact(
            path,
            spec,
            root,
            lambda cmd, tmp: rx.command(cmd, tmp),
            inventory=resolved_inv,
        )
    except identity.IdentityError as exc:
        raise Failure(str(exc)) from exc
    dest = root / role
    print(f"artifact={role} sha256={sha(dest)} version={spec.version} commit={spec.commit} inventory={inv_label}")
    return rx.Build(role, dest, spec.commit)


def check_ledger(path, level=schema.CURRENT):
    """Reuse the real preflight schema, FK, integrity and exact SQLx digest checks."""
    if path.is_symlink() or not path.is_file():
        return "SCHEMA FAIL"
    try:
        with contextlib.closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)) as db:
            actual, _ = gate.inspect_db(db)
            rows = db.execute("SELECT description FROM _sqlx_migrations ORDER BY version")
            names = [p.stem.split("_", 1)[1].replace("_", " ")
                     for p in sorted(schema.MIGRATIONS.glob("*.sql"))]
            if actual != level or [r[0] for r in rows] != names[:actual]:
                return "SCHEMA FAIL"
    except (schema.InvalidDatabase, sqlite3.Error):
        return "SCHEMA FAIL"
    return "SCHEMA PASS"


def classify_privacy(status, *, positive=False):
    if isinstance(status, int) and 200 <= status < 300:
        return "PRIVACY FAIL"
    if status == 404 and positive:
        return "PRIVACY PASS"
    return "INCONCLUSIVE"


def request(server, path, token=None, *, private=False):
    with contextlib.closing(http.client.HTTPConnection(rx.HOST, server.port, timeout=8)) as conn:
        conn.request("GET", path, headers={"Authorization": "Bearer " + token} if token else {})
        response = conn.getresponse()
        if private and response.status == 200:
            directives = {item.strip().lower() for item in response.getheader("Cache-Control", "").split(",")}
            require({"private", "no-store"} <= directives and "public" not in directives,
                    "fallback replay may be cached")
        return response.status, response.read()


def seed(db, root, payload):
    db.executescript("""
        UPDATE users SET privileges=64 WHERE id=2;
        INSERT INTO user_friends(user_id,friend_id) VALUES(2,3);
        INSERT INTO user_medals(user_id,medal_id) VALUES(2,'first_pass');
        INSERT INTO clans(id,name,tag,owner_id) VALUES(1,'QA Clan','QA',2);
        INSERT INTO clan_members(clan_id,user_id,role) VALUES(1,2,'owner');
        INSERT INTO user_rank_history(user_id,mode,rx,day,global_rank,pp)
            VALUES(2,0,0,date('now','-1 day'),1,123.5);
        INSERT INTO multiplayer_matches(id,room_id,name,mode,team_type,win_condition)
            VALUES(1,7,'QA Room',0,0,0);
        INSERT INTO multiplayer_match_games(id,match_id,beatmap_name,mode)
            VALUES(1,1,'QA Song',0);
        INSERT INTO multiplayer_match_scores(game_id,user_id,slot,score)
            VALUES(1,2,0,900000);
        UPDATE user_stats SET pp=42,playcount=1,total_score=12000 WHERE user_id IN (2,3) AND mode=0;
        INSERT OR REPLACE INTO user_stats_rx(user_id,pp,playcount,total_score)
            VALUES(2,42,1,12000),(3,42,1,12000);
    """)
    db.execute("INSERT INTO beatmaps VALUES(301,1301,?,'QA','Map','D','QA',0,2,2.5,120,10)", (MAP,))
    rep = root / "data/replays"
    (rep / ".staging").mkdir(parents=True, exist_ok=True)
    digest = hashlib.sha256(payload).hexdigest()
    for sid, uid, mods in [(1,3,0), (2,3,128), (3,2,0), (4,2,128)]:
        db.execute("""INSERT INTO scores(id,user_id,beatmap_md5,score,max_combo,mods,mode,
            count_300,count_100,count_50,count_miss,grade,accuracy,pp,replay_hash,status,verification_status)
            VALUES(?,?,?,12000,10,?,0,10,0,0,0,'X',100,42,?,2,?)""",
            (sid, uid, MAP, mods, digest, "cursor_simulated" if mods else "simulated_verified"))
        (rep / f"{sid}.osr").write_bytes(payload)
    for folder in ("avatars", "banners"):
        media = root / "data" / folder
        media.mkdir(exist_ok=True)
        (media / "2.png").write_bytes(b"synthetic-media-" + folder.encode())


def verify_data(db, root, payload):
    for sid in range(1, 5):
        require((root / f"data/replays/{sid}.osr").read_bytes() == payload, "replay changed")
    for folder in ("avatars", "banners"):
        require((root / f"data/{folder}/2.png").read_bytes() == b"synthetic-media-" + folder.encode(),
                "media changed")
    tables = ("scores beatmaps user_medals user_friends clans clan_members user_rank_history "
              "multiplayer_matches multiplayer_match_games multiplayer_match_scores admin_audit_logs")
    rows = {table: db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall()
            for table in tables.split()}
    for table in ("user_stats", "user_stats_rx"):
        rows[table] = db.execute(f"SELECT * FROM {table} WHERE user_id IN (2,3) ORDER BY rowid").fetchall()
    rows["users"] = db.execute("SELECT id,username,privileges,restricted FROM users WHERE id<=4 ORDER BY id").fetchall()
    return rows


def visibility(server, accounts, payload, restricted=True, score_id=1):
    owner, subject, normal = accounts[:3]
    leaks = []

    def hidden(path, token, positive, actor=None):
        status, body = request(server, path, token)
        result = classify_privacy(status, positive=positive)
        require(result != "INCONCLUSIVE", f"inconclusive privacy {path} HTTP {status}")
        if result == "PRIVACY PASS":
            require(payload not in body, "replay bytes in denied response")
        if result == "PRIVACY FAIL":
            actor = actor or ("anonymous" if token is None else "player")
            match = "payload" if payload in body else "other"
            leaks.append(f"{actor} {path} HTTP {status} {match}")

    def valid(path, token=None):
        status, body = request(server, path, token)
        require(status == 200, f"positive control {path} HTTP {status}")
        if path.endswith("/data"):
            require(json.loads(body)["frames"], "empty replay data")
        elif "replays" in path:
            require(payload in body, "replay body mismatch")
        else:
            require(json.loads(body)["user"]["id"] == subject[0], "wrong profile")
        return True

    profile = f"/api/users/{subject[0]}"
    valid(profile, subject[2])
    valid(profile, owner[2])
    for token in (None, normal[2]):
        if restricted:
            hidden(profile, token, True)
        else:
            valid(profile, token)
    # v0.4.5 predates the JSON replay viewer. Absence is not privacy evidence.
    if server.build.name == COMPAT:
        require(request(server, "/api/replays/3/data")[0] == 404, "unexpected compat viewer")
        print("compat viewer /data: N/A")
    for suffix in (("",) if server.build.name == COMPAT else ("", "/data")):
        valid(f"/api/replays/{score_id + 2}" + suffix)
        path = f"/api/replays/{score_id}" + suffix
        positive = valid(path, owner[2])
        if restricted and not suffix:
            # The web download is staff-only. Stable also allows the player themself.
            hidden(path, subject[2], positive, "self")
            if server.build.name == COMPAT:
                revoked = login(server, owner)
                rx.http_json(server.port, "/api/auth/logout", {}, token=revoked, expected=(200,))
                for label, token in (("revoked", revoked), ("expired", "expired-qa-session"),
                                     ("invalid", "invalid-session")):
                    denied_session(server, token)
                    hidden(path, token, positive, label)
        for token in (None, normal[2]):
            if restricted:
                hidden(path, token, positive)
            else:
                valid(path, token)
    # Legacy stable authenticates via a synthetic password digest, not a web session.
    status, raw = request(server, f"/web/osu-getreplay.php?c={score_id}")
    require(status == 401 and payload not in raw, "anonymous stable replay")
    for user in (owner, subject, normal):
        pw = hashlib.md5(b"password123", usedforsecurity=False).hexdigest()
        legacy = f"/web/osu-getreplay.php?c={score_id}&u={user[1]}&h={pw}"
        status, raw = request(server, legacy)
        if restricted and user == normal:
            if status == 200 and raw == payload:
                leaks.append(f"player osu-getreplay.php c={score_id} HTTP 200 payload")
            else:
                require(status == 404 and payload not in raw, f"legacy privacy inconclusive {status}")
        else:
            require(status == 200 and raw == payload, f"legacy positive control {status}")
    if server.build.name == COMPAT:
        print(f"compat score={score_id} restricted={restricted} exposed={leaks}", flush=True)
    for rx_flag in (0, 1):
        query = f"?mode=0&rx={rx_flag}"
        for route in ("/api/leaderboard", "/api/beatmaps/" + MAP):
            _, rows = rx.http_json(server.port, route + query, expected=(200,))
            if isinstance(rows, dict):
                rows = rows["scores"]
            ids = {r["user_id"] for r in rows}
            require(owner[0] in ids, f"empty positive control {route} rx={rx_flag}")
            if (subject[0] in ids) == restricted:
                leaks.append(route)
    return sorted(set(leaks))


def compat_controls(server, root, accounts, payload, score_id):
    """An unrestricted score must not serve a different user's replay."""
    normal = accounts[2]
    public_id = score_id + 2
    path = root / f"data/replays/{public_id}.osr"
    pw = hashlib.md5(b"password123", usedforsecurity=False).hexdigest()
    routes = [f"/api/replays/{public_id}",
              f"/web/osu-getreplay.php?c={public_id}&u={normal[1]}&h={pw}"]
    issues = []
    # The first synthetic write account is promoted and then demoted while
    # its sessions stay open. Verify live privilege checks on both channels.
    admin = accounts[3]
    admin_routes = [(f"/api/replays/{score_id}", admin[2]),
                    (f"/web/osu-getreplay.php?c={score_id}&u={admin[1]}&h={pw}", None)]
    with contextlib.closing(rx.database(root)) as db:
        original = db.execute("SELECT privileges FROM users WHERE id=?", (admin[0],)).fetchone()[0]
        for privileges, expected in ((32, 200), (original, 404)):
            db.execute("UPDATE users SET privileges=? WHERE id=?", (privileges, admin[0]))
            db.commit()
            for endpoint, token in admin_routes:
                status, body = request(server, endpoint, token)
                if status != expected or (payload in body) != (expected == 200):
                    issues.append(f"staff transition expected {expected} got {status}")
    for variant in ("normal", "wrong-hash", "symlink", "missing"):
        try:
            if variant == "symlink":
                path.unlink()
                path.symlink_to(f"{score_id}.osr")
            elif variant == "missing":
                path.unlink()
            elif variant == "wrong-hash":
                path.write_bytes(payload + b"-different-score")
            for channel, route_name in zip(("web", "stable"), routes):
                status, body = request(server, route_name)
                if variant == "normal":
                    require(status == 200 and payload in body, "public replay control failed")
                    try:
                        require(request(server, route_name, private=True)[0] == 200, "public replay unavailable")
                    except Failure:
                        issues.append(f"{channel} missing no-store")
                elif status != 404 or payload in body:
                    issues.append(f"{channel} {variant} HTTP {status}")
        finally:
            if path.is_symlink():
                path.unlink()
            path.write_bytes(payload)
    print(f"compat file controls score={public_id} errors={issues}", flush=True)
    return issues


def register(server, name):
    status, body = rx.http_json(server.port, "/api/auth/register", {
        "username": name, "email": name + "@example.org",
        "password": "password123", "country": "TH"})
    return rx.registration_id(status, body, name), name, body["token"]


def login(server, account):
    _, data = rx.http_json(server.port, "/api/auth/login",
                           {"username": account[1], "password": "password123"}, expected=(200,))
    require(data["user"]["id"] == account[0] and data["token"], "wrong login identity")
    return data["token"]


def denied_session(server, token):
    require(request(server, "/api/auth/me", token)[0] == 401, "SESSION FAIL")


def running(build, root, pins=None):
    active_pins = PINS if pins is None else pins
    role = build.name
    require(role != "instrumented" and check_identity(build.path, active_pins[role], role, pins=active_pins)
            == "IDENTITY PASS", "IDENTITY FAIL")
    return runtime(build, root)


@contextlib.contextmanager
def runtime(build, root):
    with rx.Runtime(build, root) as server:
        require(Path(f"/proc/{server.proc.pid}/exe").samefile(build.path)
                and Path(f"/proc/{server.proc.pid}/cwd").samefile(root), "wrong process")
        yield server


@contextlib.contextmanager
def sandbox():
    with tempfile.TemporaryDirectory(prefix="matrix-") as temp:
        root = Path(temp).resolve()
        (root / "data").mkdir()
        yield root


def check_distinct_responses(server, accounts, payloads):
    owner, subject, player = accounts
    password = hashlib.md5(b"password123", usedforsecurity=False).hexdigest()
    count = 0
    for sid, raw in payloads.items():
        restricted = sid in (1, 2)
        for channel in ("web", "stable"):
            viewers = [None, owner, subject, player]
            if channel == "web":
                viewers.append((0, "expired", "expired-owner"))
            for viewer in viewers:
                token = None
                if channel == "web":
                    path = f"/api/replays/{sid}"
                    token = viewer[2] if viewer else None
                else:
                    path = f"/web/osu-getreplay.php?c={sid}"
                    if viewer:
                        path += f"&u={viewer[1]}&h={password}"
                if channel == "stable" and not viewer:
                    expected = 401
                elif not restricted or viewer == owner or (channel == "stable" and viewer == subject):
                    expected = 200
                else:
                    expected = 404

                status, body = request(server, path, token, private=True)
                context = f"{channel} score={sid} viewer={viewer[0] if viewer else 'anon'}"
                require(status == expected, f"{context} expected {expected} got {status}")
                matches = [i for i, data in payloads.items() if data in body]
                require(matches == ([sid] if expected == 200 else []), f"{context} wrong replay payload")
                if expected == 200:
                    if channel == "stable":
                        require(body == raw, f"{context} unexpected replay frames")
                    else:
                        # .osr ends with the compressed stream length, stream and online score ID.
                        trailer = struct.pack("<i", len(raw)) + raw + struct.pack("<q", sid)
                        require(body.endswith(trailer), f"{context} wrong .osr trailer")
                count += 1
    require(count == 36, "incomplete privacy coverage")


def privacy_restarts(build, launch):
    """Separate from the shared-hash recovery fixture. Keep all four streams unique."""
    payloads = {i: lzma.compress(f"{16*i}|100|200|1,".encode() * 6, format=lzma.FORMAT_ALONE)
                for i in range(1, 5)}
    require(len(set(payloads.values())) == 4, "non-distinct fixture")
    with sandbox() as root:
        with launch(build, root) as server:
            accounts = [register(server, name) for name in ("OwnerQA", "SubjectQA", "OtherQA")]
            require([a[0] for a in accounts] == [2, 3, 4], "unexpected seed users")
            with contextlib.closing(rx.database(root)) as db, db:
                seed(db, root, payloads[1])
                for sid, raw in payloads.items():
                    (root / f"data/replays/{sid}.osr").write_bytes(raw)
                    digest = hashlib.sha256(raw).hexdigest() if sid % 2 else None
                    db.execute("UPDATE scores SET replay_hash=? WHERE id=?", (digest, sid))
            rx.restrict(server, accounts[0], accounts[1], True)

        for cycle in (1, 2):
            with launch(build, root) as server:
                with contextlib.closing(rx.database(root)) as db, db:
                    db.execute("""INSERT OR REPLACE INTO web_sessions(token_hash,user_id,expires_at)
                                  VALUES(?,2,'2001-01-01')""", (hashlib.sha256(b"expired-owner").hexdigest(),))
                denied_session(server, "expired-owner")
                for account in accounts:
                    rx.check_session(server, account, account == accounts[1])
                check_distinct_responses(server, accounts, payloads)
            require(check_ledger(root / DB) == "SCHEMA PASS", "SCHEMA FAIL after fallback restart")
            print(f"Modern restart {cycle}: 36 HTTP checks PASS (four streams, SHA256/NULL, web/stable)")


def build_modern_privacy():
    """Build from the pinned tag here. This path never accepts an external executable."""
    with sandbox() as root:
        binary = root / COMPAT
        subprocess.run(["bash", HERE / "build-rx-fallback.sh", binary, "--base", "modern"],
                       cwd=HERE.parent, check=True)
        version, historical = VERSIONS[COMPAT]
        source = recovery_identity.PINS["v0.4.5"].source
        require(historical == recovery_identity.PINS["v0.4.5"].embedded + "-compat",
                "wrong historical fallback identity")
        commit = source + "-compat"
        require(rx.command([binary, "--version"], root) == f"osu!RustMambo {version} ({commit})",
                "wrong source build identity")
        digest = sha(binary)
        print(f"Source build sha256={digest} (sandbox only)")
        build = rx.Build(COMPAT, binary, commit)

        def launch(local, work):
            require(local == build and not binary.is_symlink() and sha(binary) == digest,
                    "source build changed")
            return runtime(local, work)

        privacy_restarts(build, launch)
        auth_script = HERE / "test-round-b1-auth.py"
        require(auth_script.is_file(), f"missing {auth_script.name} for expanded staff authorization check")
        subprocess.run(
            [sys.executable, "-B", str(auth_script), "--standalone-fallback", str(binary)],
            cwd=root,
            check=True,
        )


def route(label, roles, builds, payload, pins=None):
    active_pins = PINS if pins is None else pins
    accounts, denied, leaks, file_issues = [], ["invalid-session"], [], []
    score_id = 2 if label == "M11" else 1
    previous = None
    with sandbox() as root:
        for step, role in enumerate(roles):
            build = builds[role]
            with running(build, root, pins=active_pins) as server:
                if not accounts:
                    accounts = [register(server, name) for name in ("OwnerQA", "SubjectQA", "OtherQA")]
                    require([u[0] for u in accounts] == [2, 3, 4], "unexpected seed users")
                    with contextlib.closing(rx.database(root)) as db, db:
                        seed(db, root, payload)
                    rx.restrict(server, accounts[0], accounts[1], True)
                else:
                    for sid in (1, 2):
                        require((root / f"data/replays/{sid}.osr").read_bytes() == payload,
                                "recovery missing at upgrade")
                for token in denied:
                    denied_session(server, token)
                accounts.append(register(server, f"Write{step}QA"))
                for user in accounts:
                    rx.check_session(server, user, user[0] == 3)
                new_token = login(server, accounts[-1])
                rx.http_json(server.port, "/api/auth/logout", {}, token=new_token, expected=(200,))
                denied_session(server, new_token)
                denied.append(new_token)
                stage_leaks = visibility(server, accounts, payload, score_id=score_id)
                if role == COMPAT:
                    file_issues.extend(compat_controls(server, root, accounts, payload, score_id))
                if stage_leaks:
                    leaks.append((role, stage_leaks))
                if step == len(roles) - 1 or role == COMPAT:
                    rx.restrict(server, accounts[0], accounts[1], False)
                    require(not visibility(server, accounts, payload, False, score_id), "unrestrict visibility")
                    rx.restrict(server, accounts[0], accounts[1], True)
                    if role == COMPAT:
                        require(visibility(server, accounts, payload, score_id=score_id) == stage_leaks,
                                "inconsistent visibility after re-restrict")
                server.read(accounts[-1][:2])
            require(check_ledger(root / DB) == "SCHEMA PASS", "SCHEMA FAIL")
            with contextlib.closing(rx.database(root)) as db, db:
                for user in accounts:
                    rx.check_user(db, *user[:2])
                    rx.check_session_row(db, user)
                for token in denied:
                    if token == "expired-qa-session":
                        continue
                    rx.check_session_row(db, (0, "", token), False)
                current = verify_data(db, root, payload)
                if previous:
                    for table, old in previous.items():
                        found = current[table]
                        if table in ("user_medals", "admin_audit_logs"):
                            require(all(row in found for row in old), f"{table} data loss")
                        else:
                            require(found == old, f"{table} changed")
                previous = current
                if not step:
                    token = "expired-qa-session"
                    db.execute("INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES(?,2,'2001-01-01')",
                               (hashlib.sha256(token.encode()).hexdigest(),))
                    denied.append(token)
            if not step:
                rep = root / "data/replays"
                for sid in (1, 2):
                    (rep / f"{sid}.osr").unlink()
                (rep / ".staging/shared.staged").write_bytes(payload)
                (rep / ".staging/1.pending").write_text("shared.staged")
            print(f"{label} step={step} role={role} sha={active_pins[role]} "
                  f"ledger=0001-{schema.CURRENT:04} integrity=ok fk=0 schema=OK data=OK sessions=OK "
                  f"privacy={'FAIL' if stage_leaks else 'PASS'} exposed={stage_leaks}", flush=True)
        with running(builds[roles[-1]], root, pins=active_pins) as server:
            for user in accounts:
                rx.check_session(server, user, user[0] == 3)
            for token in denied:
                denied_session(server, token)
            require(not visibility(server, accounts, payload, score_id=score_id), "privacy after restart")
    require(not file_issues, f"replay file controls {file_issues}")
    return leaks


@contextlib.contextmanager
def rejected(error, message):
    """Require the specific expected rejection; unrelated failures propagate."""
    try:
        yield
    except error as exc:
        if str(exc) != message:
            raise
    else:
        raise Failure(f"missing rejection: {message}")


def negative_schema(root, label):
    db_path = root / DB
    require(check_ledger(db_path) == "SCHEMA PASS", "invalid reference database")
    mutations = {
        "M08": ["UPDATE _sqlx_migrations SET version=11 WHERE version=10",
                "DELETE FROM _sqlx_migrations WHERE version=5",
                "UPDATE _sqlx_migrations SET success=0 WHERE version=4",
                "UPDATE _sqlx_migrations SET description='wrong' WHERE version=3",
                "DROP TABLE _sqlx_migrations",
                """CREATE TABLE tmp AS SELECT * FROM _sqlx_migrations;
                   DROP TABLE _sqlx_migrations;
                   ALTER TABLE tmp RENAME TO _sqlx_migrations;
                   INSERT INTO _sqlx_migrations SELECT * FROM _sqlx_migrations WHERE version=1;"""],
        "M09": ["UPDATE _sqlx_migrations SET checksum=zeroblob(48) WHERE version=10"],
        "M10": ["DROP TABLE score_flags", "DROP INDEX idx_web_sessions_expires",
                "ALTER TABLE users RENAME COLUMN restricted TO missing_flag"],
    }
    for sql in mutations[label]:
        copy = root / "fault.db"
        with contextlib.closing(sqlite3.connect(db_path)) as source, \
                contextlib.closing(sqlite3.connect(copy)) as target:
            source.backup(target)
            target.executescript(sql)
        require(check_ledger(copy) == "SCHEMA FAIL", f"{label} accepted invalid database")
        copy.unlink()
    return f"rejected {len(mutations[label])} invalid schemas"


def runtime_control(label, builds, root, pins=None):
    active_pins = PINS if pins is None else pins
    build = builds[CAND]
    db_path = root / DB
    if label == "M14":
        with rejected(SystemExit, "FAIL: server exited early with code -9"):
            with running(build, root, pins=active_pins) as server:
                server.proc.kill()  # verified disposable child only
                server.proc.wait(timeout=10)
        return "detected unexpected exit=-9"
    with running(build, root, pins=active_pins) as server:
        account = register(server, "ControlQA")
        if label == "M12":
            token = login(server, account)
            rx.http_json(server.port, "/api/auth/logout", {}, token=token, expected=(200,))
            denied_session(server, token)
        if label == "M13":
            with rejected(SystemExit, "FAIL: /api/auth/register HTTP 409"):
                register(server, "ControlQA")
    if label in {"M08", "M09", "M10"}:
        return negative_schema(root, label)
    if label == "M12":
        with running(build, root, pins=active_pins) as server:
            denied_session(server, token)
        # Negative control: simulate a persisted revoked session being restored.
        with contextlib.closing(rx.database(root)) as db, db:
            db.execute("INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES(?,?,'2099-01-01')",
                       (hashlib.sha256(token.encode()).hexdigest(), account[0]))
        with running(build, root, pins=active_pins) as server:
            require(request(server, "/api/auth/me", token)[0] == 200, "invalid resurrection fixture")
            with rejected(Failure, "SESSION FAIL"):
                denied_session(server, token)
        return "logout persisted; detected injected resurrection"
    if label == "M13":
        with contextlib.closing(rx.database(root)) as db:
            rx.check_user(db, *account[:2])
        with running(build, root, pins=active_pins) as server:
            server.read(account[:2])
            rx.check_session(server, account)
        return "HTTP 409 rejected; single registration persisted"
    if label == "M17":
        backups = root / "archives"
        snapshot.backup(root, backups)
        source, = [p for p in backups.iterdir() if p.is_dir()]
        dest = root / "restore"
        snapshot.restore(source, dest)
        before = inventory(dest)
        (source / "replays.tar.gz").write_bytes(b"corrupt")
        with rejected(ValueError, "Snapshot checksum mismatch"):
            snapshot.restore(source, dest)
        require(inventory(dest) == before, "failed restore changed destination")
        return "corrupt snapshot rejected; destination unchanged"
    if label == "M18":
        for role in (CAND, COMPAT):
            result = subprocess.run(
                [sys.executable, "-B", HERE / "rollback-preflight.py", db_path, builds[role].path, "--rehearse"],
                cwd=root, env=rx.clean_env(root), capture_output=True, text=True, timeout=20)
            require(result.returncode == 2 and "unreviewed target digest" in result.stdout
                    and "REHEARSED" not in result.stdout, f"unreviewed {role} was not blocked by digest")
        return "preflight rc=2 BLOCKED unreviewed candidate and fallback"
    raise Failure("unknown control")


def inventory(root):
    return {p.relative_to(root): sha(p) for p in root.rglob("*") if p.is_file()}


def controls():
    for status in (200, 201, 206):
        require(classify_privacy(status, positive=True) == "PRIVACY FAIL", "missed disclosure")
    for status in (302, 401, 403, 429, 500, None):
        require(classify_privacy(status, positive=True) == "INCONCLUSIVE", "false privacy pass")
    require(classify_privacy(404) == "INCONCLUSIVE", "missing positive control")
    require(classify_privacy(404, positive=True) == "PRIVACY PASS", "valid denial rejected")
    with sandbox() as root:
        path = root / "missing"
        require(check_identity(path, PINS[CAND], CAND) == "IDENTITY FAIL", "missing binary accepted")
        require(check_ledger(path) == "SCHEMA FAIL" and not path.exists(), "missing DB created")
        for raw in (b"", b"candidate"):
            path.write_bytes(raw)
            for mode in (0o600, 0o700):
                path.chmod(mode)
                digest = sha(path)
                for role in (CAND, "unknown"):
                    require(check_identity(path, digest, role) == "IDENTITY FAIL", "fake artifact passed")
        # Negative controls for --pins-json loader (strict whole-set reviewed inventories only)
        pins_file = root / "pins.json"
        valid = dict(PINS)
        pins_file.write_text(json.dumps(valid))
        require(load_pins(pins_file) == valid, "valid historical-a3 pins-json rejected")
        for bad_name, bad_obj in (
            ("missing_key", {k: v for k, v in valid.items() if k != CAND}),
            ("extra_key", dict(valid, extra="3" * 64)),
            ("bad_hex", dict(valid, candidate="Z" * 64)),
            ("dup_digest", dict(valid, instrumented=valid[CAND])),
            ("alter_hist", dict(valid, v0413="4" * 64)),
            ("arb_cand", dict(valid, candidate="1" * 64)),
            ("arb_inst", dict(valid, instrumented="2" * 64)),
            ("mixed_round_c", dict(valid, candidate=identity.get_inventory("round-c").artifacts[CAND].sha256)),
        ):
            pins_file.write_text(json.dumps(bad_obj))
            try:
                load_pins(pins_file)
            except Failure:
                pass
            else:
                raise Failure(f"pins-json accepted invalid fixture: {bad_name}")
        # Negative controls for versioned b1-sandbox-v1 pins inventory
        b1_valid = {
            "schema_version": "b1-sandbox-v1",
            "modern_compat_revision": "b1",
            "pins": identity.get_inventory("round-b1").pins(),
        }
        pins_file.write_text(json.dumps(b1_valid))
        require(load_pins(pins_file) == b1_valid["pins"], "valid b1-sandbox-v1 rejected")
        for bad_name, bad_doc in (
            ("bad_schema", dict(b1_valid, schema_version="b9")),
            ("bad_rev", dict(b1_valid, modern_compat_revision="a3")),
            ("extra_top_key", dict(b1_valid, extra=1)),
            ("old_a3_as_b1", dict(b1_valid, pins=dict(b1_valid["pins"], **{COMPAT: PINS[COMPAT]}))),
            ("arb_modern_b1", dict(b1_valid, pins=dict(b1_valid["pins"], **{COMPAT: "5" * 64}))),
            ("arb_cand_b1", dict(b1_valid, pins=dict(b1_valid["pins"], **{CAND: "1" * 64}))),
            ("mixed_c_plus_b1_inst", dict(b1_valid, pins=dict(
                identity.get_inventory("round-c").pins(),
                instrumented=identity.get_inventory("round-b1").artifacts["instrumented"].sha256,
            ))),
            ("retired_modern", dict(b1_valid, pins=dict(b1_valid["pins"], **{COMPAT: next(iter(RETIRED_MODERN_COMPAT))}))),
        ):
            pins_file.write_text(json.dumps(bad_doc))
            try:
                load_pins(pins_file)
            except Failure:
                pass
            else:
                raise Failure(f"b1-sandbox-v1 accepted invalid fixture: {bad_name}")
    print("offline identity, ledger and privacy controls PASS")


ROUTES = {
    "M01": [BASE, CAND, BASE, CAND],
    "M02": [BASE, CAND, "v0413", CAND],
    "M03": [BASE, CAND, COMPAT, CAND],
    "M04": ["gh-v0414", CAND, "gh-v0414", CAND],
    "M11": [BASE, CAND, COMPAT, CAND],
    "M16": [BASE] + [CAND, BASE] * 3 + [CAND],
}
CASES = [f"M{i:02}" for i in range(1, 19)]


def run_matrix(directory, fixtures, cases, pins=None, inventory=None):
    if inventory is not None:
        active_inv = inventory
        active_pins = inventory.pins()
    elif pins is not None:
        active_inv = None
        active_pins = pins
    else:
        active_inv = DEFAULT_INVENTORY
        active_pins = active_inv.pins()
    require(fixtures.is_file(), "missing synthetic fixture export")
    if "M15" in cases:
        if not CRASH_SCRIPT.is_file():
            raise Failure(f"M15 requires scripts/{CRASH_SCRIPT.name} from Round A.1.1")
        crash = SimpleNamespace(**runpy.run_path(str(CRASH_SCRIPT)))
    export = json.loads(fixtures.read_text())
    for group in ("distinct", "shared"):
        require(set(export.get(group, {})) == {"0", "128"}, f"missing {group} Vanilla/RX fixtures")
    shared = export["shared"]
    payload = base64.b64decode(shared["0"]["raw"], validate=True)
    require(payload and payload == base64.b64decode(shared["128"]["raw"], validate=True),
            "invalid shared fixture")
    if active_inv is not None:
        print(
            f"inventory={active_inv.name} schema={active_inv.schema_version} "
            f"modern_compat_revision={active_inv.modern_revision}",
            flush=True,
        )
    with sandbox() as root:
        builds = {
            name: stage(directory / name, name, root, pins=active_pins, inventory=active_inv)
            for name in active_pins
        }
        require(len(set(active_pins.values())) == len(active_pins), "duplicate role digest")
        failed, blocked = [], []
        for label in cases:
            try:
                if label in ROUTES:
                    leaks = route(label, ROUTES[label], builds, payload, pins=active_pins)
                    if leaks:
                        blocked.append(label)
                        print(f"{label} TECHNICAL PASS | PRIVACY FAIL {leaks} | production=BLOCKED")
                        continue
                    if COMPAT in ROUTES[label]:
                        def run_compat(b, r):
                            return running(b, r, pins=active_pins)
                        privacy_restarts(builds[COMPAT], run_compat)
                    result = "TECHNICAL PASS | PRIVACY PASS | production=NOT AUTHORIZED"
                elif label in {"M05", "M06", "M07"}:
                    wrong = {"M05": [(BASE, CAND), ("instrumented", CAND)],
                             "M06": [(CAND, COMPAT)],
                             "M07": [(COMPAT, CAND), (CAND, BASE)]}
                    with sandbox() as tmp:
                        for actual, expected in wrong[label]:
                            try:
                                stage(builds[actual].path, expected, tmp, pins=active_pins, inventory=active_inv)
                            except Failure as exc:
                                require(str(exc).startswith("IDENTITY FAIL"), f"unexpected error: {exc}")
                            else:
                                raise Failure(f"missing rejection: IDENTITY FAIL ({actual} as {expected})")
                        require(check_identity(builds[CAND].path, active_pins[CAND], CAND, active_pins[CAND], pins=active_pins)
                                == "IDENTITY FAIL", "candidate == fallback accepted")
                    result = "wrong artifact roles rejected"
                elif label == "M15":
                    crash_res = crash.case_c07_crash_then_backup_restore_before_restart(
                        builds["instrumented"].path, builds[CAND].path, shared["0"], shared["128"])
                    inst_spec = active_inv.artifacts["instrumented"] if active_inv else None
                    cand_spec = active_inv.artifacts[CAND] if active_inv else None
                    inst_commit = inst_spec.commit if inst_spec else builds["instrumented"].commit
                    cand_commit = cand_spec.commit if cand_spec else builds[CAND].commit
                    result = (
                        f"{crash_res} | instrumented_sha={active_pins['instrumented']} "
                        f"instrumented_commit={inst_commit} candidate_sha={active_pins[CAND]} "
                        f"candidate_commit={cand_commit}"
                    )
                else:
                    with sandbox() as tmp:
                        result = runtime_control(label, builds, tmp, pins=active_pins)
                print(f"{label} PASS | {result}", flush=True)
            except (Failure, SystemExit) as exc:
                print(f"{label} FAIL {exc}", flush=True)
                failed.append(label)
            except Exception as exc:
                # Do not print HTTP responses or secrets. Never turn an assertion into success.
                print(f"{label} ERROR {type(exc).__name__}", flush=True)
                failed.append(label)
        print(f"cases={len(cases)} unexpected={failed} privacy_blocked={blocked}")
        return 1 if failed else 2 if blocked else 0


def main():
    if not __debug__:
        sys.exit("Refusing optimized Python: recovery fixtures require assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--controls-only", action="store_true")
    mode.add_argument("--build-modern-privacy", action="store_true",
                      help="build the pinned fallback locally and test it on loopback")
    source_group = parser.add_mutually_exclusive_group()
    source_group.add_argument("--inventory",
                              help="named reviewed test inventory (e.g. historical-a3, round-b1, round-b11, round-c)")
    source_group.add_argument("--pins-json", type=Path,
                              help="reviewed test-only inventory/pins JSON (unreviewed digests rejected)")
    parser.add_argument("--bin-dir", type=Path)
    parser.add_argument("--fixtures-json", type=Path)
    parser.add_argument("--case", choices=CASES, action="append")
    args = parser.parse_args()
    controls()
    if args.controls_only or args.build_modern_privacy:
        if args.bin_dir or args.fixtures_json or args.pins_json or args.inventory or args.case:
            parser.error("standalone checks cannot be combined with matrix options")
        if args.build_modern_privacy:
            build_modern_privacy()
            return 0
        print("Controls only. Runtime matrix NOT RUN.")
        return 0
    if not (args.bin_dir and args.fixtures_json):
        parser.error("supply both --bin-dir and --fixtures-json")
    try:
        if args.pins_json:
            active_inv = identity.load_inventory_file(args.pins_json)
        elif args.inventory:
            active_inv = identity.get_inventory(args.inventory)
        else:
            active_inv = DEFAULT_INVENTORY
    except identity.IdentityError as exc:
        raise Failure(str(exc)) from exc
    return run_matrix(args.bin_dir, args.fixtures_json.resolve(), args.case or CASES, inventory=active_inv)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Failure as error:
        sys.exit(f"FAIL: {error}")
