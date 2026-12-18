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

# Reviewed release artifacts, not a mapping from self-reported versions.
# Both binaries report 0.3.1 and share base 7cfffb65796f616287cb91b2c93e633e6a16eb4e.
# A new build must be reviewed independently before its digest is accepted.
TARGETS = {
    "a42d030336cb43277f66a689dcecd4232b31ca2a218df34655272688a2bdeab6": ("7A.1", True),
    "9564ca8ae538c0ce49f7069a31d1d0a0e3cc51cd1334c4368555c89eb0a87e9d": ("v0.3.1-compat", False),
}
# SHA256 over the seven ordered raw SQLx SHA384 checksums embedded in both builds.
MIGRATION_SET = "4752cd47172d0f72826dac5df86cda3bff3dbce81faceed8a5cf50dca20c9447"
MIGRATIONS = Path(__file__).resolve().parents[1] / "crates/core/migrations"
CURRENT = 7
LEDGER_COLUMNS = [
    ("version", "BIGINT", 0, None, 1),
    ("description", "TEXT", 1, None, 0),
    ("installed_on", "TIMESTAMP", 1, "CURRENT_TIMESTAMP", 0),
    ("success", "BOOLEAN", 1, None, 0),
    ("checksum", "BLOB", 1, None, 0),
    ("execution_time", "BIGINT", 1, None, 0),
]


class InvalidDatabase(Exception):
    pass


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
    if digest not in TARGETS:
        raise Blocked("unreviewed target digest")
    return TARGETS[digest]


def migrations():
    files = sorted(MIGRATIONS.glob("*.sql"))
    if [f.name.split("_")[0] for f in files] != [f"{i:04}" for i in range(1, CURRENT + 1)]:
        raise InvalidDatabase("unsupported local migration set")
    scripts = [f.read_bytes() for f in files]
    checksums = [hashlib.sha384(script).digest() for script in scripts]
    if hashlib.sha256(b"".join(checksums)).hexdigest() != MIGRATION_SET:
        raise InvalidDatabase("migration files differ from reviewed builds")
    return scripts, checksums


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
    scripts, checksums = migrations()
    rows = db.execute("""SELECT version, success, checksum FROM _sqlx_migrations
                         ORDER BY version LIMIT ?""", (CURRENT + 1,)).fetchall()
    version = len(rows)
    if version not in (2, 6, CURRENT) or rows != [
        (i, 1, digest) for i, digest in enumerate(checksums[:version], 1)
    ]:
        raise InvalidDatabase("unsupported or inconsistent migration ledger")
    with closing(sqlite3.connect(":memory:")) as reference:
        for script in scripts[:version]:
            reference.executescript(script.decode("utf-8"))
        if schema(db) != schema(reference):
            raise InvalidDatabase("schema does not match migration ledger")
    if version < CURRENT:
        return version, 0
    if db.execute("""SELECT 1 FROM users WHERE typeof(restricted) != 'integer'
                     OR restricted NOT IN (0,1) LIMIT 1""").fetchone():
        raise InvalidDatabase("invalid restriction flags")
    count = db.execute("SELECT count(*) FROM users WHERE restricted=1").fetchone()[0]
    return version, count


def moderation_digest(db, version):
    """Compare identity and audit content without printing or retaining rows."""
    digest = hashlib.sha256()
    if version == CURRENT:
        for query in ("SELECT id FROM users WHERE restricted=1 ORDER BY id",
                      "SELECT * FROM admin_audit_logs ORDER BY id"):
            for row in db.execute(query):
                # Both passes use this Python process and SQLite scalar types.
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
    name, enforces = identify(binary, staged)
    with closing(open_db(path)) as db:
        version, restricted = inspect_db(db)
        print(f"target={name} migrations={version} restricted_users={restricted}")
        if restricted and not enforces:
            raise Blocked("target cannot enforce existing restrictions")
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
