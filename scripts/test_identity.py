"""Shared immutable test-only binary identity registry and pre-exec verifier.

Used by scripts/test-round-a2.py and scripts/test-rollback-preflight.py.
Never grants Production approval and never modifies scripts/rollback-preflight.py.
"""
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
from types import MappingProxyType
from typing import Callable, Mapping

SCHEMA_V2 = "test-inventory-v2"
SCHEMA_B1_SANDBOX = "b1-sandbox-v1"
EXPECTED_ROLES = (
    "baseline-v0414",
    "gh-v0414",
    "v0413",
    "candidate",
    "instrumented",
    "modern-compat",
)
IMMUTABLE_BASE_ROLES = ("baseline-v0414", "gh-v0414", "v0413")
MOD_BASE_COMMIT = "3584f82ce27c75a38d81ac0caab4c49b225124fd"
MOD_COMPAT_COMMIT = MOD_BASE_COMMIT + "-compat"
V14_COMMIT = "999bb4273670e97168f9fd924d65a6edd97f05b6"
V13_COMMIT = "8b5b5b44634836565902c6146f0619012b340619"
ROUND_C_COMMIT = "41c61c3ba9c012376bf3896e23e1cbc2cee2d5b1"
VERSION_RE = re.compile(r"^osu!RustMambo (?P<version>[^ ]+) \((?P<commit>[^)]+)\)$")


class IdentityError(Exception):
    """Raised when a test binary or inventory fails strict identity checks."""


@dataclass(frozen=True)
class ArtifactSpec:
    role: str
    sha256: str
    version: str
    commit: str
    revision: str = ""


@dataclass(frozen=True)
class TestInventory:
    name: str
    schema_version: str
    modern_revision: str
    artifacts: Mapping[str, ArtifactSpec]

    def pins(self) -> dict[str, str]:
        return {role: spec.sha256 for role, spec in self.artifacts.items()}


def _is_hex64(value: object) -> bool:
    return (
        isinstance(value, str)
        and len(value) == 64
        and all(ch in "0123456789abcdef" for ch in value)
    )


def _is_valid_commit(value: object) -> bool:
    if not isinstance(value, str) or not value:
        return False
    base = value.removesuffix("-compat")
    if base == "0" * 40:
        return False
    return len(base) == 40 and all(ch in "0123456789abcdef" for ch in base)


def _is_valid_version(value: object) -> bool:
    return isinstance(value, str) and bool(value) and value == value.strip()


def _reject_duplicate_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    obj: dict[str, object] = {}
    for key, val in pairs:
        if key in obj:
            raise IdentityError(f"IDENTITY FAIL: duplicate JSON key {key!r}")
        obj[key] = val
    return obj


RETIRED_MODERN_DIGESTS = frozenset({
    "7393d5f7e759f3b4248fde2da37014611a3072b0a1fac7857d52686e49ca3d6e",
    "346655fb3bfcc59cf96bfe5cf82d920bcfdee6d827c5a081a4ba2e75df886be5",
})

BASE_ARTIFACTS = MappingProxyType({
    "baseline-v0414": ArtifactSpec(
        role="baseline-v0414",
        sha256="7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="v0.4.14",
    ),
    "gh-v0414": ArtifactSpec(
        role="gh-v0414",
        sha256="758764416727dd6c5fca4b714f3339d2580202f8664b1ee9cf100e3449b659ec",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="gh-v0.4.14",
    ),
    "v0413": ArtifactSpec(
        role="v0413",
        sha256="fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2",
        version="0.4.13",
        commit=V13_COMMIT,
        revision="v0.4.13",
    ),
})

MODERN_REVISIONS = MappingProxyType({
    "a3": ArtifactSpec(
        role="modern-compat",
        sha256="746a9c4499ffa15b5c4f90a96024f99f58c0e7e6e0c4bf9ce5d1b5d90ee026e4",
        version="0.4.5",
        commit=MOD_COMPAT_COMMIT,
        revision="a3",
    ),
    "b1": ArtifactSpec(
        role="modern-compat",
        sha256="018f52447d8550373a43440f91d12d5796337feb13c6bb8f669e095037d74047",
        version="0.4.5",
        commit=MOD_COMPAT_COMMIT,
        revision="b1",
    ),
})

REVIEWED_CANDIDATES = MappingProxyType({
    "historical-a3": ArtifactSpec(
        role="candidate",
        sha256="2d795719ddc2d625ebd885c75081c399e2fb6099757c29273e64f7ca9ce28eb6",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="historical-a3",
    ),
    "round-b1": ArtifactSpec(
        role="candidate",
        sha256="091b7d7fc4624b0bbfbd55314b17667dfa9425470253340811355196262b46e1",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="round-b1",
    ),
    "round-b11": ArtifactSpec(
        role="candidate",
        sha256="7e351f3e54e0f029bf2c2ebbfa9548a52c0cfae8744cc24f0797dc25ff240022",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="round-b11",
    ),
    "round-c": ArtifactSpec(
        role="candidate",
        sha256="667bf76fb17c9dfcc74ca87c63c7e7c4d301804ad636b74b1e5681687460c537",
        version="0.4.14",
        commit=ROUND_C_COMMIT,
        revision="round-c",
    ),
})

REVIEWED_INSTRUMENTED = MappingProxyType({
    "historical-a3": ArtifactSpec(
        role="instrumented",
        sha256="60c227e2d6c6e92b1dd20ff8cbd5f5d442f29edc2af549a52ca59c7174fa29b1",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="historical-a3",
    ),
    "round-b1": ArtifactSpec(
        role="instrumented",
        sha256="4a0d64b8a9d31cd5db67d4a737178a1e4d6b5964c28ecc53b9147ce27367e859",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="round-b1",
    ),
    "round-b11": ArtifactSpec(
        role="instrumented",
        sha256="f619b51c149d1a68ad9bdd4777afeb5b88bd3924a2b55793137164144e900504",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="round-b11",
    ),
    "round-c": ArtifactSpec(
        role="instrumented",
        sha256="f619b51c149d1a68ad9bdd4777afeb5b88bd3924a2b55793137164144e900504",
        version="0.4.14",
        commit=V14_COMMIT,
        revision="round-c",
    ),
})


def _build_inventory(name: str, modern_rev: str) -> TestInventory:
    mapping = {
        **BASE_ARTIFACTS,
        "candidate": REVIEWED_CANDIDATES[name],
        "instrumented": REVIEWED_INSTRUMENTED[name],
        "modern-compat": MODERN_REVISIONS[modern_rev],
    }
    return TestInventory(
        name=name,
        schema_version=SCHEMA_V2,
        modern_revision=modern_rev,
        artifacts=MappingProxyType(mapping),
    )


INVENTORIES = MappingProxyType({
    "historical-a3": _build_inventory("historical-a3", "a3"),
    "round-b1": _build_inventory("round-b1", "b1"),
    "round-b11": _build_inventory("round-b11", "b1"),
    "round-c": _build_inventory("round-c", "b1"),
})


def get_inventory(name: str) -> TestInventory:
    if name not in INVENTORIES:
        raise IdentityError(f"IDENTITY FAIL: unknown inventory revision {name!r}")
    return INVENTORIES[name]


def resolve_inventory_by_pins(pins: Mapping[str, object], *, modern_revision: str | None = None) -> TestInventory:
    if not isinstance(pins, Mapping) or set(pins.keys()) != set(EXPECTED_ROLES):
        raise IdentityError("IDENTITY FAIL: PINS JSON must contain exact 6 role keys")
    normalized: dict[str, str] = {}
    for role, digest in pins.items():
        if not _is_hex64(digest):
            raise IdentityError(f"IDENTITY FAIL: invalid sha256 hex for role {role!r}")
        normalized[role] = digest
    if normalized["modern-compat"] in RETIRED_MODERN_DIGESTS:
        raise IdentityError("IDENTITY FAIL: retired modern-compat digest rejected")
    if len(set(normalized.values())) != len(normalized):
        raise IdentityError("IDENTITY FAIL: duplicate role digest in pins JSON")
    if modern_revision is not None:
        if modern_revision not in MODERN_REVISIONS:
            raise IdentityError(f"IDENTITY FAIL: unknown modern revision {modern_revision!r}")
        if normalized["modern-compat"] != MODERN_REVISIONS[modern_revision].sha256:
            raise IdentityError(
                f"IDENTITY FAIL: immutable role 'modern-compat' digest does not match revision {modern_revision!r}"
            )
    for role in IMMUTABLE_BASE_ROLES:
        if normalized[role] != BASE_ARTIFACTS[role].sha256:
            raise IdentityError(f"IDENTITY FAIL: immutable role {role!r} does not match reviewed digest")
    matched = [
        inv for inv in INVENTORIES.values()
        if (modern_revision is None or inv.modern_revision == modern_revision)
        and inv.pins() == normalized
    ]
    if len(matched) != 1:
        raise IdentityError(
            "IDENTITY FAIL: mixed or unreviewed artifact set does not match any reviewed inventory"
        )
    return matched[0]


def resolve_modern_spec(revision: str) -> ArtifactSpec:
    if revision not in MODERN_REVISIONS:
        raise IdentityError(f"IDENTITY FAIL: unknown modern revision {revision!r}")
    return MODERN_REVISIONS[revision]


def _validate_unique_non_retired(artifacts: Mapping[str, ArtifactSpec]) -> None:
    if set(artifacts.keys()) != set(EXPECTED_ROLES):
        missing = sorted(set(EXPECTED_ROLES) - set(artifacts.keys()))
        extra = sorted(set(artifacts.keys()) - set(EXPECTED_ROLES))
        raise IdentityError(f"IDENTITY FAIL: invalid role set missing={missing} extra={extra}")
    seen: dict[str, str] = {}
    for role, spec in artifacts.items():
        if not isinstance(spec, ArtifactSpec):
            raise IdentityError(f"IDENTITY FAIL: invalid artifact entry for role {role!r}")
        if spec.role != role:
            raise IdentityError(f"IDENTITY FAIL: role mismatch entry={spec.role!r} expected={role!r}")
        if not _is_hex64(spec.sha256):
            raise IdentityError(f"IDENTITY FAIL: invalid sha256 hex for role {role!r}")
        if spec.sha256 in RETIRED_MODERN_DIGESTS:
            raise IdentityError(f"IDENTITY FAIL: retired modern-compat digest rejected for role {role!r}")
        if not _is_valid_version(spec.version):
            raise IdentityError(f"IDENTITY FAIL: invalid version for role {role!r}")
        if not _is_valid_commit(spec.commit):
            raise IdentityError(f"IDENTITY FAIL: invalid commit for role {role!r}")
        if spec.sha256 in seen:
            raise IdentityError(
                f"IDENTITY FAIL: duplicate digest across roles {seen[spec.sha256]!r} and {role!r}"
            )
        seen[spec.sha256] = role


def _resolve_from_pins_dict(
    pins: Mapping[str, object],
    *,
    schema_version: str,
    modern_revision: str,
) -> TestInventory:
    inv = resolve_inventory_by_pins(pins, modern_revision=modern_revision)
    _validate_unique_non_retired(inv.artifacts)
    return TestInventory(
        name=inv.name,
        schema_version=schema_version,
        modern_revision=inv.modern_revision,
        artifacts=inv.artifacts,
    )


def _read_regular_file_text(path: Path) -> str:
    try:
        lstat = os.lstat(path)
    except OSError:
        raise IdentityError("IDENTITY FAIL: inventory file missing or unreadable") from None
    if stat.S_ISLNK(lstat.st_mode):
        raise IdentityError("IDENTITY FAIL: symlink inventory file rejected")
    if not stat.S_ISREG(lstat.st_mode):
        raise IdentityError("IDENTITY FAIL: inventory path must be a regular file")
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as handle:
            fst = os.fstat(fd)
            if not stat.S_ISREG(fst.st_mode):
                raise IdentityError("IDENTITY FAIL: inventory path changed during open")
            return handle.read().decode("utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise IdentityError(f"IDENTITY FAIL: invalid inventory file ({type(exc).__name__})") from exc


def load_inventory_file(path: Path) -> TestInventory:
    text = _read_regular_file_text(path)
    try:
        raw = json.loads(text, object_pairs_hook=_reject_duplicate_keys)
    except json.JSONDecodeError as exc:
        raise IdentityError(f"IDENTITY FAIL: invalid inventory JSON ({type(exc).__name__})") from exc
    if not isinstance(raw, dict):
        raise IdentityError("IDENTITY FAIL: inventory JSON must be an object")

    if "schema_version" not in raw:
        return _resolve_from_pins_dict(
            raw,
            schema_version="legacy-6key",
            modern_revision="a3",
        )

    schema = raw["schema_version"]
    if schema is None:
        raise IdentityError("IDENTITY FAIL: explicit null schema_version rejected")

    if schema == SCHEMA_B1_SANDBOX:
        if set(raw.keys()) != {"schema_version", "modern_compat_revision", "pins"}:
            raise IdentityError("IDENTITY FAIL: b1-sandbox-v1 JSON has unexpected keys")
        rev = raw.get("modern_compat_revision")
        if rev != "b1":
            raise IdentityError(f"IDENTITY FAIL: unsupported modern_compat_revision {rev!r}")
        return _resolve_from_pins_dict(
            raw.get("pins"),
            schema_version=SCHEMA_B1_SANDBOX,
            modern_revision=rev,
        )

    if schema == SCHEMA_V2:
        if set(raw.keys()) != {"schema_version", "inventory", "modern_compat_revision", "artifacts"}:
            raise IdentityError("IDENTITY FAIL: test-inventory-v2 JSON has unexpected keys")
        inv_name = raw.get("inventory")
        modern_rev = raw.get("modern_compat_revision")
        entries = raw.get("artifacts")
        if not isinstance(inv_name, str) or inv_name not in INVENTORIES:
            raise IdentityError(f"IDENTITY FAIL: unknown inventory revision {inv_name!r}")
        if not isinstance(modern_rev, str) or modern_rev not in MODERN_REVISIONS:
            raise IdentityError(f"IDENTITY FAIL: unknown modern_compat_revision {modern_rev!r}")
        if not isinstance(entries, dict):
            raise IdentityError("IDENTITY FAIL: artifacts must be an object")
        expected_inv = INVENTORIES[inv_name]
        if modern_rev != expected_inv.modern_revision:
            raise IdentityError(
                f"IDENTITY FAIL: modern_compat_revision {modern_rev!r} does not match inventory {inv_name!r}"
            )
        parsed: dict[str, ArtifactSpec] = {}
        if set(entries.keys()) != set(EXPECTED_ROLES):
            missing = sorted(set(EXPECTED_ROLES) - set(entries.keys()))
            extra = sorted(set(entries.keys()) - set(EXPECTED_ROLES))
            raise IdentityError(f"IDENTITY FAIL: invalid role set missing={missing} extra={extra}")
        for role in EXPECTED_ROLES:
            item = entries[role]
            if not isinstance(item, dict) or set(item.keys()) != {"sha256", "version", "commit"}:
                raise IdentityError(f"IDENTITY FAIL: malformed artifact entry for role {role!r}")
            spec = ArtifactSpec(
                role=role,
                sha256=item["sha256"],
                version=item["version"],
                commit=item["commit"],
                revision=expected_inv.artifacts[role].revision,
            )
            parsed[role] = spec
        _validate_unique_non_retired(parsed)
        for role in EXPECTED_ROLES:
            exp = expected_inv.artifacts[role]
            got = parsed[role]
            if got.sha256 != exp.sha256:
                raise IdentityError(
                    f"IDENTITY FAIL: digest mismatch for role {role!r} in inventory {inv_name!r}"
                )
            if got.version != exp.version:
                raise IdentityError(
                    f"IDENTITY FAIL: version mismatch for role {role!r} in inventory {inv_name!r}"
                )
            if got.commit != exp.commit:
                raise IdentityError(
                    f"IDENTITY FAIL: commit mismatch for role {role!r} in inventory {inv_name!r}"
                )
        return expected_inv

    raise IdentityError(f"IDENTITY FAIL: unsupported inventory schema_version {schema!r}")


def _hash_regular_executable(path: Path) -> str:
    try:
        lstat = os.lstat(path)
    except OSError:
        raise IdentityError(f"IDENTITY FAIL: binary unavailable ({path.name})") from None
    if stat.S_ISLNK(lstat.st_mode):
        raise IdentityError(f"IDENTITY FAIL: symlink rejected ({path.name})")
    if not stat.S_ISREG(lstat.st_mode):
        raise IdentityError(f"IDENTITY FAIL: not a regular file ({path.name})")
    if (lstat.st_mode & 0o111) == 0:
        raise IdentityError(f"IDENTITY FAIL: non-executable file rejected ({path.name})")
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as handle:
            fst = os.fstat(fd)
            if not stat.S_ISREG(fst.st_mode) or (fst.st_mode & 0o111) == 0:
                raise IdentityError(f"IDENTITY FAIL: binary mode changed ({path.name})")
            if fst.st_size == 0:
                raise IdentityError(f"IDENTITY FAIL: empty binary rejected ({path.name})")
            return hashlib.file_digest(handle, "sha256").hexdigest()
    except OSError:
        raise IdentityError(f"IDENTITY FAIL: binary unreadable or symlink ({path.name})") from None


def verify_binary_pre_exec(
    path: Path,
    spec: ArtifactSpec,
    *,
    other_sha: str | None = None,
    inventory: TestInventory | None = None,
) -> str:
    if not isinstance(spec, ArtifactSpec) or not _is_hex64(spec.sha256):
        raise IdentityError("IDENTITY FAIL: invalid expected artifact spec")
    if spec.role not in EXPECTED_ROLES:
        raise IdentityError(f"IDENTITY FAIL: unknown role {spec.role!r}")
    if inventory is not None:
        inv_spec = inventory.artifacts.get(spec.role)
        if inv_spec is None or inv_spec.sha256 != spec.sha256:
            raise IdentityError(f"IDENTITY FAIL: role mismatch for {spec.role!r} in inventory {inventory.name!r}")
    if spec.sha256 in RETIRED_MODERN_DIGESTS:
        raise IdentityError(f"IDENTITY FAIL: retired modern-compat digest rejected ({spec.role})")
    if other_sha is not None and spec.sha256 == other_sha:
        raise IdentityError(f"IDENTITY FAIL: duplicate digest rejected ({spec.role})")
    actual = _hash_regular_executable(path)
    if actual in RETIRED_MODERN_DIGESTS:
        raise IdentityError(f"IDENTITY FAIL: retired modern-compat digest rejected ({spec.role})")
    if other_sha is not None and actual == other_sha:
        raise IdentityError(f"IDENTITY FAIL: duplicate digest rejected ({spec.role})")
    if actual != spec.sha256:
        raise IdentityError(
            f"IDENTITY FAIL: digest mismatch for role {spec.role!r} "
            f"(got={actual[:12]} expected={spec.sha256[:12]})"
        )
    return actual


def verify_version_output(output: str, spec: ArtifactSpec) -> None:
    match = VERSION_RE.match(output.strip())
    if not match:
        raise IdentityError(f"version or commit mismatch: malformed version output for role {spec.role!r}")
    got_version = match.group("version")
    got_commit = match.group("commit")
    if got_version != spec.version:
        raise IdentityError(
            f"version or commit mismatch: version mismatch for role {spec.role!r} "
            f"(got={got_version} expected={spec.version})"
        )
    if spec.commit.endswith("-compat") and not got_commit.endswith("-compat"):
        raise IdentityError(
            f"version or commit mismatch: missing -compat suffix for role {spec.role!r} "
            f"(got={got_commit} expected={spec.commit})"
        )
    if got_commit != spec.commit:
        raise IdentityError(
            f"version or commit mismatch: commit mismatch for role {spec.role!r} "
            f"(got={got_commit} expected={spec.commit})"
        )


def stage_artifact(
    path: Path,
    spec: ArtifactSpec,
    dest_dir: Path,
    command_runner: Callable[[list[str], Path], str],
    *,
    other_sha: str | None = None,
    inventory: TestInventory | None = None,
) -> ArtifactSpec:
    verify_binary_pre_exec(path, spec, other_sha=other_sha, inventory=inventory)
    dest = dest_dir / spec.role
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as src, dest.open("xb") as out:
            shutil.copyfileobj(src, out)
    except OSError:
        raise IdentityError(f"IDENTITY FAIL: failed staging regular file for role {spec.role!r}") from None
    dest.chmod(0o500)
    verify_binary_pre_exec(dest, spec, other_sha=other_sha, inventory=inventory)
    import tempfile
    with tempfile.TemporaryDirectory(dir=dest_dir) as probe_dir:
        output = command_runner([str(dest), "--version"], Path(probe_dir))
    verify_version_output(output, spec)
    return spec
