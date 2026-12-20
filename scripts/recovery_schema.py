"""Reviewed SQLx migrations shared by recovery and shutdown checks."""
import hashlib
from pathlib import Path

# SHA256 over the ordered raw SQLx SHA384 checksums. Review before extending.
MIGRATION_SET = "033e6b3f04a67f0e6302d1f8babc752403bd667743f75eaa65fabcc9027ebaeb"
MIGRATIONS = Path(__file__).resolve().parents[1] / "crates/core/migrations"
CURRENT = 10
SUPPORTED = (2, 6, 7, 8, 9, CURRENT)


class InvalidDatabase(Exception):
    pass


def migrations(directory=None):
    files = sorted((directory or MIGRATIONS).glob("*.sql"))
    if [f.name.split("_")[0] for f in files] != [f"{i:04}" for i in range(1, CURRENT + 1)]:
        raise InvalidDatabase("unsupported local migration set")
    scripts = [f.read_bytes() for f in files]
    checksums = [hashlib.sha384(script).digest() for script in scripts]
    if hashlib.sha256(b"".join(checksums)).hexdigest() != MIGRATION_SET:
        raise InvalidDatabase("migration files differ from reviewed builds")
    return scripts, checksums


def check_ledger(db, level=CURRENT, *, directory=None):
    if level not in SUPPORTED:
        raise InvalidDatabase("unsupported migration level")
    scripts, checksums = migrations(directory)
    expected = [(i, digest, 1) for i, digest in enumerate(checksums[:level], 1)]
    actual = db.execute("SELECT version, checksum, success FROM _sqlx_migrations "
                        "ORDER BY version LIMIT ?", (level + 1,)).fetchall()
    if actual != expected:
        raise InvalidDatabase(f"SQLx version, checksum or status mismatch through {level:04}")
    return scripts[:level]
