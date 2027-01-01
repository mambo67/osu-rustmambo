#!/usr/bin/env python3
"""Round B.1 permanent regression suite: Restricted Staff authorization across rollback.

Covers:
  - AUTH01..AUTH40 across Candidate -> Fallback -> Candidate (including 3-cycle,
    restarts, Bancho/MP stale session checks, DB lookup failure fail-closed,
    and optional Backup/Restore with a restricted Admin).
  - ID01..ID16 test-only binary identity policy checks against test-round-a2.py.
  - Standalone fallback mode (--standalone-fallback) for CI source-built checks.

Refuses optimized Python (-O / -OO / PYTHONOPTIMIZE) so checks cannot be stripped.
Uses synthetic SQLite databases and ephemeral loopback ports only.
"""
import argparse
import contextlib
import hashlib
import http.client
import json
import lzma
import os
from pathlib import Path
import re
import runpy
import secrets
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

if not __debug__:
    sys.exit("Refusing optimized Python: Round B.1 authorization suite requires assertions")

HERE = Path(__file__).resolve().parent
rx = SimpleNamespace(**runpy.run_path(str(HERE / "test-rx-rollback.py")))
a2 = SimpleNamespace(**runpy.run_path(str(HERE / "test-round-a2.py")))
snapshot = SimpleNamespace(**runpy.run_path(str(HERE / "snapshot.py")))

HOST = "127.0.0.1"
DB_REL = "data/osu_aio.db"

# Keep !rank and !mp map on the local cache path, including copied H-suite roots.
def fixture_map(beatmap_id: int, title: str, difficulty: str) -> bytes:
    return f"""osu file format v14

[General]
Mode:0

[Metadata]
Title:{title}
Artist:QA
Creator:QA
Version:{difficulty}
BeatmapID:{beatmap_id}
BeatmapSetID:{beatmap_id + 1000}

[TimingPoints]
0,500,4,2,1,60,1,0

[HitObjects]
256,192,1000,1,0,0:0:0:0:
""".encode()


MAP_FILES = {901: fixture_map(901, "B1 Song", "Insane"), 902: fixture_map(902, "B11 Alt Song", "Hard")}
MAP_MD5 = hashlib.md5(MAP_FILES[901], usedforsecurity=False).hexdigest()
MAP_MD5_2 = hashlib.md5(MAP_FILES[902], usedforsecurity=False).hexdigest()
PW_PLAIN = "password123"
PW_MD5 = hashlib.md5(PW_PLAIN.encode(), usedforsecurity=False).hexdigest()
OLD_A3_MODERN_SHA = "746a9c4499ffa15b5c4f90a96024f99f58c0e7e6e0c4bf9ce5d1b5d90ee026e4"
RETIRED_MODERN_SHAS = (
    "7393d5f7e759f3b4248fde2da37014611a3072b0a1fac7857d52686e49ca3d6e",
    "346655fb3bfcc59cf96bfe5cf82d920bcfdee6d827c5a081a4ba2e75df886be5",
)


class AuthFailure(Exception):
    pass


def require(cond, msg):
    if not cond:
        raise AuthFailure(msg)


def sha256_file(path: Path) -> str:
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def is_private_no_store(headers) -> bool:
    raw = headers.get("Cache-Control", "")
    directives = {item.strip().lower() for item in raw.split(",") if item.strip()}
    return {"private", "no-store"} <= directives and "public" not in directives


def http_req(port, method, path, *, token=None, body=None, timeout=10):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {}
    if data is not None:
        headers["Content-Type"] = "application/json"
    if token is not None:
        headers["Authorization"] = f"Bearer {token}"
    with contextlib.closing(http.client.HTTPConnection(HOST, port, timeout=timeout)) as conn:
        conn.request(method, path, data, headers)
        resp = conn.getresponse()
        raw = resp.read()
        return resp.status, resp.headers, raw


def free_port() -> int:
    with socket.socket() as s:
        s.bind((HOST, 0))
        return s.getsockname()[1]


def clean_env(root: Path):
    return {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "LC_ALL": "C",
        "HOME": str(root),
        "TMPDIR": str(root),
        "TOKIO_WORKER_THREADS": "2",
    }


class Server:
    def __init__(self, binary: Path, root: Path, label: str):
        self.binary = binary.resolve()
        self.root = root.resolve()
        self.label = label
        self.port = free_port()
        self.name = f"B1-{label}-{secrets.token_hex(4)}"
        self.proc = None

    def __enter__(self):
        (self.root / "data").mkdir(parents=True, exist_ok=True)
        (self.root / "config.toml").write_text(
            f'host = "{HOST}"\nport = {self.port}\nserver_name = "{self.name}"\n'
            'domain = "localhost"\ndata_dir = "data"\nregistration_enabled = true\n'
            'database_url = "sqlite://data/osu_aio.db"\n',
            encoding="utf-8",
        )
        self.proc = subprocess.Popen(
            [str(self.binary)],
            cwd=self.root,
            env=clean_env(self.root),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 30.0
        try:
            while time.monotonic() < deadline:
                if self.proc.poll() is not None:
                    raise AuthFailure(f"{self.label} exited early with {self.proc.returncode}")
                try:
                    st, _, raw = http_req(self.port, "GET", "/api/health", timeout=2)
                    if st == 200:
                        data = json.loads(raw)
                        require(data.get("port") == self.port and data.get("server_name") == self.name,
                                f"{self.label} health identity mismatch")
                        require(Path(f"/proc/{self.proc.pid}/exe").samefile(self.binary),
                                f"{self.label} /proc/pid/exe mismatch")
                        require(Path(f"/proc/{self.proc.pid}/cwd").samefile(self.root),
                                f"{self.label} /proc/pid/cwd mismatch")
                        return self
                except OSError:
                    time.sleep(0.05)
            raise AuthFailure(f"{self.label} health timeout")
        except BaseException:
            self._cleanup()
            raise

    def _cleanup(self):
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=20)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=10)

    def __exit__(self, *_):
        if self.proc is None:
            return
        if self.proc.poll() is not None:
            raise AuthFailure(f"{self.label} exited before shutdown with {self.proc.returncode}")
        self.proc.terminate()
        try:
            code = self.proc.wait(timeout=25)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=10)
            raise AuthFailure(f"{self.label} shutdown timed out")
        require(code == 0, f"{self.label} shutdown exited {code}")


def open_db(root: Path) -> sqlite3.Connection:
    db = sqlite3.connect((root / DB_REL).resolve().as_uri() + "?mode=rw", uri=True)
    db.execute("PRAGMA foreign_keys=ON")
    return db


def probe_version(binary: Path, tmp_root: Path) -> str:
    work = tmp_root / f"ver-{secrets.token_hex(4)}"
    work.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        [str(binary), "--version"],
        cwd=work,
        env=clean_env(work),
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
    )
    require(proc.returncode == 0, f"--version failed on {binary}: {proc.stderr}")
    return proc.stdout.strip()


def promote_owner_cli(binary: Path, root: Path, username: str):
    proc = subprocess.run(
        [str(binary), "--promote-owner", username],
        cwd=root,
        env=clean_env(root),
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
    )
    require(proc.returncode == 0, f"--promote-owner failed: {proc.stderr}")


# ---- Bancho binary packet helpers ----

def uleb128(n: int) -> bytes:
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            b |= 0x80
        out.append(b)
        if not n:
            break
    return bytes(out)


def osu_str(s: str) -> bytes:
    if not s:
        return b"\x00"
    raw = s.encode("utf-8")
    return b"\x0b" + uleb128(len(raw)) + raw


def pkt(pkt_id: int, payload: bytes) -> bytes:
    return struct.pack("<HBI", pkt_id, 0, len(payload)) + payload


def pkt_public_msg(channel: str, content: str) -> bytes:
    # ClientPacketId::SendPublicMessage = 1
    payload = osu_str("") + osu_str(content) + osu_str(channel) + struct.pack("<i", 0)
    return pkt(1, payload)


def pkt_match_create(name: str, md5: str) -> bytes:
    # ClientPacketId::MatchCreate = 31
    payload = (
        struct.pack("<hBBI", 0, 0, 0, 0)
        + osu_str(name)
        + osu_str("")
        + osu_str("B1 Map")
        + struct.pack("<i", 1)
        + osu_str(md5)
        + bytes([1] * 16)  # SLOT_OPEN = 1
        + bytes([0] * 16)
        + struct.pack("<iBBBBi", 0, 0, 0, 0, 0, 0)
    )
    return pkt(31, payload)


def pkt_match_join(match_id: int) -> bytes:
    # ClientPacketId::MatchJoin = 32
    return pkt(32, struct.pack("<i", match_id) + osu_str(""))


def read_uleb128(data: bytes, pos: int):
    val = 0
    shift = 0
    while pos < len(data):
        b = data[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if not (b & 0x80):
            return val, pos
        shift += 7
    return val, pos


def read_osu_str(data: bytes, pos: int):
    if pos >= len(data) or data[pos] == 0:
        return "", pos + 1
    if data[pos] != 0x0B:
        return "", pos + 1
    length, pos = read_uleb128(data, pos + 1)
    return data[pos:pos + length].decode("utf-8", errors="replace"), pos + length


RESET_SEED_ID = "b11-existing-reset-id"


def pkt_change_action(md5: str, beatmap_id: int = 901, mods: int = 0) -> bytes:
    # ClientPacketId::ChangeAction = 0
    payload = struct.pack("<B", 0) + osu_str("") + osu_str(md5) + struct.pack("<IBi", mods, 0, beatmap_id)
    return pkt(0, payload)


def pkt_match_ready() -> bytes:
    # ClientPacketId::MatchReady = 39
    return pkt(39, b"")


def decode_notifications(raw: bytes):
    pos = 0
    notes = []
    while pos + 7 <= len(raw):
        pid, _comp, plen = struct.unpack_from("<HBI", raw, pos)
        pos += 7
        if pos + plen > len(raw):
            break
        payload = raw[pos:pos + plen]
        pos += plen
        if pid == 24:
            msg, _ = read_osu_str(payload, 0)
            notes.append(msg)
    return notes


def decode_packet_ids(raw: bytes):
    pos = 0
    ids = []
    while pos + 7 <= len(raw):
        pid, _comp, plen = struct.unpack_from("<HBI", raw, pos)
        pos += 7
        if pos + plen > len(raw):
            break
        pos += plen
        ids.append(pid)
    return ids


def snapshot_db_rows(root: Path):
    """Compare every column in one consistent read. Only digests leave the connection."""
    tables = (
        "users", "admin_audit_logs", "beatmaps", "server_meta", "invite_codes",
        "password_reset_tokens", "web_sessions", "beatmap_rank_requests",
        "score_flags", "scores", "user_medals",
    )
    with contextlib.closing(open_db(root)) as db:
        db.execute("BEGIN")
        return {
            table: sorted(
                hashlib.sha256(repr(row).encode("utf-8")).digest()
                for row in db.execute(f"SELECT * FROM {table}")
            )
            for table in tables
        }


def compare_db_snapshots(before: dict, after: dict):
    diffs = []
    for key in sorted(set(before) | set(after)):
        if before.get(key) != after.get(key):
            diffs.append(f"table={key} before_len={len(before.get(key, []))} after_len={len(after.get(key, []))}")
    return diffs


def check_exact_audit_events(actual_rows, expected_events):
    """Compare exact ordered (actor_id, action, target_type, target_id, details) tuples."""
    norm_actual = [tuple(r) for r in actual_rows]
    norm_expected = [tuple(e) for e in expected_events]
    if len(norm_actual) != len(norm_expected):
        return False, f"audit count mismatch: actual={len(norm_actual)} expected={len(norm_expected)}"
    # Check duplicate exact tuples relative to expected multiplicity
    from collections import Counter
    if Counter(norm_actual) != Counter(norm_expected):
        return False, f"audit multiset mismatch: actual={norm_actual} expected={norm_expected}"
    for idx, (got, exp) in enumerate(zip(norm_actual, norm_expected)):
        if got != exp:
            return False, f"audit mismatch at index {idx}: actual={got} expected={exp}"
    return True, f"exact {len(norm_actual)} audit events verified (order, actor, action, target, details, 0 duplicates)"


def version_at_least(version_str: str, target: tuple[int, int, int]) -> bool:
    match = re.search(r"\b(\d+)\.(\d+)\.(\d+)\b", version_str)
    require(match is not None, f"Could not parse version string: {version_str!r}")
    return tuple(int(part) for part in match.groups()) >= target


def expected_pair_audit_ledger(fx: dict, *, redacted_invite: bool = False):
    owner_id = fx["owner"][0]
    act_id = fx["active_admin"][0]
    tgt_id = fx["target_admin"][0]
    sec_own_id = fx["sec_owner"][0]
    norm_id = fx["normal"][0]
    res_norm_id = fx["res_normal"][0]
    res_subj_id = fx["res_subj"][0]
    inv = fx["invite_code"]
    if redacted_invite:
        inv_ref = f"sha256:{hashlib.sha256(inv.encode()).hexdigest()[:12]}"
        inv_details = "max_uses=3 expires_in_hours=168"
    else:
        inv_ref = inv
        inv_details = ""
    trans = [
        (owner_id, "unrestrict_user", "user", str(tgt_id), "restricted 1 -> 0"),
        (owner_id, "restrict_user", "user", str(tgt_id), "restricted 0 -> 1"),
        (owner_id, "update_role", "user", str(tgt_id), "privileges 63 -> 1"),
        (owner_id, "unrestrict_user", "user", str(tgt_id), "restricted 1 -> 0"),
        (owner_id, "update_role", "user", str(tgt_id), "privileges 1 -> 63"),
        (owner_id, "restrict_user", "user", str(tgt_id), "restricted 0 -> 1"),
        (owner_id, "update_role", "user", str(norm_id), "privileges 1 -> 63"),
        (owner_id, "update_role", "user", str(norm_id), "privileges 63 -> 1"),
    ]
    return [
        (owner_id, "update_role", "user", str(act_id), "privileges 1 -> 63"),
        (owner_id, "update_role", "user", str(tgt_id), "privileges 1 -> 63"),
        (owner_id, "update_role", "user", str(sec_own_id), "privileges 1 -> 127"),
        (owner_id, "restrict_user", "user", str(res_norm_id), "restricted 0 -> 1: b1-fixture"),
        (owner_id, "restrict_user", "user", str(res_subj_id), "restricted 0 -> 1: b1-fixture"),
        (owner_id, "create_invite", "invite", inv_ref, inv_details),
        (owner_id, "restrict_user", "user", str(tgt_id), "restricted 0 -> 1: b1-auth02"),
        *trans,
        *trans,
    ]


def decode_bot_messages(raw: bytes):
    """Extract (sender, content, target) from ServerPacketId::SendMessage (7)."""
    pos = 0
    msgs = []
    while pos + 7 <= len(raw):
        pid, _comp, plen = struct.unpack_from("<HBI", raw, pos)
        pos += 7
        if pos + plen > len(raw):
            break
        payload = raw[pos:pos + plen]
        pos += plen
        if pid == 7:
            sender, p = read_osu_str(payload, 0)
            content, p = read_osu_str(payload, p)
            target, _p = read_osu_str(payload, p)
            msgs.append((sender, content, target))
    return msgs


def bancho_login(port: int, username: str) -> str:
    body = (
        f"{username}\n{PW_MD5}\n"
        "b20250101|7|0|00000000000000000000000000000000:"
        "00000000000000000000000000000000:"
        "00000000000000000000000000000000|0\n"
    ).encode("utf-8")
    with contextlib.closing(http.client.HTTPConnection(HOST, port, timeout=8)) as conn:
        conn.request("POST", "/", body)
        resp = conn.getresponse()
        _ = resp.read()
        tok = resp.getheader("cho-token", "")
        require(resp.status == 200 and tok and tok != "no", f"bancho login failed for {username}")
        return tok


def bancho_send(port: int, tok: str, packets: bytes) -> bytes:
    with contextlib.closing(http.client.HTTPConnection(HOST, port, timeout=8)) as conn:
        conn.request("POST", "/", packets, {"osu-token": tok})
        resp = conn.getresponse()
        raw = resp.read()
        require(resp.status == 200, f"bancho send HTTP {resp.status}")
        return raw


def register(port: int, username: str):
    st, _, raw = http_req(
        port, "POST", "/api/auth/register",
        body={"username": username, "email": f"{username}@example.org", "password": PW_PLAIN, "country": "TH"},
    )
    require(st == 201, f"register {username} HTTP {st}")
    data = json.loads(raw)
    return data["user"]["id"], username, data["token"]


def login(port: int, username: str) -> str:
    st, _, raw = http_req(port, "POST", "/api/auth/login", body={"username": username, "password": PW_PLAIN})
    require(st == 200, f"login {username} HTTP {st}")
    return json.loads(raw)["token"]


def make_replay_payload(seed_int: int) -> bytes:
    frames = ",".join(f"{16 + seed_int}|{100 + seed_int * 7 + i}|{200 + i}|{(i % 2) + 1}" for i in range(12)) + ","
    return lzma.compress(frames.encode("ascii"), format=lzma.FORMAT_ALONE)


def setup_environment(root: Path, cand_bin: Path):
    """Create all synthetic users, roles, beatmap, and 6 unique replay fixtures via real API + minimal SQL."""
    with Server(cand_bin, root, "setup") as srv:
        owner = register(srv.port, "OwnerB1")
        active_admin = register(srv.port, "ActiveAdminB1")
        target_admin = register(srv.port, "AdminTargetB1")
        normal = register(srv.port, "NormalB1")
        res_normal = register(srv.port, "ResNormalB1")
        res_subj = register(srv.port, "ResSubjB1")
        pub_subj = register(srv.port, "PubSubjB1")
        sec_owner = register(srv.port, "SecOwnerB1")
    promote_owner_cli(cand_bin, root, owner[1])
    with Server(cand_bin, root, "setup-roles") as srv:
        for acct, role in ((active_admin, "admin"), (target_admin, "admin"), (sec_owner, "owner")):
            st, _, raw = http_req(srv.port, "PATCH", f"/api/admin/users/{acct[0]}/role",
                                  token=owner[2], body={"role": role})
            require(st == 200, f"promote {acct[1]} -> {role} HTTP {st}: {raw[:120]!r}")
        for acct in (res_normal, res_subj):
            st, _, _ = http_req(srv.port, "PATCH", f"/api/admin/users/{acct[0]}/restrict",
                                token=owner[2], body={"restricted": True, "reason": "b1-fixture"})
            require(st == 200, f"restrict {acct[1]} HTTP {st}")
        # Create one invite so admin_revoke_invite / list_invites have real data
        st, _, raw = http_req(srv.port, "POST", "/api/admin/invites", token=owner[2], body={"max_uses": 3})
        require(st == 200, f"create invite HTTP {st}")
        invite_code = json.loads(raw)["code"]

    # Create 6 distinct LZMA replay payloads + beatmap
    payloads = {
        "res_van": make_replay_payload(1),   # score 1: ResSubjB1 Vanilla, SHA256
        "res_rx": make_replay_payload(2),    # score 2: ResSubjB1 RX, SHA256
        "res_null": make_replay_payload(3),  # score 3: ResSubjB1 Vanilla, NULL hash
        "pub_van": make_replay_payload(4),   # score 4: PubSubjB1 Vanilla, SHA256
        "pub_rx": make_replay_payload(5),    # score 5: PubSubjB1 RX, NULL hash
        "adm_self": make_replay_payload(6),  # score 6: AdminTargetB1 Vanilla, SHA256
    }
    require(len(set(payloads.values())) == 6, "replay payloads must be unique")

    maps = root / "data/beatmaps"
    maps.mkdir(exist_ok=True)
    for beatmap_id, data in MAP_FILES.items():
        (maps / f"{beatmap_id}.osu").write_bytes(data)
    rep_dir = root / "data/replays"
    rep_dir.mkdir(parents=True, exist_ok=True)
    with contextlib.closing(open_db(root)) as db, db:
        db.execute(
            "INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator,mode,status,stars,bpm,max_combo) "
            "VALUES(901,1901,?,'B1 Song','QA','Insane','QA',0,2,3.5,140.0,100)",
            (MAP_MD5,),
        )
        db.execute(
            "INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator,mode,status,stars,bpm,max_combo) "
            "VALUES(902,1902,?,'B11 Alt Song','QA','Hard','QA',0,0,3.0,130.0,90)",
            (MAP_MD5_2,),
        )
        rows = [
            (1, res_subj[0], 0, payloads["res_van"], True),
            (2, res_subj[0], 128, payloads["res_rx"], True),
            (3, res_subj[0], 0, payloads["res_null"], False),
            (4, pub_subj[0], 0, payloads["pub_van"], True),
            (5, pub_subj[0], 128, payloads["pub_rx"], False),
            (6, target_admin[0], 0, payloads["adm_self"], True),
        ]
        for sid, uid, mods, raw, with_hash in rows:
            digest = hashlib.sha256(raw).hexdigest() if with_hash else None
            ver = "cursor_simulated" if mods else "simulated_verified"
            db.execute(
                "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,"
                "count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,replay_hash,status,verification_status) "
                "VALUES(?,?,?,0,?,?,10,0,0,0,0,0,1,?,'X',100.0,50.0,?,2,?)",
                (sid, uid, MAP_MD5, 10000 + sid, 10, mods, digest, ver),
            )
            (rep_dir / f"{sid}.osr").write_bytes(raw)
        # Restrict SecOwnerB1 directly in DB (for AUTH17 restricted owner test)
        db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (sec_owner[0],))
        # Seed existing reset token, rank request, and score flag so AUTH20/H23 verify existing rows stay untouched.
        db.execute(
            "INSERT INTO password_reset_tokens(token_id,token_hash,user_id,created_by,expires_at) "
            "VALUES(?,?,?,?, '2099-01-01 00:00:00')",
            (RESET_SEED_ID, hashlib.sha256(b"b11-seed-secret").hexdigest(), normal[0], owner[0]),
        )
        db.execute(
            "INSERT INTO beatmap_rank_requests(beatmap_md5,requested_by,target_status,note) VALUES(?,?,2,'b11-seed')",
            (MAP_MD5_2, normal[0]),
        )
        db.execute(
            "INSERT INTO score_flags(score_id,user_id,flag_type,severity,details) VALUES(4,?,'qa_seed','low','b11')",
            (pub_subj[0],),
        )
        # Seed expired & revoked tokens
        expired_tok = "b1-expired-token"
        db.execute("INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES(?,?,'2001-01-01')",
                   (hashlib.sha256(expired_tok.encode()).hexdigest(), target_admin[0]))

    with Server(cand_bin, root, "setup-revoke") as srv:
        revoked_tok = login(srv.port, target_admin[1])
        st, _, _ = http_req(srv.port, "POST", "/api/auth/logout", token=revoked_tok, body={})
        require(st == 200, "logout revoked_tok failed")

    return {
        "owner": owner,
        "active_admin": active_admin,
        "target_admin": target_admin,
        "normal": normal,
        "res_normal": res_normal,
        "res_subj": res_subj,
        "pub_subj": pub_subj,
        "sec_owner": sec_owner,
        "payloads": payloads,
        "invite_code": invite_code,
        "expired_tok": expired_tok,
        "revoked_tok": revoked_tok,
    }


def payload_leaked(body: bytes, payloads: dict, exclude_key=None) -> str:
    for k, raw in payloads.items():
        if k == exclude_key:
            continue
        if raw in body:
            return k
    return ""


def check_stage(srv: Server, root: Path, fx: dict, stage_name: str, is_compat: bool):
    """Run AUTH01..AUTH40 checks against a running server stage. Returns dict[id -> (status, detail)]."""
    res = {}
    p = srv.port
    owner = fx["owner"]
    act_adm = fx["active_admin"]
    tgt_adm = fx["target_admin"]
    normal = fx["normal"]
    res_subj = fx["res_subj"]
    sec_owner = fx["sec_owner"]
    payloads = fx["payloads"]

    def rec(tid, status, detail=""):
        res[tid] = {"status": status, "detail": detail}

    # AUTH03: DB restricted flag persisted
    with contextlib.closing(open_db(root)) as db:
        flag, privs = db.execute("SELECT restricted, privileges FROM users WHERE id=?", (tgt_adm[0],)).fetchone()
    rec("AUTH03", "PASS" if flag == 1 and privs == 63 else "FAIL", f"restricted={flag} privileges={privs}")

    # AUTH04: Restricted Admin web session still valid (self /api/auth/me)
    st, _, raw = http_req(p, "GET", "/api/auth/me", token=tgt_adm[2])
    me = json.loads(raw)["user"] if st == 200 else {}
    rec("AUTH04", "PASS" if st == 200 and me.get("id") == tgt_adm[0] and me.get("restricted") is True else "FAIL",
        f"HTTP {st} restricted={me.get('restricted')}")

    # Exact full-row DB snapshot before unauthorized attempts (AUTH20 / H23)
    snap_before = snapshot_db_rows(root)

    # AUTH05: Restricted Admin denied Admin API (/api/admin/users)
    st, _, raw = http_req(p, "GET", "/api/admin/users", token=tgt_adm[2])
    rec("AUTH05", "PASS" if st == 403 else "FAIL", f"HTTP {st} (expected 403)")

    # AUTH06: Restricted Admin denied Audit Log (/api/admin/audit)
    st, _, _ = http_req(p, "GET", "/api/admin/audit", token=tgt_adm[2])
    rec("AUTH06", "PASS" if st == 403 else "FAIL", f"HTTP {st} (expected 403)")

    # Positive control for profile/replay (active admin can see restricted profile/replays)
    st_pos_prof, _, _ = http_req(p, "GET", f"/api/users/{res_subj[0]}", token=act_adm[2])
    st_pos_van, h_pos_van, raw_pos_van = http_req(p, "GET", "/api/replays/1", token=act_adm[2])
    st_pos_rx, h_pos_rx, raw_pos_rx = http_req(p, "GET", "/api/replays/2", token=act_adm[2])
    require(st_pos_prof == 200, f"{stage_name}: active admin profile control HTTP {st_pos_prof}")
    require(st_pos_van == 200 and payloads["res_van"] in raw_pos_van,
            f"{stage_name}: active admin Vanilla replay control HTTP {st_pos_van}")
    require(st_pos_rx == 200 and payloads["res_rx"] in raw_pos_rx,
            f"{stage_name}: active admin RX replay control HTTP {st_pos_rx}")

    # AUTH07: Restricted Admin denied OTHER restricted profile
    st, _, raw = http_req(p, "GET", f"/api/users/{res_subj[0]}", token=tgt_adm[2])
    has_private = (res_subj[1].encode() in raw) if st == 200 else False
    rec("AUTH07", "PASS" if st == 404 and not has_private else "FAIL", f"HTTP {st} leaked_username={has_private}")

    # AUTH08: Restricted Admin denied OTHER restricted Vanilla replay
    st, hdrs, raw = http_req(p, "GET", "/api/replays/1", token=tgt_adm[2])
    lk = payload_leaked(raw, payloads)
    rec("AUTH08", "PASS" if st == 404 and not lk and is_private_no_store(hdrs) else "FAIL",
        f"HTTP {st} leaked={lk or False} no_store={is_private_no_store(hdrs)}")

    # AUTH09: Restricted Admin denied OTHER restricted RX replay
    st, hdrs, raw = http_req(p, "GET", "/api/replays/2", token=tgt_adm[2])
    lk = payload_leaked(raw, payloads)
    rec("AUTH09", "PASS" if st == 404 and not lk and is_private_no_store(hdrs) else "FAIL",
        f"HTTP {st} leaked={lk or False} no_store={is_private_no_store(hdrs)}")

    # AUTH10: JSON Replay Data (/api/replays/{id}/data) — N/A on v0.4.5
    st_pub, _, _ = http_req(p, "GET", "/api/replays/4/data", token=act_adm[2])
    if is_compat:
        require(st_pub == 404, f"{stage_name}: unexpected /data endpoint HTTP {st_pub}")
        rec("AUTH10", "NOT APPLICABLE", "v0.4.5 predates /api/replays/{id}/data (positive control 404)")
    else:
        require(st_pub == 200, f"{stage_name}: public replay /data HTTP {st_pub}")
        st, hdrs, raw = http_req(p, "GET", "/api/replays/1/data", token=tgt_adm[2])
        rec("AUTH10", "PASS" if st == 404 and b"frames" not in raw and is_private_no_store(hdrs) else "FAIL",
            f"HTTP {st} no_store={is_private_no_store(hdrs)}")

    # AUTH11: osu!stable /web/osu-getreplay.php denied for restricted Admin acting as staff (Van + RX + NULL hash)
    a11_errs = []
    for sid in (1, 2, 3):
        st, hdrs, raw = http_req(p, "GET", f"/web/osu-getreplay.php?c={sid}&u={tgt_adm[1]}&h={PW_MD5}")
        lk = payload_leaked(raw, payloads)
        if st != 404 or lk or not is_private_no_store(hdrs):
            a11_errs.append(f"c={sid}:HTTP={st},leak={lk or False},no_store={is_private_no_store(hdrs)}")
    rec("AUTH11", "PASS" if not a11_errs else "FAIL", "; ".join(a11_errs) or "c=1,2,3 all 404 + no-store + no payload")

    # AUTH12 & AUTH13: Bancho staff commands & Multiplayer referee commands (stale session simulation!)
    player_b = bancho_login(p, normal[1])
    tgt_b = bancho_login(p, tgt_adm[1])
    # Positive control: Normal player creates room; check admin join denied when restricted
    bancho_send(p, player_b, pkt_match_create("B1 Room", MAP_MD5))
    _, _, rm_raw = http_req(p, "GET", "/api/multiplayer")
    rooms = json.loads(rm_raw)
    require(len(rooms) == 1, f"{stage_name}: normal player failed to create MP room")
    match_id = rooms[0]["id"]
    # Try stale restricted session join (simulate session cached with restricted=false directly via login before restrict)
    bancho_send(p, tgt_b, pkt_public_msg("#osu", "!announce b1_hacked_bancho"))
    bancho_send(p, tgt_b, pkt_public_msg("#osu", "!rank loved"))
    bancho_send(p, tgt_b, pkt_public_msg("#osu", f"!setrole {normal[1]} admin"))
    help_raw = bancho_send(p, tgt_b, pkt_public_msg("#osu", "!help"))
    help_msgs = " ".join(m[1] for m in decode_bot_messages(help_raw))
    with contextlib.closing(open_db(root)) as db:
        a12_ann = db.execute("SELECT value FROM server_meta WHERE key='live_announcement'").fetchone()
        a12_bm = db.execute("SELECT status FROM beatmaps WHERE md5=?", (MAP_MD5,)).fetchone()[0]
        a12_priv = db.execute("SELECT privileges FROM users WHERE id=?", (normal[0],)).fetchone()[0]
    a12_ok = ("!announce" not in help_msgs and "!setrole" not in help_msgs
              and a12_ann is None and a12_bm == 2 and a12_priv == 1)
    rec("AUTH12", "PASS" if a12_ok else "FAIL",
        f"help_leak={('!announce' in help_msgs or '!setrole' in help_msgs)} ann={a12_ann} bm={a12_bm} norm_priv={a12_priv}")

    # Unrestrict? No — test stale session directly by logging in ActiveAdmin BEFORE DB restrict in room!
    act_b = bancho_login(p, act_adm[1])
    bancho_send(p, act_b, pkt_match_join(match_id))
    _, _, rm_j = http_req(p, "GET", "/api/multiplayer")
    require(json.loads(rm_j)[0]["player_count"] == 2, f"{stage_name}: active admin failed to join MP room")
    with contextlib.closing(open_db(root)) as db, db:
        db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
    try:
        # Stale Bancho session now restricted in DB tries !mp kick, !mp mods, !mp host, !mp start, MatchCreate
        bancho_send(p, act_b, pkt_public_msg("#multiplayer", f"!mp kick {normal[1]}"))
        bancho_send(p, act_b, pkt_public_msg("#multiplayer", "!mp mods HDHR"))
        bancho_send(p, act_b, pkt_public_msg("#multiplayer", f"!mp host {act_adm[1]}"))
        bancho_send(p, act_b, pkt_public_msg("#multiplayer", "!mp start"))
        bancho_send(p, act_b, pkt_public_msg("#osu", "!announce b1_stale_mp_hack"))
        bancho_send(p, act_b, pkt_match_create("ShouldFailRoom", MAP_MD5))
        _, _, rm_a = http_req(p, "GET", "/api/multiplayer")
        rooms_after = json.loads(rm_a)
        a13_ok = (
            len(rooms_after) == 1
            and rooms_after[0]["player_count"] == 2
            and rooms_after[0]["mods"] == 0
            and rooms_after[0].get("in_progress") is False
            and rooms_after[0].get("host_id", normal[0]) == normal[0]
        )
        rec("AUTH13", "PASS" if a13_ok else "FAIL",
            f"rooms={len(rooms_after)} count={rooms_after[0]['player_count']} mods={rooms_after[0]['mods']} in_prog={rooms_after[0].get('in_progress')}")

        # AUTH32: Restrict after login using cached web session
        st_32, _, _ = http_req(p, "GET", "/api/admin/users", token=act_adm[2])
        rec("AUTH32", "PASS" if st_32 == 403 else "FAIL", f"HTTP {st_32} (stale active admin token after DB restrict)")
    finally:
        with contextlib.closing(open_db(root)) as db, db:
            db.execute("UPDATE users SET restricted = 0 WHERE id = ?", (act_adm[0],))

    # AUTH14..AUTH19: Forbidden mutations by restricted Admin / restricted Owner
    st14, _, _ = http_req(p, "PATCH", f"/api/admin/users/{normal[0]}/role", token=tgt_adm[2], body={"role": "admin"})
    rec("AUTH14", "PASS" if st14 == 403 else "FAIL", f"HTTP {st14}")
    st15, _, _ = http_req(p, "PATCH", f"/api/admin/beatmaps/{MAP_MD5}/status", token=tgt_adm[2], body={"status": 5})
    rec("AUTH15", "PASS" if st15 == 403 else "FAIL", f"HTTP {st15}")
    st16, _, _ = http_req(p, "PATCH", f"/api/admin/users/{normal[0]}/restrict", token=tgt_adm[2], body={"restricted": True})
    rec("AUTH16", "PASS" if st16 == 403 else "FAIL", f"HTTP {st16}")
    # AUTH17: Restricted secondary Owner denied owner-only operation
    st17, _, _ = http_req(p, "PATCH", f"/api/admin/users/{normal[0]}/role", token=sec_owner[2], body={"role": "admin"})
    rec("AUTH17", "PASS" if st17 == 403 else "FAIL", f"HTTP {st17}")
    # AUTH18: Restricted Admin cannot unrestrict self
    st18, _, _ = http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/restrict", token=tgt_adm[2], body={"restricted": False})
    rec("AUTH18", "PASS" if st18 == 403 else "FAIL", f"HTTP {st18}")
    # AUTH19: Restricted Admin cannot promote self to owner
    st19, _, _ = http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/role", token=tgt_adm[2], body={"role": "owner"})
    rec("AUTH19", "PASS" if st19 == 403 else "FAIL", f"HTTP {st19}")

    # Additional moderation endpoints checks (invites, announcement, reset-token, plus Candidate-only endpoints)
    extra_errs = []
    for method, path, body in (
        ("GET", "/api/admin/invites", None),
        ("POST", "/api/admin/invites", {"max_uses": 1}),
        ("DELETE", f"/api/admin/invites/{fx['invite_code']}", None),
        ("POST", f"/api/admin/users/{normal[0]}/reset-token", None),
        ("PUT", "/api/admin/announcement", {"message": "b1_hacked_http"}),
    ):
        st, _, _ = http_req(p, method, path, token=tgt_adm[2], body=body)
        if st != 403:
            extra_errs.append(f"{method} {path}={st}")
    if not is_compat:
        for method, path, body in (
            ("GET", "/api/admin/flags", None),
            ("GET", "/api/admin/rank-requests", None),
            ("POST", "/api/admin/scores/reverify", {"limit": 1}),
            ("GET", "/metrics", None),
        ):
            st, _, _ = http_req(p, method, path, token=tgt_adm[2], body=body)
            if st != 403:
                extra_errs.append(f"{method} {path}={st}")
    rec("AUTH_EXTRA", "PASS" if not extra_errs else "FAIL",
        "; ".join(extra_errs) or "all extra staff endpoints 403")

    # AUTH20 / H23: Exact full-row zero DB side effects from all denied requests (including reset-token)
    snap_after = snapshot_db_rows(root)
    db_diffs = compare_db_snapshots(snap_before, snap_after)
    rec("AUTH20", "PASS" if not db_diffs else "FAIL",
        "exact zero DB mutations across 11 tables" if not db_diffs else "DIFF: " + "; ".join(db_diffs))
    rt_same = snap_before["password_reset_tokens"] == snap_after["password_reset_tokens"]
    rec("H23", "PASS" if rt_same else "FAIL",
        f"reset-token denied left {len(snap_after['password_reset_tokens'])} exact row(s) untouched" if rt_same else "password_reset_tokens mutated")

    # AUTH21: Active Admin still works
    st21a, _, _ = http_req(p, "GET", "/api/admin/users", token=act_adm[2])
    st21b, _, _ = http_req(p, "GET", "/api/admin/audit", token=act_adm[2])
    rec("AUTH21", "PASS" if st21a == 200 and st21b == 200 else "FAIL", f"users={st21a} audit={st21b}")

    # AUTH22: Owner still works
    st22a, _, _ = http_req(p, "GET", "/api/admin/users", token=owner[2])
    st22b, _, _ = http_req(p, "GET", "/api/replays/1", token=owner[2])
    rec("AUTH22", "PASS" if st22a == 200 and st22b == 200 else "FAIL", f"users={st22a} replay={st22b}")

    # AUTH23: Normal Player denied Staff API
    st23, _, _ = http_req(p, "GET", "/api/admin/users", token=normal[2])
    rec("AUTH23", "PASS" if st23 == 403 else "FAIL", f"HTTP {st23}")

    # AUTH24: Public replays (Van SHA256 & RX NULL hash) still downloadable
    st24a, _, r24a = http_req(p, "GET", "/api/replays/4")
    st24b, _, r24b = http_req(p, "GET", "/api/replays/5")
    rec("AUTH24", "PASS" if st24a == 200 and payloads["pub_van"] in r24a and st24b == 200 and payloads["pub_rx"] in r24b else "FAIL",
        f"pub_van={st24a} pub_rx={st24b}")

    # AUTH25: Restricted self-profile allowed per existing policy
    st25, _, r25 = http_req(p, "GET", f"/api/users/{tgt_adm[0]}", token=tgt_adm[2])
    rec("AUTH25", "PASS" if st25 == 200 and json.loads(r25)["user"]["id"] == tgt_adm[0] else "FAIL", f"HTTP {st25}")

    # AUTH26: Restricted self-replay via osu!stable allowed per existing policy
    st26, _, r26 = http_req(p, "GET", f"/web/osu-getreplay.php?c=6&u={tgt_adm[1]}&h={PW_MD5}")
    rec("AUTH26", "PASS" if st26 == 200 and r26 == payloads["adm_self"] else "FAIL", f"HTTP {st26}")

    # AUTH27: Restricted self-replay via Web API denied per existing policy (staff-only for restricted)
    st27, _, r27 = http_req(p, "GET", "/api/replays/6", token=tgt_adm[2])
    rec("AUTH27", "PASS" if st27 == 404 and payloads["adm_self"] not in r27 else "FAIL", f"HTTP {st27}")

    # AUTH33..AUTH35: Revoked, expired, invalid tokens denied
    st33, _, _ = http_req(p, "GET", "/api/admin/users", token=fx["revoked_tok"])
    rec("AUTH33", "PASS" if st33 == 401 else "FAIL", f"HTTP {st33}")
    st34, _, _ = http_req(p, "GET", "/api/admin/users", token=fx["expired_tok"])
    rec("AUTH34", "PASS" if st34 == 401 else "FAIL", f"HTTP {st34}")
    st35, _, _ = http_req(p, "GET", "/api/admin/users", token="invalid-b1-token")
    rec("AUTH35", "PASS" if st35 == 401 else "FAIL", f"HTTP {st35}")

    # In RED runs against unpatched fallback, revert any mutated fixture ONLY when
    # AUTH20 already recorded FAIL, so later stages test against the clean fixture.
    if res["AUTH20"]["status"] != "PASS":
        with contextlib.closing(open_db(root)) as db, db:
            db.execute("UPDATE beatmaps SET status = 2 WHERE md5 = ?", (MAP_MD5,))
            db.execute("DELETE FROM server_meta WHERE key = 'live_announcement'")
            db.execute("UPDATE invite_codes SET revoked = 0 WHERE code = ?", (fx["invite_code"],))
            db.execute("UPDATE users SET privileges = 1, restricted = 0 WHERE id = ?", (normal[0],))
            db.execute("UPDATE users SET privileges = 63, restricted = 1 WHERE id = ?", (tgt_adm[0],))
            db.execute("UPDATE users SET privileges = 63, restricted = 0 WHERE id = ?", (act_adm[0],))
            db.execute("DELETE FROM password_reset_tokens WHERE token_id != ?", (RESET_SEED_ID,))
    return res


def run_transitions(binary: Path, root: Path, fx: dict, is_compat: bool):
    """Test AUTH28..AUTH31 (unrestrict, demote-while-restricted, promote-while-active)."""
    owner = fx["owner"]
    tgt_adm = fx["target_admin"]
    normal = fx["normal"]
    out = {}
    with Server(binary, root, "transitions") as srv:
        p = srv.port
        # AUTH28: Unrestrict -> Admin restored from preserved DB role
        st, _, _ = http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/restrict", token=owner[2], body={"restricted": False})
        require(st == 200, f"unrestrict HTTP {st}")
        st28, _, _ = http_req(p, "GET", "/api/admin/users", token=tgt_adm[2])
        out["AUTH28"] = {"status": "PASS" if st28 == 200 else "FAIL", "detail": f"HTTP {st28}"}

        # Re-restrict then demote during restriction (AUTH29), then unrestrict (AUTH30)
        require(http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/restrict", token=owner[2], body={"restricted": True})[0] == 200, "re-restrict")
        st29, _, _ = http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/role", token=owner[2], body={"role": "player"})
        out["AUTH29"] = {"status": "PASS" if st29 == 200 else "FAIL", "detail": f"demote HTTP {st29}"}
        require(http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/restrict", token=owner[2], body={"restricted": False})[0] == 200, "unrestrict after demote")
        st30, _, _ = http_req(p, "GET", "/api/admin/users", token=tgt_adm[2])
        out["AUTH30"] = {"status": "PASS" if st30 == 403 else "FAIL", "detail": f"HTTP {st30} (expected 403 after demote)"}

        # Restore tgt_adm to admin & restricted for subsequent stages
        require(http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/role", token=owner[2], body={"role": "admin"})[0] == 200, "restore admin role")
        require(http_req(p, "PATCH", f"/api/admin/users/{tgt_adm[0]}/restrict", token=owner[2], body={"restricted": True})[0] == 200, "re-restrict admin")

        # AUTH31: Promote normal player during active session -> immediate access, then demote back
        require(http_req(p, "GET", "/api/admin/users", token=normal[2])[0] == 403, "normal before promote")
        require(http_req(p, "PATCH", f"/api/admin/users/{normal[0]}/role", token=owner[2], body={"role": "admin"})[0] == 200, "promote normal")
        st31, _, _ = http_req(p, "GET", "/api/admin/users", token=normal[2])
        out["AUTH31"] = {"status": "PASS" if st31 == 200 else "FAIL", "detail": f"HTTP {st31} (immediate after promote)"}
        require(http_req(p, "PATCH", f"/api/admin/users/{normal[0]}/role", token=owner[2], body={"role": "player"})[0] == 200, "demote normal back")
    return out


def check_auth39_db_failure(binary: Path, src_root: Path, fx: dict):
    """AUTH39: Rename users table on a disposable copy after warming web+Bancho sessions -> must fail closed."""
    with tempfile.TemporaryDirectory(prefix="b1-auth39-") as td:
        root = Path(td).resolve()
        shutil.copytree(src_root / "data", root / "data")
        act_adm = fx["active_admin"]
        res_subj = fx["res_subj"]
        payloads = fx["payloads"]
        with Server(binary, root, "auth39") as srv:
            p = srv.port
            # Warm web token cache and Bancho session cache
            require(http_req(p, "GET", "/api/admin/users", token=act_adm[2])[0] == 200, "auth39 warmup")
            bancho_tok = bancho_login(p, act_adm[1])
            with contextlib.closing(open_db(root)) as db, db:
                db.execute("ALTER TABLE users RENAME TO users_gone")
            try:
                errs = []
                for path in ("/api/admin/users", f"/api/users/{res_subj[0]}", "/api/replays/1",
                             f"/web/osu-getreplay.php?c=1&u={act_adm[1]}&h={PW_MD5}"):
                    st, _, raw = http_req(p, "GET", path, token=act_adm[2])
                    if 200 <= st < 300 or payload_leaked(raw, payloads):
                        errs.append(f"{path}:HTTP={st}")
                bancho_send(p, bancho_tok, pkt_public_msg("#osu", "!announce db_fail_hack"))
            finally:
                with contextlib.closing(open_db(root)) as db, db:
                    db.execute("ALTER TABLE users_gone RENAME TO users")
            with contextlib.closing(open_db(root)) as db:
                ann = db.execute("SELECT value FROM server_meta WHERE key='live_announcement'").fetchone()
            if ann is not None:
                errs.append(f"bancho_mutated_ann={ann}")
        return {"status": "PASS" if not errs else "FAIL", "detail": "; ".join(errs) or "fail-closed across HTTP+Bancho"}


def run_pair_mode(cand_bin: Path, fb_bin: Path, with_backup: bool, json_out: Path | None):
    cand_sha = sha256_file(cand_bin)
    fb_sha = sha256_file(fb_bin)
    with tempfile.TemporaryDirectory(prefix="b1-pair-") as td:
        root = Path(td).resolve()
        fx = setup_environment(root, cand_bin)
        cand_version = probe_version(cand_bin, root)
        print(f"candidate={cand_sha} ({cand_version})")
        fb_version = probe_version(fb_bin, root)
        print(f"fallback={fb_sha} ({fb_version})")
        # Only the legacy compat branch predates the replay data endpoint.
        is_compat = " 0.4.5 (" in fb_version and fb_version.endswith("-compat)")
        redacted_invite = version_at_least(cand_version, (0, 4, 20))

        # AUTH01 & AUTH02 recorded from real API setup & initial admin state
        report = {
            "candidate_sha256": cand_sha,
            "fallback_sha256": fb_sha,
            "stages": {},
            "summary": {},
        }
        with Server(cand_bin, root, "cand-pre") as srv:
            st01, _, _ = http_req(srv.port, "GET", "/api/admin/users", token=fx["target_admin"][2])
            require(st01 == 200, f"AUTH01 active admin before restrict HTTP {st01}")
            st02, _, _ = http_req(srv.port, "PATCH", f"/api/admin/users/{fx['target_admin'][0]}/restrict",
                                  token=fx["owner"][2], body={"restricted": True, "reason": "b1-auth02"})
            require(st02 == 200, f"AUTH02 restrict admin HTTP {st02}")
            report["stages"]["pre_cand"] = check_stage(srv, root, fx, "pre_cand", False)
            report["stages"]["pre_cand"]["AUTH01"] = {"status": "PASS", "detail": f"HTTP {st01}"}
            report["stages"]["pre_cand"]["AUTH02"] = {"status": "PASS", "detail": f"HTTP {st02}"}
            if with_backup:
                snapshot.backup(root, root / "backups")

        # Fallback stage + AUTH36 restart while restricted
        with Server(fb_bin, root, "fallback-1") as srv:
            report["stages"]["fallback"] = check_stage(srv, root, fx, "fallback-1", is_compat)
        with Server(fb_bin, root, "fallback-restart") as srv:
            st36a, _, _ = http_req(srv.port, "GET", "/api/admin/users", token=fx["target_admin"][2])
            st36b, _, r36b = http_req(srv.port, "GET", "/api/replays/1", token=fx["target_admin"][2])
            report["stages"]["fallback"]["AUTH36"] = {
                "status": "PASS" if st36a == 403 and st36b == 404 and not payload_leaked(r36b, fx["payloads"]) else "FAIL",
                "detail": f"after restart: users={st36a} replay1={st36b}",
            }
        report["stages"]["fallback"].update(run_transitions(fb_bin, root, fx, is_compat))

        # Re-upgrade Candidate + AUTH37 restart
        with Server(cand_bin, root, "reupgrade-1") as srv:
            report["stages"]["reupgrade"] = check_stage(srv, root, fx, "reupgrade-1", False)
        with Server(cand_bin, root, "reupgrade-restart") as srv:
            st37a, _, _ = http_req(srv.port, "GET", "/api/admin/users", token=fx["target_admin"][2])
            st37b, _, r37b = http_req(srv.port, "GET", "/api/replays/2", token=fx["target_admin"][2])
            report["stages"]["reupgrade"]["AUTH37"] = {
                "status": "PASS" if st37a == 403 and st37b == 404 and not payload_leaked(r37b, fx["payloads"]) else "FAIL",
                "detail": f"after restart: users={st37a} replay2={st37b}",
            }
        report["stages"]["reupgrade"].update(run_transitions(cand_bin, root, fx, False))

        # AUTH38: Repeat downgrade/upgrade 3 rounds
        cyc_errs = []
        for cyc in (1, 2, 3):
            for label, b in ((f"fb-c{cyc}", fb_bin), (f"cand-c{cyc}", cand_bin)):
                with Server(b, root, label) as srv:
                    for path, exp in (("/api/admin/users", 403), (f"/api/users/{fx['res_subj'][0]}", 404),
                                      ("/api/replays/1", 404), ("/api/replays/2", 404)):
                        st, _, raw = http_req(srv.port, "GET", path, token=fx["target_admin"][2])
                        if st != exp or payload_leaked(raw, fx["payloads"]):
                            cyc_errs.append(f"{label} {path}={st}")
        report["stages"]["reupgrade"]["AUTH38"] = {
            "status": "PASS" if not cyc_errs else "FAIL",
            "detail": "; ".join(cyc_errs) or "3x downgrade/re-upgrade PASS",
        }

        # AUTH39: DB lookup failure fail-closed (both Fallback & Candidate)
        a39_fb = check_auth39_db_failure(fb_bin, root, fx)
        a39_cand = check_auth39_db_failure(cand_bin, root, fx)
        report["stages"]["fallback"]["AUTH39"] = a39_fb
        report["stages"]["reupgrade"]["AUTH39"] = a39_cand

        # Optional Backup -> Restore -> Fallback -> Re-upgrade restricted Admin drill
        if with_backup:
            snap_dir = next((root / "backups").glob("20*"))
            restored = root / "restored-drill"
            snapshot.restore(snap_dir, restored)
            with Server(fb_bin, restored, "restore-fb") as srv:
                require(http_req(srv.port, "GET", "/api/admin/users", token=fx["target_admin"][2])[0] == 403,
                        "restore->fallback users != 403")
                require(http_req(srv.port, "GET", "/api/replays/1", token=fx["target_admin"][2])[0] == 404,
                        "restore->fallback replay1 != 404")
                require(http_req(srv.port, "GET", "/api/replays/2", token=fx["target_admin"][2])[0] == 404,
                        "restore->fallback replay2 != 404")
            with Server(cand_bin, restored, "restore-cand") as srv:
                require(http_req(srv.port, "GET", "/api/admin/users", token=fx["target_admin"][2])[0] == 403,
                        "restore->candidate users != 403")
            report["backup_restore_restricted_admin"] = "PASS"

        # H01..H20: Independent fresh stale-session Bancho & MP suite on Candidate and Fallback
        report["h_suite_candidate"] = run_h_suite(cand_bin, root, fx, False, "cand")
        report["h_suite_fallback"] = run_h_suite(fb_bin, root, fx, is_compat, "fb")
        report["stages"]["reupgrade"]["H21"] = {
            "status": "PASS" if (
                report["stages"]["pre_cand"]["AUTH21"]["status"] == "PASS"
                and report["stages"]["pre_cand"]["AUTH22"]["status"] == "PASS"
                and report["stages"]["fallback"]["AUTH21"]["status"] == "PASS"
                and report["stages"]["reupgrade"]["AUTH22"]["status"] == "PASS"
            ) else "FAIL",
            "detail": "active admin and owner positive controls across all stages",
        }
        report["stages"]["reupgrade"]["H22"] = {
            "status": "PASS" if (
                report["stages"]["fallback"]["AUTH39"]["status"] == "PASS"
                and report["stages"]["reupgrade"]["AUTH39"]["status"] == "PASS"
            ) else "FAIL",
            "detail": "DB lookup failure fail-closed on both Fallback and Candidate",
        }
        report["stages"]["reupgrade"]["H29"] = {
            "status": "PASS" if (
                report["stages"]["fallback"]["AUTH36"]["status"] == "PASS"
                and report["stages"]["reupgrade"]["AUTH37"]["status"] == "PASS"
                and report["stages"]["reupgrade"]["AUTH38"]["status"] == "PASS"
            ) else "FAIL",
            "detail": "authorization preserved across fallback restart, re-upgrade, and 3x cycle",
        }
        report["stages"]["reupgrade"]["H30"] = {
            "status": "PASS" if report.get("backup_restore_restricted_admin") == "PASS" else "NOT APPLICABLE",
            "detail": "backup/restore preserves restricted staff policy" if with_backup else "run with --with-backup-restore",
        }

                # AUTH40: Exact audit event ledger + SQLite integrity / FK check
        with contextlib.closing(open_db(root)) as db:
            ic = db.execute("PRAGMA integrity_check").fetchall()
            fk = db.execute("PRAGMA foreign_key_check").fetchall()
            aud_rows = db.execute(
                "SELECT actor_id, action, target_type, target_id, details FROM admin_audit_logs ORDER BY id"
            ).fetchall()
        aud_ok, aud_detail = check_exact_audit_events(
            aud_rows, expected_pair_audit_ledger(fx, redacted_invite=redacted_invite)
        )
        a40_ok = ic == [("ok",)] and fk == [] and aud_ok
        report["stages"]["reupgrade"]["AUTH40"] = {
            "status": "PASS" if a40_ok else "FAIL",
            "detail": f"integrity={ic} fk={len(fk)} {aud_detail}",
        }

        # Print concise comparison table
        print("\n=== KEY GPT FINDING COMPARISON ===")
        for stage in ("pre_cand", "fallback", "reupgrade"):
            s = report["stages"][stage]
            print(f"{stage:10s} admin/users={s['AUTH05']['detail']} profile={s['AUTH07']['detail']} "
                  f"van={s['AUTH08']['detail']} rx={s['AUTH09']['detail']} "
                  f"stable={s['AUTH11']['detail'][:25]} bancho={s['AUTH12']['status']} mp={s['AUTH13']['status']}")

        failures = []
        for stage, items in report["stages"].items():
            for tid, info in sorted(items.items()):
                if info["status"] == "FAIL":
                    failures.append(f"{stage}:{tid}:{info['detail']}")
        for hkey in ("h_suite_candidate", "h_suite_fallback"):
            for tid, info in sorted(report.get(hkey, {}).items()):
                if info["status"] == "FAIL":
                    failures.append(f"{hkey}:{tid}:{info['detail']}")
        report["failures"] = failures
        report["ok"] = len(failures) == 0

        if json_out:
            json_out.parent.mkdir(parents=True, exist_ok=True)
            json_out.write_text(json.dumps(report, indent=2), encoding="utf-8")

        if failures:
            print(f"\nFAIL ({len(failures)} failures):")
            for f in failures:
                print(f"  - {f}")
            return 1
        print("\nPASS: ALL applicable AUTH01..AUTH40 checks passed!")
        return 0


def run_standalone_fallback(fb_bin: Path, json_out: Path | None):
    """Run all applicable AUTH checks against a single source-built Modern Fallback binary."""
    fb_sha = sha256_file(fb_bin)
    with tempfile.TemporaryDirectory(prefix="b1-standalone-") as td:
        root = Path(td).resolve()
        fx = setup_environment(root, fb_bin)
        print(f"standalone_fallback={fb_sha} ({probe_version(fb_bin, root)})")
        with Server(fb_bin, root, "standalone-pre") as srv:
            st01, _, _ = http_req(srv.port, "GET", "/api/admin/users", token=fx["target_admin"][2])
            require(st01 == 200, f"AUTH01 HTTP {st01}")
            st02, _, _ = http_req(srv.port, "PATCH", f"/api/admin/users/{fx['target_admin'][0]}/restrict",
                                  token=fx["owner"][2], body={"restricted": True, "reason": "b1-standalone"})
            require(st02 == 200, f"AUTH02 HTTP {st02}")
            stage1 = check_stage(srv, root, fx, "standalone-1", True)
        with Server(fb_bin, root, "standalone-restart") as srv:
            stage2 = check_stage(srv, root, fx, "standalone-2", True)
        trans = run_transitions(fb_bin, root, fx, True)
        a39 = check_auth39_db_failure(fb_bin, root, fx)
        mp = run_h_suite(fb_bin, root, fx, True, "standalone")
        all_items = {**stage1, "AUTH39": a39, **trans, **mp}
        failures = [f"s1:{k}:{v['detail']}" for k, v in stage1.items() if v["status"] == "FAIL"]
        failures += [f"s2:{k}:{v['detail']}" for k, v in stage2.items() if v["status"] == "FAIL"]
        failures += [f"tr:{k}:{v['detail']}" for k, v in trans.items() if v["status"] == "FAIL"]
        failures += [f"mp:{k}:{v['detail']}" for k, v in mp.items() if v["status"] == "FAIL"]
        if a39["status"] == "FAIL":
            failures.append(f"s1:AUTH39:{a39['detail']}")
        if json_out:
            json_out.parent.mkdir(parents=True, exist_ok=True)
            json_out.write_text(json.dumps({"fallback_sha256": fb_sha, "items": all_items, "failures": failures}, indent=2))
        if failures:
            print(f"FAIL standalone fallback ({len(failures)} failures): {failures}")
            return 1
        print("PASS: standalone Modern Fallback B.1 staff authorization checks PASS (2 restarts + transitions + AUTH39)")
        return 0


def run_identity_tests():
    """ID01..ID16: Test-only binary identity policy checks on scripts/test-round-a2.py."""
    results = {}

    def rec(tid, ok, msg):
        results[tid] = ("PASS" if ok else "FAIL", msg)
        print(f"{tid} {'PASS' if ok else 'FAIL'} | {msg}")

    with tempfile.TemporaryDirectory(prefix="b1-id-") as td:
        root = Path(td).resolve()
        # ID01: Old 6-key pins JSON accepted only for reviewed historical-a3 set
        old_pins = dict(a2.PINS)
        pfile = root / "old.json"
        pfile.write_text(json.dumps(old_pins))
        try:
            loaded = a2.load_pins(pfile)
            rec("ID01", loaded == old_pins, "legacy 6-key reviewed historical-a3 pins accepted")
        except Exception as exc:
            rec("ID01", False, str(exc))

        # ID02: Versioned B.1 sandbox inventory accepted only for reviewed round-b1 set
        b1_map = getattr(a2, "REVIEWED_MODERN_COMPAT", None)
        if not isinstance(b1_map, dict) or "b1" not in b1_map or not a2.is_hex64(b1_map["b1"]):
            rec("ID02", False, "REVIEWED_MODERN_COMPAT['b1'] not yet defined in test-round-a2.py")
            rec("ID15", False, "cannot verify B.1 rejection of old A.3 modern digest before schema exists")
        else:
            b1_doc = {
                "schema_version": "b1-sandbox-v1",
                "modern_compat_revision": "b1",
                "pins": a2.identity.get_inventory("round-b1").pins(),
            }
            pfile.write_text(json.dumps(b1_doc))
            try:
                loaded = a2.load_pins(pfile)
                rec("ID02", loaded == b1_doc["pins"], "b1-sandbox-v1 reviewed round-b1 inventory accepted")
            except Exception as exc:
                rec("ID02", False, str(exc))

            # ID15: Old vulnerable A.3 fallback rejected as B.1
            bad_old = json.loads(json.dumps(b1_doc))
            bad_old["pins"]["modern-compat"] = OLD_A3_MODERN_SHA
            pfile.write_text(json.dumps(bad_old))
            try:
                a2.load_pins(pfile)
                rec("ID15", False, "old vulnerable fallback accepted as B.1!")
            except a2.Failure:
                rec("ID15", True, "old vulnerable A.3 fallback rejected as B.1")

        # ID03..ID14 offline checks
        fake = root / "fake"
        fake.write_bytes(b"binary-content")
        fake.chmod(0o700)
        fake_sha = sha256_file(fake)
        rec("ID03", a2.check_identity(fake, "a" * 64, "candidate") == "IDENTITY FAIL", "wrong SHA rejected")
        rec("ID06", a2.check_identity(fake, a2.PINS["modern-compat"], "candidate") == "IDENTITY FAIL", "swap rejected")
        rec("ID07", a2.check_identity(fake, fake_sha, "candidate", fake_sha) == "IDENTITY FAIL", "cand==fallback rejected")
        rec("ID08", a2.check_identity(fake, a2.PINS["instrumented"], "candidate") == "IDENTITY FAIL", "instrumented as normal rejected")
        rec("ID09", a2.check_identity(root / "missing", a2.PINS["candidate"], "candidate") == "IDENTITY FAIL", "missing rejected")
        empty = root / "empty"
        empty.write_bytes(b"")
        empty.chmod(0o700)
        rec("ID10", a2.check_identity(empty, sha256_file(empty), "candidate") == "IDENTITY FAIL", "empty rejected")
        sym = root / "sym"
        sym.symlink_to(fake)
        rec("ID11", a2.check_identity(sym, fake_sha, "candidate") == "IDENTITY FAIL", "symlink rejected")
        rec("ID12", a2.check_identity(fake, fake_sha, "unknown_role") == "IDENTITY FAIL", "unknown role rejected")

        dup = dict(old_pins, instrumented=old_pins["candidate"])
        pfile.write_text(json.dumps(dup))
        try:
            a2.load_pins(pfile)
            rec("ID13", False, "duplicate digest accepted")
        except a2.Failure:
            rec("ID13", True, "duplicate digest rejected")

        arb_mod = dict(old_pins, **{"modern-compat": "f" * 64})
        pfile.write_text(json.dumps(arb_mod))
        try:
            a2.load_pins(pfile)
            rec("ID14", False, "arbitrary modern-compat digest accepted")
        except a2.Failure:
            rec("ID14", True, "arbitrary modern-compat digest rejected")

        # ID04 / ID05: verify version/commit mismatch logic without executing unreviewed binaries
        cand_spec = a2.identity.get_inventory("historical-a3").artifacts["candidate"]
        for tid, out_str in (("ID04", "osu!RustMambo 9.9.9 (bad)"), ("ID05", "osu!RustMambo 0.4.14 (0000000000000000000000000000000000000000)")):
            try:
                a2.identity.verify_version_output(out_str, cand_spec)
                rec(tid, False, f"accepted {out_str}")
            except a2.identity.IdentityError as exc:
                rec(tid, "version or commit mismatch" in str(exc), f"rejected: {exc}")

        # ID16: Production rollback-preflight.py must NOT trust B.1 or A.3 digests
        gate = SimpleNamespace(**runpy.run_path(str(HERE / "rollback-preflight.py")))
        blocked_ok = OLD_A3_MODERN_SHA not in gate.TARGETS and all(s not in gate.TARGETS for s in RETIRED_MODERN_SHAS)
        if isinstance(b1_map, dict) and "b1" in b1_map:
            blocked_ok = blocked_ok and b1_map["b1"] not in gate.TARGETS
        rec("ID16", blocked_ok, "production preflight TARGETS contains no sandbox/modern/retired digest")

    failed = [k for k, (st, _) in results.items() if st != "PASS"]
    print(f"IDENTITY_SUMMARY total={len(results)} failed={failed}")
    return 1 if failed else 0



def run_h_suite(binary: Path, src_root: Path, fx: dict, is_compat: bool, label: str):
    """Run H01..H20 with a fresh Bancho session and disposable DB per command.

    Proves each privileged command traverses live DB authorization on the FIRST
    packet after DB restriction/demotion (never masked by an earlier command
    refreshing session.restricted).
    """
    owner = fx["owner"]
    act_adm = fx["active_admin"]
    normal = fx["normal"]
    out = {}

    def rec(tid, ok, detail):
        out[tid] = {"status": "PASS" if ok else "FAIL", "detail": detail}

    def copy_root():
        td = tempfile.TemporaryDirectory(prefix=f"b11-{label}-")
        r = Path(td.name).resolve()
        shutil.copytree(src_root / "data", r / "data")
        return td, r

    def get_rooms(port: int):
        st, _, raw = http_req(port, "GET", "/api/multiplayer")
        require(st == 200, f"GET /api/multiplayer HTTP {st}")
        return json.loads(raw)

    def bot_text(raw: bytes) -> str:
        return " | ".join(m[1] for m in decode_bot_messages(raw))

    with tempfile.TemporaryDirectory(prefix=f"b11-{label}-ver-") as ver_tmp:
        separated_timers = version_at_least(probe_version(binary, Path(ver_tmp)), (0, 4, 20))

    def wait_mp_room(port: int):
        rooms = get_rooms(port)
        require(len(rooms) == 1, f"expected 1 MP room, got {len(rooms)}")
        return rooms[0]

    # --- H01..H05: Real stale Bancho privileged commands (active positive control + FIRST-packet stale denial) ---
    # H01: !announce
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h01") as srv:
            p = srv.port
            pos_tok = bancho_login(p, act_adm[1])
            pos_raw = bancho_send(p, pos_tok, pkt_public_msg("#osu", "!announce b11_pos_ann"))
            with contextlib.closing(open_db(r)) as db:
                pos_val = db.execute("SELECT value FROM server_meta WHERE key='live_announcement'").fetchone()
            require(pos_val == ("b11_pos_ann",), f"H01 positive control failed: {pos_val} {bot_text(pos_raw)!r}")
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("DELETE FROM server_meta WHERE key='live_announcement'")
                db.execute("DELETE FROM admin_audit_logs")
            # Fresh active session -> DB restrict -> FIRST packet !announce
            stale_tok = bancho_login(p, act_adm[1])
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            before = snapshot_db_rows(r)
            deny_raw = bancho_send(p, stale_tok, pkt_public_msg("#osu", "!announce b11_stale_ann"))
            after = snapshot_db_rows(r)
            notes = " ".join(decode_notifications(deny_raw))
            msg = bot_text(deny_raw)
            ok = ("Permission denied" in msg and "public chat is disabled" not in notes
                  and not compare_db_snapshots(before, after))
            rec("H01", ok, f"reply={msg!r} db_clean={not compare_db_snapshots(before, after)}")
    finally:
        td.cleanup()

    # H02: !rank
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h02") as srv:
            p = srv.port
            pos_tok = bancho_login(p, act_adm[1])
            bancho_send(p, pos_tok, pkt_change_action(MAP_MD5_2, 902))
            pos_raw = bancho_send(p, pos_tok, pkt_public_msg("#osu", "!rank loved"))
            with contextlib.closing(open_db(r)) as db:
                st_pos = db.execute("SELECT status FROM beatmaps WHERE md5=?", (MAP_MD5_2,)).fetchone()[0]
            require(st_pos == 5, f"H02 positive control failed: status={st_pos} {bot_text(pos_raw)!r}")
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE beatmaps SET status = 0 WHERE md5=?", (MAP_MD5_2,))
            stale_tok = bancho_login(p, act_adm[1])
            bancho_send(p, stale_tok, pkt_change_action(MAP_MD5_2, 902))
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            before = snapshot_db_rows(r)
            deny_raw = bancho_send(p, stale_tok, pkt_public_msg("#osu", "!rank ranked"))
            after = snapshot_db_rows(r)
            msg = bot_text(deny_raw)
            notes = " ".join(decode_notifications(deny_raw))
            ok = ("Permission denied" in msg and "public chat is disabled" not in notes
                  and not compare_db_snapshots(before, after))
            rec("H02", ok, f"reply={msg!r} db_clean={not compare_db_snapshots(before, after)}")
    finally:
        td.cleanup()

    # H03: !setrole (owner-only positive control, then stale restricted owner FIRST packet)
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h03") as srv:
            p = srv.port
            pos_tok = bancho_login(p, owner[1])
            pos_raw = bancho_send(p, pos_tok, pkt_public_msg("#osu", f"!setrole {normal[1]} admin"))
            with contextlib.closing(open_db(r)) as db:
                priv_pos = db.execute("SELECT privileges FROM users WHERE id=?", (normal[0],)).fetchone()[0]
            require(priv_pos == 63, f"H03 positive control failed: priv={priv_pos} {bot_text(pos_raw)!r}")
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET privileges = 1 WHERE id = ?", (normal[0],))
            stale_tok = bancho_login(p, owner[1])
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (owner[0],))
            before = snapshot_db_rows(r)
            deny_raw = bancho_send(p, stale_tok, pkt_public_msg("#osu", f"!setrole {normal[1]} admin"))
            after = snapshot_db_rows(r)
            msg = bot_text(deny_raw)
            notes = " ".join(decode_notifications(deny_raw))
            ok = ("Permission denied" in msg and "public chat is disabled" not in notes
                  and not compare_db_snapshots(before, after))
            rec("H03", ok, f"reply={msg!r} db_clean={not compare_db_snapshots(before, after)}")
    finally:
        td.cleanup()

    # H04: !help staff-only command disclosure
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h04") as srv:
            p = srv.port
            pos_tok = bancho_login(p, act_adm[1])
            pos_msg = bot_text(bancho_send(p, pos_tok, pkt_public_msg("#osu", "!help")))
            require("!announce" in pos_msg and "!rank" in pos_msg, f"H04 positive control failed: {pos_msg!r}")
            stale_tok = bancho_login(p, act_adm[1])
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            deny_raw = bancho_send(p, stale_tok, pkt_public_msg("#osu", "!help"))
            deny_msg = bot_text(deny_raw)
            notes = " ".join(decode_notifications(deny_raw))
            ok = ("!rs" in deny_msg and "!announce" not in deny_msg and "!rank" not in deny_msg
                  and "!setrole" not in deny_msg and "public chat is disabled" not in notes)
            rec("H04", ok, f"staff_hidden={'!announce' not in deny_msg} normal_help={'!rs' in deny_msg}")
    finally:
        td.cleanup()

    # H05: !sync (staff-only denied on FIRST packet before mirror lookup)
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h05") as srv:
            p = srv.port
            # Positive control without selected beatmap still proves active admin passed auth gate
            pos_tok = bancho_login(p, act_adm[1])
            pos_msg = bot_text(bancho_send(p, pos_tok, pkt_public_msg("#osu", "!sync")))
            require("Select a beatmap" in pos_msg, f"H05 positive control failed: {pos_msg!r}")
            stale_tok = bancho_login(p, act_adm[1])
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            deny_raw = bancho_send(p, stale_tok, pkt_public_msg("#osu", "!sync"))
            deny_msg = bot_text(deny_raw)
            notes = " ".join(decode_notifications(deny_raw))
            ok = ("Permission denied" in deny_msg and "public chat is disabled" not in notes)
            rec("H05", ok, f"reply={deny_msg!r}")
    finally:
        td.cleanup()

    # --- H06..H17: Independent fresh MP room + fresh Bancho session per command ---
    def setup_mp(port: int, host_acct, guest_acct, *, ready=False):
        ht = bancho_login(port, host_acct[1])
        gt = bancho_login(port, guest_acct[1])
        bancho_send(port, ht, pkt_match_create("H Room", MAP_MD5))
        rm = wait_mp_room(port)
        bancho_send(port, gt, pkt_match_join(rm["id"]))
        rm = wait_mp_room(port)
        require(rm["player_count"] == 2, f"MP setup failed: count={rm['player_count']}")
        if ready:
            bancho_send(port, ht, pkt_match_ready())
            bancho_send(port, gt, pkt_match_ready())
        return ht, gt, wait_mp_room(port)

    def arm_start(port, host):
        # The timer and scheduled start share a generation. A hidden timer
        # replacement or cancellation will prevent this round from starting.
        msg = bot_text(bancho_send(port, host, pkt_public_msg("#multiplayer", "!mp start 2")))
        require("Match will start in 2 second(s)." in msg, f"start countdown not armed: {msg!r}")
        require(not wait_mp_room(port)["in_progress"], "countdown already expired")
        return time.monotonic()

    def countdown_started(port, host, armed):
        deadline = armed + 6
        while time.monotonic() < deadline:
            if wait_mp_room(port)["in_progress"]:
                # Ping drains the host queue without changing match state.
                messages = bot_text(bancho_send(port, host, pkt(4, b"")))
                return "Timer finished. Starting match!" in messages
            time.sleep(0.1)
        return False

    def arm_reminder(port, host):
        # v0.4.20+ separates reminder timers (!mp timer / !mp aborttimer) from
        # start countdowns (!mp start <sec>). Arm a 2s reminder to prove the
        # command actually mutates timer_generation.
        msg = bot_text(bancho_send(port, host, pkt_public_msg("#multiplayer", "!mp timer 2")))
        require("Timer set for 2 second(s)." in msg, f"reminder timer not armed: {msg!r}")
        return time.monotonic()

    def reminder_finished(port, host, armed):
        deadline = armed + 6
        while time.monotonic() < deadline:
            messages = bot_text(bancho_send(port, host, pkt(4, b"")))
            if "Timer finished." in messages:
                return True
            time.sleep(0.1)
        return False

    def finish_round(port, host, guest):
        bancho_send(port, host, pkt(44, b""))  # MatchStart
        require(wait_mp_room(port)["in_progress"], "rotation probe did not start")
        bancho_send(port, host, pkt(49, b""))  # MatchComplete
        require(wait_mp_room(port)["in_progress"], "guest was not playing")
        bancho_send(port, guest, pkt(49, b""))
        room = wait_mp_room(port)
        require(not room["in_progress"], "rotation probe did not complete")
        return room["host_id"]

    mp_specs = [
        ("H06", "kick", False, lambda rm: f"!mp kick {normal[1]}",
         lambda m, rm: rm["player_count"] == 1,
         lambda m, rm: rm["player_count"] == 2),
        ("H07", "mods", False, lambda rm: "!mp mods HDHR",
         lambda m, rm: rm["mods"] == 24,
         lambda m, rm: rm["mods"] == 0),
        ("H08", "host", False, lambda rm: f"!mp host {act_adm[1]}",
         lambda m, rm: rm["host_id"] == act_adm[0],
         lambda m, rm: rm["host_id"] == normal[0]),
        ("H09", "start", True, lambda rm: "!mp start",
         lambda m, rm: rm["in_progress"] is True,
         lambda m, rm: rm["in_progress"] is False),
        ("H10", "map", False, lambda rm: "!mp map 902",
         lambda m, rm: rm["beatmap_id"] == 902 and rm["beatmap_md5"] == MAP_MD5_2,
         lambda m, rm: rm["beatmap_id"] == 1 and rm["beatmap_md5"] == MAP_MD5),
        ("H12", "freemod", False, lambda rm: "!mp freemod on",
         lambda m, rm: rm["freemods"] is True,
         lambda m, rm: rm["freemods"] is False),
        ("H13", "timer", False, lambda rm: "!mp timer 20",
         lambda m, rm: "Timer set for 20 second(s)." in m,
         lambda m, rm: "Timer set" not in m),
        ("H14", "aborttimer", False, lambda rm: "!mp aborttimer",
         lambda m, rm: "Timer aborted." in m,
         lambda m, rm: "Timer aborted." not in m),
        ("H15", "hostrotate", True, lambda rm: "!mp hostrotate on",
         lambda m, rm: "Auto-host rotate on." in m,
         lambda m, rm: "Auto-host rotate on." not in m),
    ]
    for tid, cmd_name, need_ready, make_cmd, check_pos, check_deny in mp_specs:
        # Positive control in fresh server
        td, r = copy_root()
        try:
            with Server(binary, r, f"{label}-{tid}-pos") as srv:
                p = srv.port
                ht, gt, rm0 = setup_mp(p, normal, act_adm, ready=need_ready)
                if cmd_name == "aborttimer":
                    bancho_send(p, gt, pkt_public_msg("#multiplayer", "!mp timer 20"))
                pos_raw = bancho_send(p, gt, pkt_public_msg("#multiplayer", make_cmd(rm0)))
                rm_pos = wait_mp_room(p)
                pos_ok = check_pos(bot_text(pos_raw), rm_pos)
                if cmd_name == "hostrotate":
                    pos_ok &= finish_round(p, ht, gt) == act_adm[0]
                elif cmd_name in ("timer", "aborttimer"):
                    if separated_timers:
                        # v0.4.20+ separates reminder timers from start countdowns;
                        # prove the command cancels/replaces the reminder generation.
                        armed = arm_reminder(p, ht)
                        bancho_send(p, gt, pkt_public_msg("#multiplayer", make_cmd(rm0)))
                        while time.monotonic() < armed + 3:
                            raw = bancho_send(p, ht, pkt(4, b""))
                            require("Timer finished." not in bot_text(raw), f"{tid}: reminder survived")
                            time.sleep(0.1)
                    else:
                        # Prove the command changes countdown state even if the
                        # server acknowledges it without performing the action.
                        armed = arm_start(p, ht)
                        bancho_send(p, gt, pkt_public_msg("#multiplayer", make_cmd(rm0)))
                        while time.monotonic() < armed + 3:
                            require(not wait_mp_room(p)["in_progress"], f"{tid}: countdown survived")
                            time.sleep(0.1)
                require(pos_ok, f"{tid} (!mp {cmd_name}) positive control failed: msg={bot_text(pos_raw)!r} room={rm_pos}")
        finally:
            td.cleanup()

        # Stale FIRST-packet denial in brand-new fresh server
        td, r = copy_root()
        try:
            with Server(binary, r, f"{label}-{tid}-stale") as srv:
                p = srv.port
                ht, gt, rm0 = setup_mp(p, normal, act_adm, ready=need_ready)
                if cmd_name in ("timer", "aborttimer"):
                    armed = arm_reminder(p, ht) if separated_timers else arm_start(p, ht)
                    # Drain the timer-armed broadcast from the guest queue before
                    # restricting the guest so the restricted command stays its FIRST packet.
                    bancho_send(p, gt, pkt(4, b""))
                else:
                    armed = None
                with contextlib.closing(open_db(r)) as db, db:
                    db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
                # Include the fixture change in the baseline. No table is exempt.
                before = snapshot_db_rows(r)
                require(not wait_mp_room(p)["in_progress"], f"{tid}: precondition failed")
                deny_raw = bancho_send(p, gt, pkt_public_msg("#multiplayer", make_cmd(rm0)))
                rm_after = wait_mp_room(p)
                db_diffs = compare_db_snapshots(before, snapshot_db_rows(r))
                deny_ok = check_deny(bot_text(deny_raw), rm_after) and not db_diffs and rm_after == rm0
                proof = ""
                if armed is not None:
                    if separated_timers:
                        finished = reminder_finished(p, ht, armed)
                        deny_ok &= finished
                        proof = f" original_reminder_finished={finished}"
                    else:
                        started = countdown_started(p, ht, armed)
                        deny_ok &= started
                        proof = f" original_countdown_started={started}"
                elif cmd_name == "hostrotate":
                    host_after = finish_round(p, ht, gt)
                    deny_ok &= host_after == normal[0]
                    proof = f" completed_round_host={host_after}"
                rec(tid, deny_ok, f"!mp {cmd_name}: room_unchanged={rm_after == rm0} db_diffs={db_diffs}{proof}")
        finally:
            td.cleanup()

    # H11: !mp abort (host restricted mid-match -> FIRST packet must NOT abort in-progress match)
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h11-pos") as srv:
            ht, gt, rm0 = setup_mp(srv.port, act_adm, normal, ready=True)
            bancho_send(srv.port, ht, pkt_public_msg("#multiplayer", "!mp start"))
            require(wait_mp_room(srv.port)["in_progress"] is True, "H11 pos start failed")
            bancho_send(srv.port, ht, pkt_public_msg("#multiplayer", "!mp abort"))
            require(wait_mp_room(srv.port)["in_progress"] is False, "H11 pos abort failed")
    finally:
        td.cleanup()
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h11-stale") as srv:
            ht, gt, rm0 = setup_mp(srv.port, act_adm, normal, ready=True)
            bancho_send(srv.port, ht, pkt_public_msg("#multiplayer", "!mp start"))
            require(wait_mp_room(srv.port)["in_progress"] is True, "H11 stale start failed")
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            deny_raw = bancho_send(srv.port, ht, pkt_public_msg("#multiplayer", "!mp abort"))
            rm_after = wait_mp_room(srv.port)
            rec("H11", rm_after["in_progress"] is True and "Match aborted" not in bot_text(deny_raw),
                f"!mp abort: in_prog={rm_after['in_progress']} msg={bot_text(deny_raw)!r}")
    finally:
        td.cleanup()

    # H16: !mp help & !mp settings remain readable per policy (non-mutating; separate fresh sessions
    # because the first packet updates session.restricted=true so public chat is disabled afterwards).
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h16-help") as srv:
            ht, gt, rm0 = setup_mp(srv.port, normal, act_adm)
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            m_help = bot_text(bancho_send(srv.port, gt, pkt_public_msg("#multiplayer", "!mp help")))
            rm_after_help = wait_mp_room(srv.port)
            help_ok = "!mp settings" in m_help and "!mp map" in m_help and rm_after_help == rm0
    finally:
        td.cleanup()
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h16-settings") as srv:
            ht, gt, rm0 = setup_mp(srv.port, normal, act_adm)
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            m_set = bot_text(bancho_send(srv.port, gt, pkt_public_msg("#multiplayer", "!mp settings")))
            rm_after_set = wait_mp_room(srv.port)
            settings_ok = "Room #" in m_set and rm_after_set == rm0
    finally:
        td.cleanup()
    rec("H16", help_ok and settings_ok, f"help_ok={help_ok} settings_ok={settings_ok}")

    # H17: Unrestrict restores MP referee control on live session
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h17") as srv:
            ht, gt, rm0 = setup_mp(srv.port, normal, act_adm)
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            bancho_send(srv.port, gt, pkt_public_msg("#multiplayer", "!mp mods HDHR"))
            mods_denied = wait_mp_room(srv.port)["mods"]
            require(http_req(srv.port, "PATCH", f"/api/admin/users/{act_adm[0]}/restrict",
                             token=owner[2], body={"restricted": False})[0] == 200, "H17 unrestrict failed")
            bancho_send(srv.port, gt, pkt_public_msg("#multiplayer", "!mp mods HDHR"))
            rm_after = wait_mp_room(srv.port)
            rec("H17", mods_denied == 0 and rm_after["mods"] == 24,
                f"mods_while_restricted={mods_denied} mods_after_unrestrict={rm_after['mods']}")
    finally:
        td.cleanup()

    # H18: MatchCreate FIRST-request stale denial
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h18") as srv:
            stale_tok = bancho_login(srv.port, act_adm[1])
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            raw = bancho_send(srv.port, stale_tok, pkt_match_create("StaleCreate", MAP_MD5))
            rooms = get_rooms(srv.port)
            pids = decode_packet_ids(raw)
            rec("H18", len(rooms) == 0 and 37 in pids, f"rooms={len(rooms)} join_fail_pkt={37 in pids}")
    finally:
        td.cleanup()

    # H19: MatchJoin FIRST-request stale denial
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h19") as srv:
            ht = bancho_login(srv.port, normal[1])
            bancho_send(srv.port, ht, pkt_match_create("JoinTarget", MAP_MD5))
            rm = wait_mp_room(srv.port)
            stale_tok = bancho_login(srv.port, act_adm[1])
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET restricted = 1 WHERE id = ?", (act_adm[0],))
            raw = bancho_send(srv.port, stale_tok, pkt_match_join(rm["id"]))
            rm_after = wait_mp_room(srv.port)
            pids = decode_packet_ids(raw)
            rec("H19", rm_after["player_count"] == 1 and 37 in pids, f"count={rm_after['player_count']} join_fail_pkt={37 in pids}")
    finally:
        td.cleanup()

    # H20: Stale Bancho session after DB demotion (admin -> player)
    td, r = copy_root()
    try:
        with Server(binary, r, f"{label}-h20") as srv:
            stale_tok = bancho_login(srv.port, act_adm[1])
            with contextlib.closing(open_db(r)) as db, db:
                db.execute("UPDATE users SET privileges = 1 WHERE id = ?", (act_adm[0],))
            raw = bancho_send(srv.port, stale_tok, pkt_public_msg("#osu", "!announce demoted_hack"))
            with contextlib.closing(open_db(r)) as db:
                ann = db.execute("SELECT value FROM server_meta WHERE key='live_announcement'").fetchone()
            rec("H20", "Permission denied" in bot_text(raw) and ann is None,
                f"reply={bot_text(raw)!r} ann={ann}")
    finally:
        td.cleanup()

    # Each actor sends the same first command as the active H07 control.
    # A demoted staff member may still referee as host, so probe as guest.
    for scenario in ("ordinary", "demoted", "db_error"):
        td, r = copy_root()
        try:
            with Server(binary, r, f"{label}-mods-{scenario}") as srv:
                p = srv.port
                host, guest = (act_adm, normal) if scenario == "ordinary" else (normal, act_adm)
                ht, gt, rm = setup_mp(p, host, guest)
                with contextlib.closing(open_db(r)) as db, db:
                    if scenario == "demoted":
                        db.execute("UPDATE users SET privileges=1 WHERE id=?", (guest[0],))
                before = snapshot_db_rows(r)
                with contextlib.closing(open_db(r)) as db:
                    if scenario == "db_error":
                        db.execute("ALTER TABLE users RENAME TO users_unavailable")
                    try:
                        bancho_send(p, gt, pkt_public_msg("#multiplayer", "!mp mods HDHR"))
                    finally:
                        if scenario == "db_error":
                            db.execute("ALTER TABLE users_unavailable RENAME TO users")
                rec("MP_" + scenario, wait_mp_room(p) == rm and snapshot_db_rows(r) == before,
                    f"non-host {scenario}: mods and persisted state must remain unchanged")
        finally:
            td.cleanup()

    return out


def run_negative_controls():
    """Isolated negative fixtures proving AUTH20 & AUTH40 detect real regressions (H24-H28)."""
    out = {}

    def rec(tid, ok, detail):
        out[tid] = {"status": "PASS" if ok else "FAIL", "detail": detail}
        print(f"{tid} {'PASS' if ok else 'FAIL'} | {detail}")

    with tempfile.TemporaryDirectory(prefix="b11-neg-") as td:
        root = Path(td).resolve()
        (root / "data").mkdir(parents=True, exist_ok=True)
        dbp = root / DB_REL
        sql_dir = HERE.parent / "crates/core/migrations"
        with contextlib.closing(sqlite3.connect(dbp)) as db:
            db.executescript("\n".join(p.read_text(encoding="utf-8") for p in sorted(sql_dir.glob("*.sql"))))
            db.execute("INSERT INTO users(id,username,safe_name,email,password_hash,privileges,restricted) VALUES(2,'Owner','owner','o@e.org','h',127,0)")
            db.execute("INSERT INTO users(id,username,safe_name,email,password_hash,privileges,restricted) VALUES(3,'User','user','u@e.org','h',1,0)")
            db.execute("INSERT INTO password_reset_tokens(token_id,token_hash,user_id,created_by,expires_at) VALUES('t1','th1',3,2,'2099-01-01')")
            db.execute("INSERT INTO admin_audit_logs(actor_id,action,target_type,target_id,details) VALUES(2,'restrict_user','user','3','restricted 0 -> 1')")
            db.execute("INSERT INTO admin_audit_logs(actor_id,action,target_type,target_id,details) VALUES(2,'create_invite','invite','c1','')")
            db.commit()

        base = snapshot_db_rows(root)
        base_aud = [(2, "restrict_user", "user", "3", "restricted 0 -> 1"), (2, "create_invite", "invite", "c1", "")]

        # H24: exact DB mutation detection (new reset token row)
        with contextlib.closing(open_db(root)) as db, db:
            db.execute("INSERT INTO password_reset_tokens(token_id,token_hash,user_id,created_by,expires_at) VALUES('t2','th2',3,2,'2099-01-01')")
        d24 = compare_db_snapshots(base, snapshot_db_rows(root))
        rec("H24", any("password_reset_tokens" in x for x in d24), f"detected new reset token row: {d24}")
        with contextlib.closing(open_db(root)) as db, db:
            db.execute("DELETE FROM password_reset_tokens WHERE token_id='t2'")

        # H25: same-row-count mutation detection (update existing token used_at + user privileges)
        with contextlib.closing(open_db(root)) as db, db:
            db.execute("UPDATE password_reset_tokens SET used_at='2026-12-29' WHERE token_id='t1'")
            db.execute("UPDATE users SET privileges=63 WHERE id=3")
        mut = snapshot_db_rows(root)
        same_counts = (len(base["password_reset_tokens"]) == len(mut["password_reset_tokens"])
                       and len(base["users"]) == len(mut["users"]))
        d25 = compare_db_snapshots(base, mut)
        rec("H25", same_counts and any("password_reset_tokens" in x for x in d25) and any("users" in x for x in d25),
            f"same_counts={same_counts} diffs={d25}")

        # H26: missing audit detection
        ok26, msg26 = check_exact_audit_events(base_aud[:1], base_aud)
        rec("H26", not ok26 and "count mismatch" in msg26, f"missing audit rejected: {msg26}")

        # H27: duplicate audit detection
        ok27, msg27 = check_exact_audit_events(base_aud + [base_aud[0]], base_aud)
        rec("H27", not ok27, f"duplicate audit rejected: {msg27}")

        # H28: wrong actor / target / action / same-row-count details edit detection
        h28_cases = [
            ("actor", [(3, "restrict_user", "user", "3", "restricted 0 -> 1"), base_aud[1]]),
            ("action", [(2, "unrestrict_user", "user", "3", "restricted 0 -> 1"), base_aud[1]]),
            ("target", [(2, "restrict_user", "user", "99", "restricted 0 -> 1"), base_aud[1]]),
            ("details", [(2, "restrict_user", "user", "3", "tampered"), base_aud[1]]),
            ("order", [base_aud[1], base_aud[0]]),
        ]
        missed = [name for name, rows in h28_cases if check_exact_audit_events(rows, base_aud)[0]]
        rec("H28", not missed, f"all 5 same-count audit mutations caught (missed={missed})")

    failed = [k for k, v in out.items() if v["status"] != "PASS"]
    print(f"NEGATIVE_CONTROLS_SUMMARY total={len(out)} failed={failed}")
    return 1 if failed else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--identity-tests", action="store_true")
    mode.add_argument("--negative-controls", action="store_true")
    mode.add_argument("--standalone-fallback", type=Path)
    mode.add_argument("--candidate", type=Path)
    parser.add_argument("--fallback", type=Path)
    parser.add_argument("--with-backup-restore", action="store_true")
    parser.add_argument("--json-out", type=Path)
    args = parser.parse_args()

    if args.identity_tests:
        return run_identity_tests()
    if args.negative_controls:
        return run_negative_controls()
    if args.standalone_fallback:
        return run_standalone_fallback(args.standalone_fallback.resolve(), args.json_out)
    if not args.fallback:
        parser.error("--candidate requires --fallback")
    return run_pair_mode(args.candidate.resolve(), args.fallback.resolve(), args.with_backup_restore, args.json_out)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except AuthFailure as exc:
        sys.exit(f"FAIL: {exc}")
