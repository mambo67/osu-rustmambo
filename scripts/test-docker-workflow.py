#!/usr/bin/env python3
"""Behavioral mock tests for the Docker runtime gate and publish scripts.

No real Docker, network, registry or Production service is ever touched.
A mock `docker` CLI (written into a disposable sandbox and put first in PATH)
records every invocation, keeps a tiny fake daemon state (images, containers,
volumes) and starts a real loopback HTTP server on 127.0.0.1 that persists a
real SQLite database + media files in a disposable "volume" directory. The
verification code inside scripts/docker-runtime-gate.sh therefore runs
verbatim against real bytes; only the container runtime is simulated.

Faults are injected through the sandbox state file. Workflow structure
(order, `if:` conditions, permissions) is checked on the parsed YAML, and the
`if:` expressions are evaluated for success / failure / cancelled / skipped.

Usage: python3 -B scripts/test-docker-workflow.py
"""
import json
import os
import re
import shutil
import socket
import subprocess
import sys
if not __debug__:
    sys.exit(
        "Refusing optimized Python: this test harness relies on assertions "
        "(run without -O/-OO/PYTHONOPTIMIZE)"
    )
import tempfile
import time
import unittest
from pathlib import Path

try:
    import yaml
except ImportError:  # fail loudly: a skipped structure check proves nothing
    sys.exit("PyYAML is required (apt install python3-yaml)")

REPO = Path(__file__).resolve().parent.parent
GATE = REPO / "scripts" / "docker-runtime-gate.sh"
PUBLISH = REPO / "scripts" / "docker-publish-tested.sh"
MIGRATIONS = REPO / "crates" / "core" / "migrations"
CI_YML = REPO / ".github" / "workflows" / "ci.yml"
RELEASE_YML = REPO / ".github" / "workflows" / "release.yml"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
IMAGE_TAG = "osu-rustmambo:gate"

MOCK_SERVER = r'''
import argparse, hashlib, json, signal, sqlite3, sys, threading, secrets
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, required=True)
ap.add_argument("--data", required=True)
ap.add_argument("--commit", required=True)
ap.add_argument("--faults", default="[]")
ap.add_argument("--migrations", required=True)
ap.add_argument("--token-file", default="")
args = ap.parse_args()
DATA = Path(args.data)
FAULTS = set(json.loads(args.faults))
TOKENS = {}
DB = DATA / "osu_aio.db"
PNG = b"\x89PNG\r\n\x1a\n"


def init_db():
    DATA.mkdir(parents=True, exist_ok=True)
    first = not DB.exists()
    con = sqlite3.connect(DB)
    con.execute("CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL)")
    con.execute("CREATE TABLE IF NOT EXISTS child (id INTEGER PRIMARY KEY, user_id INTEGER REFERENCES users(id))")
    con.execute("CREATE TABLE IF NOT EXISTS _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)")
    if first:
        con.execute("INSERT INTO users (id, username) VALUES (1, 'BanchoBot')")
        for f in sorted(Path(args.migrations).glob("*.sql")):
            version = int(f.name.split("_", 1)[0])
            con.execute("INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (?, ?, 1, ?, 0)",
                        (version, f.stem, hashlib.sha384(f.read_bytes()).digest()))
    con.commit()
    con.close()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send(self, code, body=b"", ctype="application/json"):
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def read_body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(n) if n else b""

    def token_user(self):
        auth = self.headers.get("Authorization", "")
        return TOKENS.get(auth[7:]) if auth.startswith("Bearer ") else None

    def do_GET(self):
        url = urlparse(self.path)
        path = url.path
        if path == "/api/health":
            if "health_500" in FAULTS:
                return self.send(500, {"error": "boom"})
            commit = "f" * 40 if "health_wrong_commit" in FAULTS else args.commit
            return self.send(200, {"status": "ok", "commit": commit, "server_name": "mock"})
        if path.startswith("/a/") or path.startswith("/b/"):
            folder = "avatars" if path.startswith("/a/") else "banners"
            f = DATA / folder / path[3:]
            if f.is_file():
                return self.send(200, f.read_bytes(), "image/png")
            return self.send(404, {"error": "none"})
        if path == "/api/users/search":
            q = parse_qs(url.query).get("q", [""])[0]
            con = sqlite3.connect(DB)
            rows = con.execute("SELECT id, username FROM users WHERE id != 1 AND username LIKE ?", ("%" + q + "%",)).fetchall()
            con.close()
            return self.send(200, [{"id": r[0], "username": r[1]} for r in rows])
        if path.startswith("/api/users/"):
            try:
                uid = int(path.rsplit("/", 1)[1])
            except ValueError:
                return self.send(400, {"error": "bad id"})
            con = sqlite3.connect(DB)
            row = con.execute("SELECT id, username FROM users WHERE id = ?", (uid,)).fetchone()
            con.close()
            if not row:
                return self.send(404, {"error": "user not found"})
            has_banner = (DATA / "banners" / str(uid)).is_file()
            return self.send(200, {"user": {"id": row[0], "username": row[1]}, "has_banner": has_banner})
        return self.send(404, {"error": "not found"})

    def do_POST(self):
        path = urlparse(self.path).path
        body = self.read_body()
        if path == "/api/auth/register":
            if "register_500" in FAULTS:
                return self.send(500, {"error": "register failed"})
            data = json.loads(body or b"{}")
            con = sqlite3.connect(DB)
            cur = con.execute("INSERT INTO users (username) VALUES (?)", (data["username"],))
            con.commit()
            uid = cur.lastrowid
            con.close()
            token = secrets.token_hex(16)
            TOKENS[token] = uid
            if args.token_file:
                Path(args.token_file).write_text(token)
            return self.send(201, {"token": token, "user": {"id": uid, "username": data["username"]}})
        if path in ("/api/users/me/avatar", "/api/users/me/banner"):
            uid = self.token_user()
            if uid is None:
                return self.send(401, {"error": "auth"})
            if not body.startswith(PNG):
                return self.send(400, {"error": "not a png"})
            folder = "avatars" if path.endswith("avatar") else "banners"
            (DATA / folder).mkdir(parents=True, exist_ok=True)
            (DATA / folder / str(uid)).write_bytes(body)
            return self.send(200, {"ok": True})
        return self.send(404, {"error": "not found"})


init_db()
srv = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)


def stop(*_):
    threading.Thread(target=srv.shutdown, daemon=True).start()


signal.signal(signal.SIGTERM, stop)
signal.signal(signal.SIGINT, stop)
srv.serve_forever()
srv.server_close()
sys.exit(0)
'''

MOCK_DOCKER = r'''#!/usr/bin/env python3
import hashlib, json, os, shutil, signal, sqlite3, subprocess, sys, time
from pathlib import Path

STATE_DIR = Path(os.environ["MOCK_DOCKER_STATE"])
STATE_FILE = STATE_DIR / "state.json"
LOG_FILE = STATE_DIR / "calls.jsonl"


def load():
    return json.loads(STATE_FILE.read_text())


def save(state):
    STATE_FILE.write_text(json.dumps(state))


def die(message, code=1):
    print(message, file=sys.stderr)
    sys.exit(code)


def alive(pid):
    try:
        data = Path("/proc/%d/stat" % pid).read_text()
        return data.rsplit(")", 1)[1].split()[0] != "Z"
    except (FileNotFoundError, IndexError, ProcessLookupError):
        return False


def resolve(state, ref):
    if ref in state["images"]:
        return state["images"][ref]
    if ref in state["images"].values():
        return ref
    return None


argv = sys.argv[1:]
with LOG_FILE.open("a") as fh:
    fh.write(json.dumps(argv) + "\n")
state = load()
faults = set(state["faults"])
cmd = argv[0] if argv else ""


def vol_dir(name):
    return str(STATE_DIR / "volumes" / name)


def start_server(state, name):
    c = state["containers"][name]
    server_cmd = [
        sys.executable, os.environ["MOCK_SERVER_PY"],
        "--port", str(c["port"]), "--data", c["data"], "--commit", c["commit"],
        "--faults", json.dumps(sorted(faults)),
        "--migrations", os.environ["MOCK_MIGRATIONS"],
        "--token-file", str(STATE_DIR / "token.txt"),
    ]
    log = open(STATE_DIR / (name + ".log"), "ab")
    proc = subprocess.Popen(server_cmd, stdin=subprocess.DEVNULL, stdout=log,
                            stderr=log, start_new_session=True)
    c["pid"] = proc.pid
    c["running"] = True
    state["all_pids"].append(proc.pid)


def stop_server(c, sig=signal.SIGTERM):
    pid = c.get("pid")
    if not pid:
        return
    try:
        os.kill(pid, sig)
    except ProcessLookupError:
        return
    deadline = time.time() + 5
    while time.time() < deadline and alive(pid):
        time.sleep(0.05)
    if alive(pid):
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        time.sleep(0.1)
    c["running"] = False


def mutate_on_second_run(data):
    d = Path(data)
    if "corrupt_avatar_on_b" in faults:
        for f in (d / "avatars").glob("*"):
            f.write_bytes(f.read_bytes() + b"tampered")
    if "corrupt_banner_on_b" in faults:
        for f in (d / "banners").glob("*"):
            f.write_bytes(f.read_bytes() + b"tampered")
    if "corrupt_replay_on_b" in faults:
        (d / "replays" / "1.osr").write_bytes(b"tampered")


def mutate_db(data):
    db = Path(data) / "osu_aio.db"
    if "corrupt_db" in faults:
        with db.open("r+b") as fh:
            fh.write(b"x" * 200)
    if "bad_migration" in faults:
        con = sqlite3.connect(db)
        con.execute("UPDATE _sqlx_migrations SET checksum = X'00' WHERE version = 3")
        con.commit()
        con.close()
    if "extra_failed" in faults or "invalid_status" in faults:
        con = sqlite3.connect(db)
        if "extra_failed" in faults:
            con.execute("INSERT INTO _sqlx_migrations (version,description,success,checksum,execution_time) VALUES (11,'extra',0,X'00',0)")
        else:
            con.execute("UPDATE _sqlx_migrations SET success=2 WHERE version=10")
        con.commit()
        con.close()
    if "fk_violation" in faults:
        con = sqlite3.connect(db)
        con.execute("INSERT INTO child (user_id) VALUES (9999)")
        con.commit()
        con.close()


if cmd == "build":
    if "build_fail" in faults:
        die("mock: build failure")
    commit = tag = None
    i = 1
    while i < len(argv):
        a = argv[i]
        if a == "--build-arg":
            k, _, v = argv[i + 1].partition("=")
            if k == "OSU_GIT_COMMIT":
                commit = v
            i += 2
        elif a == "-t":
            tag = argv[i + 1]
            i += 2
        else:
            i += 1
    if not tag or not commit:
        die("mock: build needs -t and OSU_GIT_COMMIT", 2)
    state["builds"] += 1
    image_id = "sha256:" + hashlib.sha256(("%s|%s|%d" % (tag, commit, state["builds"])).encode()).hexdigest()
    state["images"][tag] = image_id
    state["image_commit"][image_id] = commit
    save(state)
    sys.exit(0)

if cmd == "image" and len(argv) > 1 and argv[1] == "inspect":
    image_id = resolve(state, argv[-1])
    if not image_id:
        die("Error: No such image: " + argv[-1])
    state["inspect_calls"] += 1
    if "image_id_changes" in faults and state["inspect_calls"] >= 2:
        image_id = image_id[:-1] + ("0" if image_id[-1] != "0" else "1")
    save(state)
    print(image_id)
    sys.exit(0)

if cmd == "volume":
    sub, name = argv[1], argv[2]
    if sub == "create":
        Path(vol_dir(name)).mkdir(parents=True, exist_ok=True)
        if name not in state["volumes"]:
            state["volumes"].append(name)
        save(state)
        print(name)
        sys.exit(0)
    if sub == "rm":
        if "cleanup_fail" in faults:
            die("mock: volume rm failure")
        if name not in state["volumes"]:
            die("Error: No such volume: " + name)
        shutil.rmtree(vol_dir(name), ignore_errors=True)
        state["volumes"].remove(name)
        save(state)
        sys.exit(0)

if cmd == "run":
    detach = rm = False
    name = port = None
    mounts, envs = [], {}
    i = 1
    while i < len(argv):
        a = argv[i]
        if a == "-d":
            detach = True
            i += 1
        elif a == "--rm":
            rm = True
            i += 1
        elif a == "--name":
            name = argv[i + 1]
            i += 2
        elif a == "-p":
            port = argv[i + 1]
            i += 2
        elif a == "-v":
            mounts.append(argv[i + 1])
            i += 2
        elif a == "-e":
            k, _, v = argv[i + 1].partition("=")
            envs[k] = v
            i += 2
        elif a.startswith("-"):
            die("mock: unsupported run flag " + a, 2)
        else:
            break
    image_ref, rest = argv[i], argv[i + 1:]
    mapping = {}
    for m in mounts:
        parts = m.split(":")
        src, dst = parts[0], parts[1]
        mapping[dst] = src if src.startswith("/") else vol_dir(src)
    if rm:
        if rest[:2] != ["python3", "-c"]:
            die("mock: only 'python3 -c' one-shot runs are supported", 2)
        code = rest[2]
        for dst in sorted(mapping, key=len, reverse=True):
            code = code.replace(dst, mapping[dst])
        env = dict(os.environ)
        env.update(envs)
        sys.exit(subprocess.run([sys.executable, "-c", code], env=env).returncode)
    image_id = resolve(state, image_ref)
    if not image_id:
        die("Unable to find image '%s' locally" % image_ref, 125)
    if name in state["containers"]:
        die("Conflict. The container name is already in use", 125)
    state["runs"] += 1
    data = mapping["/app/data"]
    host_port = int(port.split(":")[-2])
    if state["runs"] == 2:
        mutate_on_second_run(data)
    state["containers"][name] = {
        "image_id": image_id, "commit": state["image_commit"][image_id],
        "port": host_port, "data": data, "run_index": state["runs"],
        "running": False, "pid": 0, "exit_code": 0,
    }
    start_server(state, name)
    save(state)
    print(hashlib.sha256(name.encode()).hexdigest())
    sys.exit(0)

if cmd == "exec":
    i = 1
    while argv[i] in ("-i", "-t", "-it"):
        i += 1
    name, rest = argv[i], argv[i + 1:]
    c = state["containers"].get(name)
    if not c or not c["running"]:
        die("Error response from daemon: container %s is not running" % name)
    if rest[:2] == ["id", "-u"]:
        print("0" if "nonroot_fail" in faults else "10001")
        sys.exit(0)
    if rest[:1] == ["/usr/local/bin/osu-aio-server"] and rest[1:] == ["--version"]:
        version = "9.9.9" if "wrong_version" in faults else state["version"]
        print("osu!RustMambo %s (%s)" % (version, c["commit"]))
        sys.exit(0)
    mapped = [a.replace("/app/data", c["data"]) for a in rest]
    sys.exit(subprocess.run(mapped).returncode)

if cmd in ("stop", "restart"):
    timeout = None
    rest = argv[1:]
    if rest[0] == "-t":
        timeout = rest[1]
        rest = rest[2:]
    name = rest[0]
    c = state["containers"].get(name)
    if cmd == "stop" and "stop_fail" in faults:
        die("mock: stop failure")
    if not c:
        die("Error: No such container: " + name)
    stop_server(c)
    if cmd == "restart":
        start_server(state, name)
    else:
        c["exit_code"] = 137 if "exit_137" in faults else 0
        if c["run_index"] == 2:
            mutate_db(c["data"])
    save(state)
    sys.exit(0)

if cmd == "inspect":
    name = argv[-1]
    c = state["containers"].get(name)
    if not c:
        die("Error: No such object: " + name)
    print("%d false" % c["exit_code"])
    sys.exit(0)

if cmd == "rm":
    force = "-f" in argv[1:]
    name = argv[-1]
    c = state["containers"].get(name)
    if not c:
        die("Error: No such container: " + name)
    if c["running"] and not force:
        die("Error: cannot remove a running container")
    stop_server(c, signal.SIGKILL)
    del state["containers"][name]
    save(state)
    sys.exit(0)

if cmd == "rmi":
    ref = argv[-1]
    if ref not in state["images"]:
        die("Error: No such image: " + ref)
    del state["images"][ref]
    save(state)
    sys.exit(0)

if cmd == "tag":
    image_id = resolve(state, argv[1])
    if not image_id:
        die("Error: No such image: " + argv[1])
    state["images"][argv[2]] = image_id
    save(state)
    sys.exit(0)

if cmd == "push":
    if argv[1] not in state["images"]:
        die("Error: tag does not exist: " + argv[1])
    state["pushed"].append(argv[1])
    save(state)
    sys.exit(0)

if cmd == "login":
    state["logins"] += 1
    save(state)
    sys.exit(0)

die("mock docker: unsupported command: " + " ".join(argv), 2)
'''


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def pid_alive(pid):
    try:
        data = Path("/proc/%d/stat" % pid).read_text()
        return data.rsplit(")", 1)[1].split()[0] != "Z"
    except (FileNotFoundError, IndexError, ProcessLookupError):
        return False


class Sandbox:
    """Disposable fake Docker daemon + environment for one scenario."""

    def __init__(self, faults=(), version="0.4.0"):
        self.root = Path(tempfile.mkdtemp(prefix="docker-wf-"))
        self.bin = self.root / "bin"
        self.state_dir = self.root / "state"
        self.tmp = self.root / "tmp"
        for d in (self.bin, self.state_dir, self.tmp):
            d.mkdir()
        docker = self.bin / "docker"
        docker.write_text(MOCK_DOCKER)
        docker.chmod(0o755)
        server = self.root / "mock_server.py"
        server.write_text(MOCK_SERVER)
        (self.state_dir / "state.json").write_text(json.dumps({
            "faults": list(faults), "version": version, "builds": 0, "runs": 0,
            "inspect_calls": 0, "images": {}, "image_commit": {}, "containers": {},
            "volumes": [], "pushed": [], "logins": 0, "all_pids": [],
        }))
        (self.state_dir / "calls.jsonl").write_text("")
        base = {k: v for k, v in os.environ.items()
                if not k.startswith(("GITHUB_", "INPUT_"))}
        base.update({
            "PATH": "%s:%s" % (self.bin, os.environ["PATH"]),
            "MOCK_DOCKER_STATE": str(self.state_dir),
            "MOCK_SERVER_PY": str(server),
            "MOCK_MIGRATIONS": str(MIGRATIONS),
            "TMPDIR": str(self.tmp),
        })
        self.env = base

    def state(self):
        return json.loads((self.state_dir / "state.json").read_text())

    def calls(self):
        return [json.loads(line) for line in
                (self.state_dir / "calls.jsonl").read_text().splitlines() if line]

    def names(self):
        out = []
        for argv in self.calls():
            out.append(" ".join(argv[:2]) if argv[0] in ("image", "volume") else argv[0])
        return out

    def count(self, name):
        return self.names().count(name)

    def token(self):
        path = self.state_dir / "token.txt"
        return path.read_text() if path.exists() else ""

    def docker(self, *args):
        return subprocess.run(["docker", *args], env=self.env, capture_output=True,
                              text=True, timeout=60)

    def gate_env(self, **overrides):
        env = {
            "IMAGE_TAG": IMAGE_TAG, "CONTAINER_PREFIX": "osu-test",
            "VOLUME_NAME": "osu-test-data", "HOST_PORT": str(free_port()),
            "EXPECTED_COMMIT": COMMIT, "EXPECTED_VERSION": "0.4.0",
            "STOP_TIMEOUT": "45", "HEALTH_RETRIES": "25", "HEALTH_INTERVAL": "0.2",
            "MIGRATIONS_DIR": str(MIGRATIONS),
            "IMAGE_ID_OUT": str(self.root / "image-id"),
            "REMOVE_IMAGE_ON_CLEANUP": "0",
        }
        env.update(overrides)
        return env

    def run_gate(self, **overrides):
        env = dict(self.env)
        env.update(self.gate_env(**overrides))
        return subprocess.run(["bash", str(GATE)], cwd=REPO, env=env,
                              capture_output=True, text=True, timeout=240)

    def run_publish(self, **overrides):
        env = dict(self.env)
        env.update({"IMAGE_TAG": IMAGE_TAG})
        env.update(overrides)
        return subprocess.run(["bash", str(PUBLISH)], cwd=REPO, env=env,
                              capture_output=True, text=True, timeout=60)

    def build_image(self):
        r = self.docker("build", "--build-arg", "OSU_GIT_COMMIT=" + COMMIT,
                        "-t", IMAGE_TAG, ".")
        if r.returncode != 0:
            raise AssertionError(r.stderr)
        return self.state()["images"][IMAGE_TAG]

    def close(self):
        try:
            for pid in self.state()["all_pids"]:
                if pid_alive(pid):
                    try:
                        os.kill(pid, 9)
                    except ProcessLookupError:
                        pass
        finally:
            shutil.rmtree(self.root, ignore_errors=True)


def eval_if(expr, job_ok, gate_outcome, image_id):
    """Evaluate the small GitHub `if:` expressions used by the docker job."""
    if expr is None:
        return job_ok
    body = str(expr).strip()
    m = re.fullmatch(r"\$\{\{(.*)\}\}", body, re.S)
    if m:
        body = m.group(1).strip()
    py = body.replace("&&", " and ").replace("||", " or ")
    py = py.replace("success()", "JOB_OK").replace("always()", "True")
    py = py.replace("cancelled()", "False").replace("failure()", "(not JOB_OK)")
    py = py.replace("steps.gate.outcome", "GATE_OUTCOME")
    py = py.replace("steps.gate.outputs.image_id", "GATE_IMAGE_ID")
    return bool(eval(py, {"__builtins__": {}},
                     {"JOB_OK": job_ok, "GATE_OUTCOME": gate_outcome,
                      "GATE_IMAGE_ID": image_id}))


def load_yaml(path):
    return yaml.safe_load(path.read_text())


def step_index(steps, needle):
    for i, step in enumerate(steps):
        if needle in str(step.get("name", "")):
            return i
    raise AssertionError("step not found: " + needle)


class SandboxCase(unittest.TestCase):
    def sandbox(self, faults=(), version="0.4.0"):
        sb = Sandbox(faults, version)
        self.addCleanup(sb.close)
        return sb

    def assert_clean(self, sb, image_removed=True):
        state = sb.state()
        self.assertEqual(state["containers"], {}, "container leaked")
        self.assertEqual(state["volumes"], [], "volume leaked")
        self.assertEqual(list(sb.tmp.iterdir()), [], "temp work dir leaked")
        for pid in state["all_pids"]:
            self.assertFalse(pid_alive(pid), "server process %d leaked" % pid)
        if image_removed:
            self.assertNotIn(IMAGE_TAG, state["images"], "image leaked")

    def assert_no_publish(self, sb):
        names = sb.names()
        for forbidden in ("login", "tag", "push"):
            self.assertNotIn(forbidden, names)
        self.assertEqual(sb.state()["pushed"], [])

    def gate_fails(self, faults, expect, sb_version="0.4.0", **env):
        sb = self.sandbox(faults, sb_version)
        r = sb.run_gate(**env)
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("gate fail", r.stderr.lower(), r.stderr)
        self.assertIn(expect, r.stderr.lower(), r.stderr)
        self.assertFalse((sb.root / "image-id").exists(), "image id emitted on failure")
        self.assert_no_publish(sb)
        if sb.token():
            self.assertNotIn(sb.token(), r.stdout + r.stderr + json.dumps(sb.calls()))
        return sb, r


class GateBehavior(SandboxCase):
    def test_build_and_gate_success(self):
        sb = self.sandbox()
        r = sb.run_gate()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        state = sb.state()
        image_id = (sb.root / "image-id").read_text().strip()
        self.assertEqual(image_id, state["images"][IMAGE_TAG])
        self.assertRegex(image_id, r"^sha256:[0-9a-f]{64}$")
        self.assert_clean(sb, image_removed=False)
        self.assertEqual(sb.count("build"), 1)
        for forbidden in ("login", "tag", "push"):
            self.assertNotIn(forbidden, sb.names())
        # Two real server runs (A, then B on the same volume) + in-place restart.
        self.assertEqual(sb.count("restart"), 1)
        self.assertEqual(sb.count("stop"), 2)
        self.assertEqual([c[0] for c in sb.calls() if c[0] == "rm"], ["rm", "rm"])
        names = sb.names()
        order = [names.index("build"), names.index("volume create"),
                 names.index("run"), names.index("restart"), names.index("stop"),
                 names.index("rm")]
        self.assertEqual(order, sorted(order))
        runs = [c for c in sb.calls() if c[0] == "run"]
        self.assertEqual(len(runs), 3)  # A, B, offline sqlite check
        for run in runs[:2]:
            self.assertIn(image_id, run)  # exact tested image id, not a tag
        self.assertIn("--rm", runs[2])
        self.assertNotIn(sb.token(), r.stdout + r.stderr + json.dumps(sb.calls()))
        # Registration, restart and recreate preserved the real user + media.
        self.assertIn("sqlite checks ok", r.stdout.lower())

    def test_stop_and_restart_use_drain_safe_timeout(self):
        sb = self.sandbox()
        self.assertEqual(sb.run_gate().returncode, 0)
        timed = [c for c in sb.calls() if c[0] in ("stop", "restart")]
        self.assertGreaterEqual(len(timed), 3)
        for call in timed:
            self.assertEqual(call[1], "-t", call)
            self.assertGreaterEqual(int(call[2]), 40, call)

    def test_stop_timeout_below_drain_window_rejected(self):
        sb = self.sandbox()
        r = sb.run_gate(STOP_TIMEOUT="20")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("stop_timeout", r.stderr.lower())
        self.assertEqual(sb.calls(), [])

    def test_build_failure(self):
        sb, _ = self.gate_fails(["build_fail"], "docker build failed")
        self.assertEqual(sb.names(), ["build"])
        self.assert_clean(sb)

    def test_runtime_health_failure_http_500(self):
        sb, _ = self.gate_fails(["health_500"], "health", HEALTH_RETRIES="3")
        self.assert_clean(sb)
        self.assertIn(["rm", "-f", "osu-test-a"], sb.calls())

    def test_runtime_health_failure_wrong_commit(self):
        sb, _ = self.gate_fails(["health_wrong_commit"], "health")
        self.assert_clean(sb)

    def test_non_root_required(self):
        sb, _ = self.gate_fails(["nonroot_fail"], "root")
        self.assert_clean(sb)

    def test_version_and_commit_checked(self):
        sb, _ = self.gate_fails(["wrong_version"], "version")
        self.assert_clean(sb)

    def test_registration_failure(self):
        sb, _ = self.gate_fails(["register_500"], "register")
        self.assert_clean(sb)

    def test_avatar_persistence_failure(self):
        sb, _ = self.gate_fails(["corrupt_avatar_on_b"], "avatar")
        self.assert_clean(sb)
        self.assertIn(["rm", "-f", "osu-test-b"], sb.calls())

    def test_banner_persistence_failure(self):
        sb, _ = self.gate_fails(["corrupt_banner_on_b"], "banner")
        self.assert_clean(sb)

    def test_replay_persistence_failure(self):
        sb, _ = self.gate_fails(["corrupt_replay_on_b"], "replay")
        self.assert_clean(sb)

    def test_database_corruption_failure(self):
        sb, _ = self.gate_fails(["corrupt_db"], "sqlite")
        self.assert_clean(sb)

    def test_migration_ledger_mismatch_failure(self):
        sb, _ = self.gate_fails(["bad_migration"], "sqlite")
        self.assert_clean(sb)

    def test_strict_ledger(self):
        for fault in ("extra_failed", "invalid_status"):
            with self.subTest(fault=fault):
                sb, _ = self.gate_fails([fault], "sqlite")
                self.assert_clean(sb)

    def test_foreign_key_violation_failure(self):
        sb, _ = self.gate_fails(["fk_violation"], "sqlite")
        self.assert_clean(sb)

    def test_image_id_changed_during_gate(self):
        sb, _ = self.gate_fails(["image_id_changes"], "image id")
        self.assert_clean(sb)

    def test_container_stop_failure(self):
        sb, _ = self.gate_fails(["stop_fail"], "stop")
        self.assert_clean(sb)
        self.assertIn(["rm", "-f", "osu-test-a"], sb.calls())

    def test_nonzero_container_exit_code(self):
        sb, _ = self.gate_fails(["exit_137"], "exited with")
        self.assert_clean(sb)

    def test_cleanup_failure_surfaces_and_continues(self):
        sb = self.sandbox(["cleanup_fail"])
        r = sb.run_gate(REMOVE_IMAGE_ON_CLEANUP="1")
        self.assertNotEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("cleanup", r.stderr.lower())
        names = sb.names()
        self.assertIn("volume rm", names)
        self.assertIn("rmi", names)  # kept going after the volume failure
        self.assertEqual(list(sb.tmp.iterdir()), [])
        self.assertFalse((sb.root / "image-id").exists())
        self.assert_no_publish(sb)

    def test_cleanup_runs_on_every_failure_stage(self):
        for fault, extra in (("health_500", {"HEALTH_RETRIES": "2"}),
                             ("register_500", {}), ("corrupt_replay_on_b", {}),
                             ("corrupt_db", {}), ("stop_fail", {})):
            with self.subTest(fault=fault):
                sb = self.sandbox([fault])
                r = sb.run_gate(**extra)
                self.assertNotEqual(r.returncode, 0)
                self.assert_clean(sb)
                self.assertIn("volume rm", sb.names())

    def test_secret_token_never_logged_on_failure(self):
        sb = self.sandbox(["corrupt_db"])
        r = sb.run_gate()
        self.assertNotEqual(r.returncode, 0)
        self.assertTrue(sb.token())
        self.assertNotIn(sb.token(), r.stdout + r.stderr + json.dumps(sb.calls()))


class PublishBehavior(SandboxCase):
    def publish_env(self, image_id, **extra):
        env = {"EXPECTED_IMAGE_ID": image_id, "OWNER": "Mambo67",
               "TAG": "v0.4.0", "PRERELEASE": "false"}
        env.update(extra)
        return env

    def test_prerelease_does_not_push_latest(self):
        sb = self.sandbox()
        image_id = sb.build_image()
        r = sb.run_publish(**self.publish_env(image_id, TAG="v0.4.0-rc.1", PRERELEASE="true"))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(sb.state()["pushed"], ["ghcr.io/mambo67/osu-rustmambo:v0.4.0-rc.1"])
        self.assertNotIn(":latest", " ".join(sb.state()["images"]))

    def test_stable_release_tags_and_lowercase_owner(self):
        sb = self.sandbox()
        image_id = sb.build_image()
        r = sb.run_publish(**self.publish_env(image_id))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        state = sb.state()
        self.assertEqual(state["pushed"], ["ghcr.io/mambo67/osu-rustmambo:v0.4.0",
                                           "ghcr.io/mambo67/osu-rustmambo:latest"])
        for ref in state["pushed"]:
            self.assertEqual(state["images"][ref], image_id)
        self.assertEqual(sb.count("build"), 1)  # setup build only; none in publish

    def test_push_blocked_for_bad_expected_image_id(self):
        sb = self.sandbox()
        sb.build_image()
        for bad in ("", "sha256:xyz", "latest", "sha256:" + "A" * 64):
            with self.subTest(image_id=bad):
                r = sb.run_publish(**self.publish_env(bad))
                self.assertNotEqual(r.returncode, 0)
        self.assert_no_publish(sb)

    def test_push_blocked_when_image_changed(self):
        sb = self.sandbox()
        sb.build_image()
        other = "sha256:" + "1" * 64
        r = sb.run_publish(**self.publish_env(other))
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("image id", r.stderr.lower())
        self.assert_no_publish(sb)

    def test_push_blocked_when_image_missing(self):
        sb = self.sandbox()
        r = sb.run_publish(**self.publish_env("sha256:" + "2" * 64))
        self.assertNotEqual(r.returncode, 0)
        self.assert_no_publish(sb)

    def test_push_blocked_for_bad_tag_or_prerelease_flag(self):
        sb = self.sandbox()
        image_id = sb.build_image()
        for extra in ({"TAG": "latest"}, {"TAG": "v1"}, {"TAG": "v0.4.0;rm -rf"},
                      {"PRERELEASE": ""}, {"PRERELEASE": "yes"}, {"OWNER": ""},
                      {"OWNER": "bad owner"}):
            with self.subTest(extra=extra):
                r = sb.run_publish(**self.publish_env(image_id, **extra))
                self.assertNotEqual(r.returncode, 0)
        self.assert_no_publish(sb)

    def test_no_rebuild_after_gate_and_order(self):
        sb = self.sandbox()
        gate = sb.run_gate()
        self.assertEqual(gate.returncode, 0, gate.stdout + gate.stderr)
        image_id = (sb.root / "image-id").read_text().strip()
        publish = sb.run_publish(**self.publish_env(image_id))
        self.assertEqual(publish.returncode, 0, publish.stdout + publish.stderr)
        names = sb.names()
        self.assertEqual(names.count("build"), 1)
        self.assertLess(max(i for i, n in enumerate(names) if n in ("restart", "stop", "rm")),
                        names.index("tag"))
        self.assertLess(names.index("tag"), names.index("push"))

    def test_failed_gate_leaves_nothing_to_publish(self):
        sb = self.sandbox(["corrupt_db"])
        gate = sb.run_gate(REMOVE_IMAGE_ON_CLEANUP="0")
        self.assertNotEqual(gate.returncode, 0)
        self.assertFalse((sb.root / "image-id").exists())
        r = sb.run_publish(**self.publish_env("sha256:" + "3" * 64))
        self.assertNotEqual(r.returncode, 0)
        self.assert_no_publish(sb)


class WorkflowStructure(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.release = load_yaml(RELEASE_YML)
        cls.ci = load_yaml(CI_YML)
        cls.job = cls.release["jobs"]["docker"]
        cls.steps = cls.job["steps"]
        cls.release_text = RELEASE_YML.read_text()

    def test_package_includes_and_checks_recovery_files(self):
        jobs = self.release["jobs"]
        def script(job, step):
            return next(s["run"] for s in jobs[job]["steps"] if s.get("name") == step)

        package = script("build", "Package release archive")
        verify = script("verify-ubuntu-24-04", "Verify package checksums and contents")
        for file in ("SECURITY.md", "docs/api-and-commands.md", "docs/operations.md",
                     "docs/development.md", "scripts/rollback-preflight.py",
                     "scripts/recovery_schema.py", "crates/core/migrations"):
            with self.subTest(file=file):
                self.assertIn(file, package)
                self.assertIn(file, verify)

    def test_release_job_least_privilege_and_needs(self):
        self.assertEqual(self.job["permissions"], {"contents": "read", "packages": "write"})
        self.assertEqual(set(self.job["needs"]), {"prepare", "verify-ubuntu-24-04"})
        self.assertEqual(self.release["permissions"], {"contents": "read"})

    def test_checkout_uses_resolved_commit(self):
        checkout = next(s for s in self.steps if str(s.get("uses", "")).startswith("actions/checkout"))
        self.assertEqual(checkout["with"]["ref"], "${{ needs.prepare.outputs.sha }}")

    def test_no_build_push_action_and_single_build_site(self):
        self.assertNotIn("build-push-action", self.release_text)
        for step in self.steps:
            run = str(step.get("run", ""))
            self.assertNotIn("docker build", run)
            self.assertNotIn("docker login", run)
        self.assertEqual(len(re.findall(r"(?m)^\s*docker build\b", GATE.read_text())), 1)
        publish = PUBLISH.read_text()
        for forbidden in ("docker build", "docker login", "set -x"):
            self.assertNotIn(forbidden, publish)
        self.assertNotIn("set -x", GATE.read_text())

    def test_order_gate_then_login_then_publish_then_cleanup(self):
        gate = step_index(self.steps, "runtime test")
        login = step_index(self.steps, "Log in to GHCR")
        publish = step_index(self.steps, "Tag and push tested image")
        cleanup = step_index(self.steps, "Cleanup")
        self.assertLess(gate, login)
        self.assertLess(login, publish)
        self.assertLess(publish, cleanup)
        self.assertEqual(self.steps[gate]["id"], "gate")
        self.assertEqual(self.steps[cleanup]["if"], "always()")
        self.assertLess(self.release_text.index("runtime test"),
                        self.release_text.index("Log in to GHCR"))
        self.assertIn("docker push", self.release_text)

    def test_login_and_push_blocked_unless_gate_passed(self):
        login = self.steps[step_index(self.steps, "Log in to GHCR")]
        publish = self.steps[step_index(self.steps, "Tag and push tested image")]
        self.assertTrue(login["uses"].startswith("docker/login-action@"))
        self.assertEqual(login["with"]["password"], "${{ secrets.GITHUB_TOKEN }}")
        for step in (login, publish):
            expr = step.get("if")
            self.assertIsNotNone(expr, "login/push must not use the implicit if")
            for job_ok in (True, False):
                for outcome in ("success", "failure", "cancelled", "skipped"):
                    for image_id in ("", "sha256:" + "a" * 64):
                        expected = job_ok and outcome == "success" and image_id != ""
                        self.assertEqual(eval_if(expr, job_ok, outcome, image_id), expected,
                                         (expr, job_ok, outcome, image_id))
        self.assertEqual(publish["env"]["EXPECTED_IMAGE_ID"],
                         "${{ steps.gate.outputs.image_id }}")

    def test_gate_and_publish_are_wired_to_resolved_values(self):
        gate = self.steps[step_index(self.steps, "runtime test")]
        publish = self.steps[step_index(self.steps, "Tag and push tested image")]
        self.assertEqual(gate["env"]["EXPECTED_COMMIT"], "${{ needs.prepare.outputs.sha }}")
        self.assertEqual(gate["env"]["EXPECTED_VERSION"], "${{ needs.prepare.outputs.version }}")
        self.assertGreaterEqual(int(gate["env"]["STOP_TIMEOUT"]), 40)
        self.assertEqual(publish["env"]["TAG"], "${{ needs.prepare.outputs.tag }}")
        self.assertEqual(publish["env"]["PRERELEASE"], "${{ needs.prepare.outputs.prerelease }}")
        self.assertEqual(publish["env"]["OWNER"], "${{ github.repository_owner }}")

    def test_secrets_not_echoed_in_run_scripts(self):
        for job in (self.job, self.ci["jobs"]["docker"]):
            for step in job["steps"]:
                self.assertNotIn("secrets.", str(step.get("run", "")))

    def test_ci_docker_job_gate_without_publish(self):
        job = self.ci["jobs"]["docker"]
        self.assertEqual(job.get("permissions"), {"contents": "read"})
        self.assertEqual(self.ci["permissions"], {"contents": "read"})
        text = yaml.safe_dump(job)
        for forbidden in ("docker/login-action", "docker push", "ghcr.io", "build-push-action"):
            self.assertNotIn(forbidden, text)
        gate = next(s for s in job["steps"] if "docker-runtime-gate.sh" in str(s.get("run", "")))
        self.assertGreaterEqual(int(gate["env"]["STOP_TIMEOUT"]), 40)
        self.assertEqual(job["steps"][-1]["if"], "always()")

    def test_scripts_are_executable_and_strict(self):
        for script in (GATE, PUBLISH):
            self.assertTrue(os.access(script, os.X_OK), script)
            self.assertIn("set -euo pipefail", script.read_text())


class DockerFiles(unittest.TestCase):
    def test_dockerfile_signal_user_and_health(self):
        lines = [l.strip() for l in (REPO / "Dockerfile").read_text().splitlines()]
        self.assertIn("STOPSIGNAL SIGTERM", lines)
        self.assertLess(lines.index("USER osu"),
                        next(i for i, l in enumerate(lines) if l.startswith("ENTRYPOINT")))
        self.assertTrue(any(l.startswith("HEALTHCHECK") for l in lines))

    def test_compose_grace_period_covers_mp_drain(self):
        compose = load_yaml(REPO / "docker-compose.yml")
        grace = compose["services"]["osu-rustmambo"]["stop_grace_period"]
        self.assertGreaterEqual(int(str(grace).rstrip("s")), 40)

    def test_dockerignore_excludes_secrets_and_state(self):
        lines = (REPO / ".dockerignore").read_text().splitlines()
        for needed in (".git", "target", "data", "config.toml", "*.token", "frontend/dist"):
            self.assertIn(needed, lines)
        self.assertNotIn("!frontend/dist", lines)


if __name__ == "__main__":
    unittest.main(verbosity=2)
