#!/usr/bin/env python3
"""Exercise Bancho writes and SIGTERM on an isolated loopback server.

python3 scripts/test-mp-shutdown.py target/release/osu-aio-server --repeat 10
Use --case timeout separately for a 31-second Unix process suspension test.
"""
import argparse
import errno
import hashlib
import http.client
import json
import re
import secrets
import signal
import socket
import sqlite3
import struct
import subprocess
import tempfile
import time
from contextlib import closing, contextmanager
from pathlib import Path

import snapshot
from recovery_schema import check_ledger

CASES = ("idle", "game", "close", "failgame", "failclose", "multiple")
HEADER = struct.Struct("<HBI")
HOST = "127.0.0.1"


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def wait_for(predicate, message):
    deadline = time.monotonic() + 10
    while not predicate():
        check(time.monotonic() < deadline, message)
        time.sleep(0.02)


def environment(root):
    return {"HOME": str(root), "TMPDIR": str(root), "RUST_LOG": "info",
            "TOKIO_WORKER_THREADS": "2"}


class Server:
    def __init__(self, root, binary, commit):
        self.root = root
        self.binary = binary
        self.commit = commit
        self.name = "QA" + secrets.token_hex(5)

    @property
    def log(self):
        return self.root / "server.log"

    @property
    def database(self):
        return self.root / "data" / snapshot.DB

    def request(self, path, body=None, headers=None):
        with closing(http.client.HTTPConnection(HOST, self.port, timeout=4)) as conn:
            conn.request("GET" if body is None else "POST", path, body, headers or {})
            response = conn.getresponse()
            check(response.status in (200, 201), f"{path} returned {response.status}")
            return response.headers, response.read()

    def healthy(self):
        try:
            health = json.loads(self.request("/api/health")[1])
        except ConnectionRefusedError:
            return False
        check(health["status"] == "ok" and health["server_name"] == self.name
              and health["port"] == self.port and health["commit"] == self.commit,
              "unexpected server identity on sandbox port")
        return True

    @contextmanager
    def running(self):
        with socket.socket() as sock:
            sock.bind((HOST, 0))
            self.port = sock.getsockname()[1]
        (self.root / "config.toml").write_text(
            f'host = "{HOST}"\nport = {self.port}\nserver_name = "{self.name}"\n'
            'domain = "localhost"\ndata_dir = "data"\nregistration_enabled = true\n'
        )
        with self.log.open("wb") as log:
            self.proc = subprocess.Popen([self.binary], cwd=self.root,
                                         env=environment(self.root), stdout=log,
                                         stderr=subprocess.STDOUT)
            try:
                wait_for(lambda: self.proc.poll() is not None or self.healthy(),
                         "startup timed out")
                check(self.proc.poll() is None, "server exited during startup")
                check(self.database.is_file() and self.database.resolve() == self.database,
                      "database missing or outside sandbox")
                yield
            finally:
                if self.proc.poll() is None:
                    self.proc.kill()
                self.proc.wait()

    def play(self):
        password = secrets.token_hex(10)
        payload = json.dumps(dict(username=self.name, password=password,
                                  email=self.name + "@example.org", country="TH"))
        _, response = self.request("/api/auth/register", payload.encode(),
                                   {"Content-Type": "application/json"})
        self.user_id = json.loads(response)["user"]["id"]
        digest = hashlib.md5(password.encode()).hexdigest()
        login = f"{self.name}\n{digest}\nb20250101|420|0|deadbeef|\n"
        headers, _ = self.request("/", login.encode(), {"User-Agent": "osu!"})
        self.token = headers.get("cho-token")
        check(self.token and self.token != "no", "Bancho login failed")

        def string(value):
            return bytes([11, len(value)]) + value

        # MatchData: open slots, no teams, default rules, one host.
        room = (bytes(8) + string(self.name.encode()) + bytes(1) + string(b"map")
                + struct.pack("<i", 123) + string(b"a" * 32) + bytes([1]) * 16 + bytes(28))
        check(36 in self.packet(31, room), "MatchJoinSuccess missing")

    def packet(self, kind, payload=b""):
        _, data = self.request("/", HEADER.pack(kind, 0, len(payload)) + payload,
                               {"User-Agent": "osu!", "osu-token": self.token})
        ids = []
        while data:
            packet_id, _, size = HEADER.unpack_from(data)
            check(len(data) >= HEADER.size + size, "truncated Bancho response")
            ids.append(packet_id)
            data = data[HEADER.size + size:]
        return ids

    def start_round(self, score):
        check(46 in self.packet(44), "MatchStart missing")
        frame = bytearray(29)
        struct.pack_into("<i", frame, 17, score)
        frame[26] = 200  # HP
        self.packet(47, frame)

    def terminate(self):
        check(self.proc.poll() is None, "server exited before SIGTERM")
        self.proc.terminate()

    def finish(self, expected="success"):
        code = self.proc.wait(timeout=40)
        log = self.log.read_text()
        failure = "match history persistence failed permanently" in log
        timeout = "match history persistence drain timed out" in log
        check("Shutdown signal received" in log, "missing SIGTERM acknowledgement")
        check((code, failure, timeout) == (int(expected != "success"),
                                           expected == "failure", expected == "timeout"),
              f"expected {expected}, got exit={code} failure={failure} timeout={timeout}")

    def stop_while_locked(self, timeout):
        self.terminate()
        wait_for(lambda: "Shutdown signal received" in self.log.read_text(),
                 "SIGTERM not acknowledged")

        def listener_closed():
            # A connection accepted just before shutdown can reset mid-HTTP.
            # Require a refused new TCP connection instead.
            with socket.socket() as sock:
                sock.settimeout(1)
                return sock.connect_ex((HOST, self.port)) == errno.ECONNREFUSED

        wait_for(listener_closed, "listener still open")
        # The write transaction is still held by the test. A server that
        # skipped the drain would exit while the lock is held.
        try:
            self.proc.wait(timeout=0.15)
        except subprocess.TimeoutExpired:
            pass
        else:
            raise AssertionError("server exited before the SQLite lock was released")
        if timeout:
            # Suspend only our child. Its monotonic deadline still advances;
            # SQLite retries cannot exhaust while the process is suspended.
            self.proc.send_signal(signal.SIGSTOP)
            try:
                time.sleep(31)
            finally:
                self.proc.send_signal(signal.SIGCONT)
            wait_for(lambda: "did not drain within 30s" in self.log.read_text(),
                     "no timeout reported after suspension")


def verify(server, scores, closed):
    with closing(sqlite3.connect(server.database.as_uri() + "?mode=ro", uri=True)) as db:
        check(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "integrity")
        check(not db.execute("PRAGMA foreign_key_check").fetchall(), "foreign keys")
        check_ledger(db)
        matches = db.execute("SELECT name, ended_at IS NOT NULL FROM multiplayer_matches")
        check(matches.fetchall() == ([(server.name, closed)] if scores else []),
              "unexpected match count, room or ended_at")
        count = db.execute("SELECT COUNT(*) FROM multiplayer_match_games").fetchone()[0]
        check(count == len(scores), "wrong game count")
        actual = db.execute("""
            SELECT game_id, score, user_id, passed, team, mods
            FROM multiplayer_match_scores ORDER BY game_id
        """).fetchall()
        check(len({row[0] for row in actual}) == len(scores), "missing game scores")
        check([r[1:] for r in actual] == [(s, server.user_id, 1, 0, 0) for s in scores],
              "wrong score order, player or participant state")


def verify_restart(server, scores, closed):
    verify(server, scores, closed)
    matches = json.loads(server.request("/api/matches")[1])
    check(len(matches) == int(bool(scores)), "wrong match count after restart")
    if scores:
        detail = json.loads(server.request(f"/api/matches/{matches[0]['id']}")[1])
        check(detail["name"] == server.name and bool(detail["ended_at"]) == closed,
              "wrong match after restart")
        check([[s["score"] for s in game["scores"]] for game in detail["games"]]
              == [[s] for s in scores], "API scores differ after restart")


def exercise(server, case):
    with server.running():
        if case == "idle":
            server.terminate()
            server.finish()
            return
        server.play()
        rounds = 10 if case == "multiple" else 1
        scores = [800001 + i for i in range(rounds)]
        close = case in ("close", "failclose")
        locked = case in ("game", "multiple", "close", "timeout")
        with closing(sqlite3.connect(server.database, isolation_level=None)) as db:
            if case == "failgame":
                db.execute("""CREATE TRIGGER fail_game BEFORE INSERT ON multiplayer_match_games
                              BEGIN SELECT RAISE(ABORT, 'fixture game failure'); END""")
            if locked and not close:
                db.execute("BEGIN IMMEDIATE")
            for score in scores:
                server.start_round(score)
                check(58 in server.packet(49), "MatchComplete missing")
            if close:
                def committed():
                    rows = db.execute("SELECT score FROM multiplayer_match_scores")
                    return rows.fetchall() == [(scores[0],)]

                wait_for(committed, "game did not commit before disband")
                if locked:
                    db.execute("BEGIN IMMEDIATE")
                else:
                    db.execute("""CREATE TRIGGER fail_close BEFORE UPDATE OF ended_at
                                  ON multiplayer_matches
                                  BEGIN SELECT RAISE(ABORT, 'fixture close failure'); END""")
            if close or case == "multiple":
                server.packet(33)  # MatchPart
            if locked:
                verify(server, scores if close else [], False)
                server.stop_while_locked(case == "timeout")
                db.execute("COMMIT")
            else:
                server.terminate()
        if case == "timeout":
            server.finish("timeout")
            return
        server.finish("failure" if case.startswith("fail") else "success")

    if case == "failgame":
        scores = []
    closed = case in ("multiple", "close")
    verify(server, scores, closed)
    with server.running():
        verify_restart(server, scores, closed)
        if case == "multiple":
            # Exercise the real online snapshot while the restarted server is live.
            backups = server.root / "backups"
            snapshot.backup(server.root, backups)
        server.terminate()
        server.finish()
    if case == "multiple":
        restored = server.root / "restored"
        snapshot.restore(next(backups.glob("20*")), restored)
        server.root = restored
        with server.running():
            verify_restart(server, scores, closed)
            server.terminate()
            server.finish()


def parse_commit(version):
    match = re.fullmatch(r"osu!RustMambo \d+\.\d+\.\d+ \(([a-f0-9]{40})(-compat)?\)", version)
    check(match and match[1] != "0" * 40, "expected a full commit SHA with optional -compat")
    # Keep the suffix for the exact comparison with /api/health.
    return match[1] + (match[2] or "")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--case", action="append", choices=(*CASES, "timeout"))
    parser.add_argument("--repeat", type=int, default=1)
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("--repeat must be positive")
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        version = subprocess.check_output([binary, "--version"], cwd=root, text=True,
                                          env=environment(root), timeout=10).strip()
        commit = parse_commit(version)
        print(version)
        for i in range(args.repeat):
            for case in args.case or CASES:
                with tempfile.TemporaryDirectory(dir=root) as sandbox:
                    exercise(Server(Path(sandbox), binary, commit), case)
                    print(f"PASS {case} {i + 1}/{args.repeat}", flush=True)


if __name__ == "__main__":
    main()
