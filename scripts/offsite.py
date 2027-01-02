"""Encrypted daily snapshots. Never opens the live database or starts a server."""
import argparse
from contextlib import closing
from datetime import datetime, timezone
import fcntl
import gzip
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tarfile
import tempfile

import snapshot
from recovery_schema import check_ledger

ROOT = Path(__file__).resolve().parents[1]
STATE = ROOT / "ops/offsite"
DATE_FORMAT = "%Y%m%d-%H%M%S"
EXTRAS = {"beatmaps.tar.gz", "start.sh", "deploy-plan.sh", snapshot.MANIFEST}


def require(condition):
    if not condition:
        raise ValueError("validation failed")


def timestamp(value):
    require(re.fullmatch(r"[0-9]{8}-[0-9]{6}", value))
    return datetime.strptime(value, DATE_FORMAT).replace(tzinfo=timezone.utc)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run(*args, missing_ok=False):
    # Never forward provider errors, filenames or credentials to logs or Discord.
    result = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True,
                            timeout=1800)
    if missing_ok and result.returncode == 3:  # rclone directory not found
        return b"[]"
    result.check_returncode()
    return result.stdout


def notify(message):
    filename = os.getenv("OFFSITE_DISCORD_WEBHOOK_FILE")
    if not filename:
        return "disabled"
    try:
        fd = os.open(filename, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd) as stream:
            info = os.fstat(fd)
            require(stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid()
                    and not info.st_mode & 0o077 and info.st_size < 1024)
            url = stream.read().strip()
        match = re.fullmatch(r"https://discord\.com(/api/webhooks/[0-9]+/[-A-Za-z0-9._]+)", url)
        require(match)
        payload = json.dumps({"content": message, "allowed_mentions": {"parse": []}})
        # No redirects or proxy environment. The URL never enters child arguments.
        with closing(http.client.HTTPSConnection("discord.com", timeout=8)) as conn:
            conn.request("POST", match[1], payload, {"Content-Type": "application/json"})
            require(200 <= conn.getresponse().status < 300)
        return "sent"
    except Exception:
        return "failed"


def log(message):
    line = datetime.now(timezone.utc).isoformat(timespec="seconds") + " " + message
    with (STATE / "offsite-backup.log").open("a") as out:
        print(line, file=out)
    print(line)


def entries(directory):
    require(directory.is_dir() and not directory.is_symlink())
    files = list(directory.iterdir())
    require(all(p.is_file() and not p.is_symlink() for p in files))
    return {p.name for p in files}


def validate(folder, extras=False):
    names = entries(folder)
    if extras:
        require(names == EXTRAS)
    else:
        require(snapshot.REQUIRED <= names <= snapshot.ALLOWED)
        require((folder / "FORMAT").read_bytes() == snapshot.FORMAT.encode())
    # Compare against the complete expected set. Never open paths from a manifest.
    actual = (folder / snapshot.MANIFEST).read_bytes()
    expected = snapshot.checksums(folder).encode()
    require(sorted(actual.splitlines()) == sorted(expected.splitlines()))
    return expected


def verify_database(path):
    uri = path.resolve().as_uri() + "?mode=ro&immutable=1"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        require(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)])
        require(db.execute("PRAGMA foreign_key_check").fetchone() is None)
        level = db.execute("SELECT COUNT(*) FROM _sqlx_migrations").fetchone()[0]
        check_ledger(db, level)
    return level


def read_recipient(path):
    text = path.read_text()
    require("AGE-SECRET-KEY" not in text)
    keys = [line.strip() for line in text.splitlines()
            if line.strip() and not line.lstrip().startswith("#")]
    require(len(keys) == 1 and re.fullmatch("age1[a-z0-9]+", keys[0]))
    return keys[0]


def source_fingerprint(recipient, manifests):
    return hashlib.sha256(recipient.encode() + b"".join(manifests)).hexdigest()


def remote_root(args):
    require(re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_-]*", args.remote))
    require(all(re.fullmatch(r"[a-zA-Z0-9_][-a-zA-Z0-9_.]*", part)
                for part in args.remote_path.split("/")))
    return f"{args.remote}:{args.remote_path}"


def listing(remote, missing_ok=False):
    items = json.loads(run("rclone", "lsjson", remote, missing_ok=missing_ok))
    require(len({item["Name"] for item in items}) == len(items))
    return items


def stamps(remote, missing_ok=False):
    return sorted(item["Name"] for item in listing(remote, missing_ok)
                  if item["IsDir"] and re.fullmatch(r"[0-9]{8}-[0-9]{6}", item["Name"]))


def filename(stamp):
    timestamp(stamp)
    return f"rustmambo-{stamp}.tar.gz.age"


def verify_pair(folder, name, expected=None):
    archive = folder / name
    sidecar = folder / (name + ".sha256")
    require(sidecar.stat().st_size <= 256)
    value = digest(archive)
    require(sidecar.read_bytes() == f"{value}  {name}\n".encode())
    with archive.open("rb") as stream:
        require(stream.readline(32) == b"age-encryption.org/v1\n")
    if expected is not None:
        require(value == expected)
    return value


def pair_listing(remote, name):
    items = listing(remote)
    require({item["Name"] for item in items} == {name, name + ".sha256"})
    for item in items:
        require(not item["IsDir"] and item["Size"] > 0)
        if item["Name"].endswith(".sha256"):
            require(item["Size"] <= 256)


def download(remote, folder, name, expected=None):
    pair_listing(remote, name)
    for part in (name + ".sha256", name):
        run("rclone", "copyto", "--ignore-times", f"{remote}/{part}", folder / part)
    return verify_pair(folder, name, expected)


def prune(remote, stamp, days, minimum):
    dates = stamps(remote)
    require(stamp in dates)
    now = datetime.now(timezone.utc)
    expired = [old for old in dates[:-minimum]
               if old != stamp and (now - timestamp(old)).days >= days]
    if not expired:
        return 0
    # An interrupted upload can leave a timestamp directory with only one
    # object. Check the protected set before deleting even the oldest pair.
    for recent in dates[-minimum:]:
        pair_listing(f"{remote}/{recent}", filename(recent))
    removed = 0
    for old in expired:
        # Delete only the two known objects, never recursively purge a folder.
        name = filename(old)
        path = f"{remote}/{old}"
        pair_listing(path, name)
        for part in (name, name + ".sha256"):
            run("rclone", "deletefile", f"{path}/{part}")
        run("rclone", "rmdir", path)
        removed += 1
    return removed


class Upload:
    def __init__(self, args):
        self.args = args
        self.phase = "setup"
        self.stamp = "unknown"

    def execute(self, work):
        args = self.args
        days = int(os.getenv("RETENTION_DAYS", "30"))
        minimum = int(os.getenv("MIN_KEEP", "7"))
        require(days > 0 and minimum > 0)
        self.phase = "recipient"
        recipient = read_recipient(Path(os.environ["RECIPIENT_FILE"]))
        run("age", "-r", recipient)  # Let age validate its native recipient formats on empty input.

        self.phase = "snapshot"
        root = ROOT / "daily-backups"
        require(not root.is_symlink() and not (root / "extras").is_symlink())
        stamp = args.stamp or max(p.name for p in root.iterdir()
                                  if re.fullmatch(r"[0-9]{8}-[0-9]{6}", p.name))
        name = filename(stamp)
        self.stamp = stamp
        sources = {"snapshot": root / stamp}
        extras = root / "extras" / stamp
        if extras.exists() or extras.is_symlink():
            sources["extras"] = extras
        manifests = {kind: validate(path, kind == "extras") for kind, path in sources.items()}
        verify_database(sources["snapshot"] / snapshot.DB)
        snapshot.verify_replay_coverage(
            sources["snapshot"] / snapshot.DB,
            sources["snapshot"] / "replays.tar.gz",
        )
        if not args.pack_only:
            self.phase = "remote-list"
            remote = remote_root(args)
            target = f"{remote}/{stamp}"
            # A local receipt also detects replacement of both remote files or
            # changes in the source snapshot, extras or encryption recipient.
            fingerprint = source_fingerprint(recipient, manifests.values())
            receipt = STATE / (hashlib.sha256(target.encode()).hexdigest() + ".json")
            if stamp in stamps(remote, missing_ok=True) and not args.force:
                self.phase = "verify-existing"
                checksum = download(target, work, name)
                if receipt.exists():
                    require(json.loads(receipt.read_text()) == [fingerprint, checksum])
                log(f"SKIP verified stamp={stamp} receipt={int(receipt.exists())}")
                return

        self.phase = "pack"
        payload = work / "payload"
        out = work / "out"
        out.mkdir()
        for kind, src in sources.items():
            dest = payload / kind
            shutil.copytree(src, dest, symlinks=True)
            require(validate(dest, kind == "extras") == manifests[kind])
        bundle = work / "bundle.tar.gz"
        with tarfile.open(bundle, "w:gz") as tar:
            tar.add(payload, arcname=".")
        self.phase = "encrypt"
        run("age", "-r", recipient, "-o", out / name, bundle)
        bundle.unlink()
        shutil.rmtree(payload)
        checksum = digest(out / name)
        (out / (name + ".sha256")).write_text(f"{checksum}  {name}\n")
        verify_pair(out, name, checksum)
        details = f"stamp={stamp} bytes={(out / name).stat().st_size} extras={int(len(sources) == 2)}"
        if args.pack_only:
            require(args.pack_only.is_dir())
            require(not any((args.pack_only / f.name).exists() or
                            (args.pack_only / f.name).is_symlink() for f in out.iterdir()))
            for file in out.iterdir():
                with file.open("rb") as src, (args.pack_only / file.name).open("xb") as dst:
                    shutil.copyfileobj(src, dst)
            log("PACK_ONLY_OK " + details)
            return
        self.phase = "upload"
        run("rclone", "copy", "--ignore-times" if args.force else "--immutable", out, target)
        self.phase = "verify-upload"
        download(target, work, name, checksum)
        temp = receipt.with_suffix(".tmp")
        temp.write_text(json.dumps([fingerprint, checksum]))
        temp.replace(receipt)
        self.phase = "retention"
        removed = prune(remote, stamp, days, minimum)
        log(f"SUCCESS {details} pruned={removed}")


def backup(args):
    job = Upload(args)
    try:
        STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
        require(not STATE.is_symlink())
        STATE.chmod(0o700)
        job.phase = "lock"
        with (STATE / ".offsite.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with tempfile.TemporaryDirectory(prefix="offsite-") as work:
                job.execute(Path(work))
    except Exception as error:
        code = error.returncode if isinstance(error, subprocess.CalledProcessError) else 1
        code = code if 0 < code < 256 else 1
        message = f"Off-site backup FAILED phase={job.phase} stamp={job.stamp} exit={code}"
        alert = "disabled" if args.pack_only else notify(message)
        message += f" discord={alert}"
        print(message, file=sys.stderr)
        try:
            log(message)
        except OSError:
            pass
        return code
    return 0


def extract(bundle, root):
    # Accept the legacy GNU tar layout and the Python packer's layout.
    with gzip.open(bundle, "rb") as stream:
        with tarfile.open(fileobj=stream, mode="r|") as tar:
            for member in tar:
                path = Path(member.name)
                require(not path.is_absolute() and ".." not in path.parts)
                if member.isdir():
                    require(path in (Path("."), Path("snapshot"), Path("extras")))
                    (root / path).mkdir(exist_ok=True)
                    continue
                require(member.isfile() and len(path.parts) == 2)
                allowed = {"snapshot": snapshot.ALLOWED, "extras": EXTRAS}
                require(path.name in allowed[path.parts[0]])
                dest = root / path
                dest.parent.mkdir(exist_ok=True)
                with tar.extractfile(member) as src, dest.open("xb") as dst:
                    shutil.copyfileobj(src, dst)
        while stream.read(1024 * 1024):
            pass


def verify(args):
    with tempfile.TemporaryDirectory(prefix="offsite-drill-") as folder:
        work = Path(folder)
        if args.local_dir:
            local = args.local_dir
            stamp = args.stamp or max(m[1] for p in local.iterdir()
                                      if (m := re.fullmatch(r"rustmambo-([0-9]{8}-[0-9]{6})\.tar\.gz\.age", p.name)))
            name = filename(stamp)
            for part in (name, name + ".sha256"):
                require((local / part).is_file() and not (local / part).is_symlink())
                shutil.copyfile(local / part, work / part)
            verify_pair(work, name)
        else:
            remote = remote_root(args)
            stamp = args.stamp or max(stamps(remote))
            name = filename(stamp)
            download(f"{remote}/{stamp}", work, name)
        bundle = work / "bundle.tar.gz"
        run("age", "-d", "-i", args.identity, "-o", bundle, work / name)
        extract(bundle, work)
        source = work / "snapshot"
        validate(source)
        restored = work / "restored"
        restored.mkdir()
        snapshot.prepare(source, restored)
        snapshot.verify_replay_coverage(source / snapshot.DB, source / "replays.tar.gz")
        level = verify_database(restored / snapshot.DB)
        extras = work / "extras"
        if extras.exists():
            validate(extras, True)
            snapshot.unpack(extras / "beatmaps.tar.gz", restored / "beatmaps")
        print(f"RESTORE_DRILL_OK stamp={stamp} integrity=ok fk_errors=0 "
              f"migrations={level} archives=OK extras={int(extras.exists())}")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    modes = parser.add_subparsers(dest="action", required=True)
    upload = modes.add_parser("backup", allow_abbrev=False)
    restore = modes.add_parser("verify", allow_abbrev=False)
    for sub in (upload, restore):
        sub.add_argument("--stamp")
        sub.add_argument("--remote", default=os.getenv("REMOTE_NAME", ""))
        sub.add_argument("--remote-path", default=os.getenv("REMOTE_PATH", ""))
    options = upload.add_mutually_exclusive_group()
    options.add_argument("--force", action="store_true")
    options.add_argument("--pack-only", type=Path)
    restore.add_argument("--identity", type=Path, required=True)
    restore.add_argument("--local-dir", type=Path)
    args = parser.parse_args()
    if args.action == "backup":
        return backup(args)
    try:
        verify(args)
    except Exception as error:
        print(f"RESTORE_DRILL_FAILED ({type(error).__name__})", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
