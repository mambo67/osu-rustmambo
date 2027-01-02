#!/usr/bin/env python3
"""Read-only moderation gate. Optionally rehearse migration on a private copy.

Exit 0 = allowed, 1 = database/rehearsal error, 2 = blocked. This command
never replaces an installation or starts a network listener.
"""
import argparse
from contextlib import closing
import hashlib
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess
import tempfile
from typing import NamedTuple

from recovery_schema import CURRENT, InvalidDatabase, check_ledger

class Target(NamedTuple):
    name: str
    restrict: bool
    sessions: bool
    restricted_staff: bool = False
    replay_privacy: bool = False


STAFF_BITS = 32 | 64  # PRIV_ADMIN | PRIV_OWNER
REVOKED = frozenset({
    "7393d5f7e759f3b4248fde2da37014611a3072b0a1fac7857d52686e49ca3d6e",  # retired v0.4.5-compat rebuild
    "346655fb3bfcc59cf96bfe5cf82d920bcfdee6d827c5a081a4ba2e75df886be5",  # retired v0.4.5-compat original
    "552f78f355c01dd67cc705d016833babf8e64c6bed0aa1da416b62266756ca40",  # retired v0.4.10
})

# Only historical compatibility tests may exercise these builds. Keep their
# digests out of the operational policy even if an old allowlist is restored.
HISTORICAL = frozenset({
    "eac7199e8ace6ba8dfd66d9e97e29a2c9e2659b72f09915af8b5253b3102747e",  # v0.4.9
    "e84a2283f589af4d7c0c4044df0c4da1dc7c3e4cc4dc49c5bed84fb652071c62",  # v0.4.8
    "2bfbe7e41d01edcbc63682c8bf4984a5b938b1a7e10c9bdfd666e92d85551e49",  # v0.4.6-post-refactor
    "0ced8c640f701e7212ab173bce5bbf5124f071f1ae8f258323a054cc697772c1",  # v0.3.1-compat
})

# Reviewed release artifacts, not a mapping from self-reported versions.
# Review the digest and observed behavior together for every new build.
# Both historical v0.4.5-compat builds and v0.4.10 are explicitly revoked.
# Test-only pins for the privacy backport do not grant operational approval.
TARGETS = {
    "b945facda6289c231003f593f69153bd550830c353e5e80026a95b6975502130": Target("v0.4.21", True, True, restricted_staff=True, replay_privacy=True),
    "a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009": Target("v0.4.20", True, True, restricted_staff=True, replay_privacy=True),
    "74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c": Target("v0.4.19", True, True, restricted_staff=True, replay_privacy=True),
    "74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1": Target("v0.4.18", True, True, restricted_staff=True, replay_privacy=True),
    "d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9": Target("v0.4.17", True, True, restricted_staff=True, replay_privacy=True),
    "2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9": Target("v0.4.16", True, True, restricted_staff=True, replay_privacy=True),
    "be6e780f98b68c1ad84dfa3756e69449604bc8b505f3c73a2398fbcbb61aa2bb": Target("v0.4.15", True, True, restricted_staff=True, replay_privacy=True),
    "7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a": Target("v0.4.14", True, True, replay_privacy=True),
    "fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2": Target("v0.4.13", True, True, replay_privacy=True),
    "b9bd27320891f4406d91fcb88df224a53c91c83ab16237361f668d5616b4ceb0": Target("v0.4.12", True, True, replay_privacy=True),
    "a029f089028973a0b97c6b87057a5f0b409a93da4dd2e88f6b1a1bdcd5c35125": Target("v0.4.11", True, True, replay_privacy=True),
}
LEDGER_COLUMNS = [
    ("version", "BIGINT", 0, None, 1),
    ("description", "TEXT", 1, None, 0),
    ("installed_on", "TIMESTAMP", 1, "CURRENT_TIMESTAMP", 0),
    ("success", "BOOLEAN", 1, None, 0),
    ("checksum", "BLOB", 1, None, 0),
    ("execution_time", "BIGINT", 1, None, 0),
]


class Blocked(Exception):
    pass


def identify(binary, staged):
    """Hash without executing the input. Only the verified private copy may run."""
    try:
        fd = os.open(binary, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as source:
            mode = os.fstat(fd).st_mode
            if not stat.S_ISREG(mode) or not mode & 0o111:
                raise Blocked("target must be a regular executable")
            if staged is not None:
                with staged.open("xb") as dest:
                    shutil.copyfileobj(source, dest)
                with staged.open("rb") as copy:
                    digest = hashlib.file_digest(copy, "sha256").hexdigest()
            else:
                digest = hashlib.file_digest(source, "sha256").hexdigest()
    except OSError:
        raise Blocked("target unavailable or unsafe") from None
    if digest in REVOKED or digest in HISTORICAL or digest not in TARGETS:
        raise Blocked("unreviewed target digest")
    return TARGETS[digest]


def schema(db):
    # Include constraints, indexes and any unexpected views or triggers.
    return db.execute("""
        SELECT type, name, sql FROM sqlite_schema
        WHERE name NOT GLOB 'sqlite_*' AND name != '_sqlx_migrations'
        ORDER BY type, name
    """).fetchall()


def inspect_db(db):
    """Validate one consistent SQLite snapshot, including committed WAL pages."""
    db.execute("PRAGMA trusted_schema=OFF")
    db.execute("PRAGMA query_only=ON")
    db.execute("BEGIN")
    if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
        raise InvalidDatabase("integrity check failed")
    if db.execute("PRAGMA foreign_key_check").fetchone():
        raise InvalidDatabase("foreign key check failed")
    if not db.execute("""SELECT 1 FROM sqlite_schema
                         WHERE type='table' AND name='_sqlx_migrations'""").fetchone():
        raise InvalidDatabase("missing SQLx ledger")
    columns = db.execute("PRAGMA table_info(_sqlx_migrations)")
    if [row[1:] for row in columns] != LEDGER_COLUMNS:
        raise InvalidDatabase("invalid SQLx ledger schema")
    version = db.execute("SELECT count(*) FROM _sqlx_migrations").fetchone()[0]
    scripts = check_ledger(db, version)
    with closing(sqlite3.connect(":memory:")) as reference:
        for script in scripts:
            reference.executescript(script.decode("utf-8"))
        if schema(db) != schema(reference):
            raise InvalidDatabase("schema does not match migration ledger")
    if db.execute(
        "SELECT 1 FROM users WHERE typeof(privileges) != 'integer' OR privileges < 0 LIMIT 1"
    ).fetchone():
        raise InvalidDatabase("invalid privilege flags")
    if version < 7:
        return version, 0
    if db.execute("""SELECT 1 FROM users WHERE typeof(restricted) != 'integer'
                     OR restricted NOT IN (0,1) LIMIT 1""").fetchone():
        raise InvalidDatabase("invalid restriction flags")
    count = db.execute("SELECT count(*) FROM users WHERE restricted=1").fetchone()[0]
    return version, count


def moderation_digest(db, version):
    """Compare identity and audit content without printing or retaining rows."""
    digest = hashlib.sha256()
    # Newly introduced tables must be empty on upgrade. Only compare non-null
    # replay hashes, since legacy scores have no replay_hash column.
    queries = (
        (1, "SELECT id, privileges FROM users ORDER BY id"),
        (7, "SELECT id FROM users WHERE restricted=1 ORDER BY id"),
        (7, "SELECT * FROM admin_audit_logs ORDER BY id"),
        (8, "SELECT * FROM invite_codes ORDER BY code"),
        (8, "SELECT * FROM password_reset_tokens ORDER BY token_id"),
        (9, "SELECT * FROM web_sessions ORDER BY token_hash"),
        (10, "SELECT * FROM beatmap_rank_requests ORDER BY id"),
        (10, "SELECT * FROM score_flags ORDER BY id"),
        (10, "SELECT id,replay_hash FROM scores WHERE replay_hash IS NOT NULL ORDER BY id"),
    )
    for since, query in queries:
        digest.update(query.encode() + b"\0")
        if version >= since:
            for row in db.execute(query):
                digest.update(repr(row).encode("utf-8") + b"\n")
    return digest.digest()


def rehearse(root, staged, expected):
    # Only a --migrate-only child in a fresh directory. No caller config,
    # database URL, production credentials or command line carry over.
    staged.chmod(0o500)
    result = subprocess.run(
        [staged, "--migrate-only"], cwd=root, timeout=30,
        env={"HOME": str(root), "TMPDIR": str(root), "TOKIO_WORKER_THREADS": "1"},
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    if result.returncode:
        raise InvalidDatabase("migration rehearsal failed")
    with closing(open_db(root / "data/osu_aio.db")) as copy:
        if inspect_db(copy)[0] != CURRENT or moderation_digest(copy, CURRENT) != expected:
            raise InvalidDatabase("unexpected migration or moderation result")


def open_db(path):
    if path.is_symlink() or not path.is_file():
        raise InvalidDatabase("database unavailable")
    return sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True, timeout=5)


def check(path, binary, root=None):
    staged = root / "server" if root else None
    target = identify(binary, staged)
    with closing(open_db(path)) as db:
        version, restricted = inspect_db(db)
        print(f"target={target.name} migrations={version} restricted_users={restricted}")
        if not target.replay_privacy:
            raise Blocked("target lacks reviewed replay privacy")
        if restricted and not target.restrict:
            raise Blocked("target cannot enforce existing restrictions")
        if restricted and not target.restricted_staff and db.execute(
            "SELECT 1 FROM users WHERE restricted=1 AND (privileges & ?) != 0 LIMIT 1",
            (STAFF_BITS,),
        ).fetchone():
            raise Blocked("target cannot enforce restricted staff authorization")
        if version >= 9 and not target.sessions and db.execute(
            "SELECT 1 FROM web_sessions WHERE expires_at > datetime('now') "
            "OR datetime(expires_at) IS NULL LIMIT 1"
        ).fetchone():
            raise Blocked("target lacks persistent web sessions")
        if root:
            expected = moderation_digest(db, version)
            (root / "data").mkdir()
            with closing(sqlite3.connect(root / "data/osu_aio.db")) as copy:
                db.backup(copy)
    if root:
        rehearse(root, staged, expected)
        print("REHEARSED on isolated copy")
    print("ALLOWED for this snapshot only")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("database", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--rehearse", action="store_true",
                        help="run the verified target on a disposable database copy")
    args = parser.parse_args()
    try:
        if args.rehearse:
            with tempfile.TemporaryDirectory(prefix="rollback-qa-") as tmp:
                check(args.database, args.binary, Path(tmp).resolve())
        else:
            check(args.database, args.binary)
    except Blocked as error:
        print(f"BLOCKED: {error}")
        return 2
    except InvalidDatabase as error:
        print(f"ERROR: {error}")
        return 1
    except (OSError, sqlite3.Error, subprocess.SubprocessError) as error:
        print(f"ERROR: preflight unavailable ({type(error).__name__})")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
