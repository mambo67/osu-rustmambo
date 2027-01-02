#!/usr/bin/env python3
"""Prepare an offline recovery bundle from an archived site policy directory.

Use only archived inputs. Refuse outputs inside the source directory or
existing output directories. Default bundles retain the archived rehearsal routes.
Use --release v0.4.16, v0.4.17, v0.4.18, v0.4.19, or v0.4.20 for a reviewed Linux pair. v0.4.21 requires reviewed pins. Modern remains disabled.
"""
import argparse
import hashlib
import os
import re
import runpy
from pathlib import Path
import shutil
import stat
import subprocess
import sys

import recovery_identity

HERE = Path(__file__).resolve().parent
EXPECTED_SOURCE = {
    "deploy-plan.sh": "84c5da3e3c42ddd78e0d83fd23615c8f83c2fda534c0adcb307cce4070d33601",
    "rollback-preflight.py": "56e674156643e0472cec3247a6c2fd13a620cedce6582cd492abb0d83c94177f",
    "recovery_schema.py": "6378033575a832e921fb45bbf5f05e44a5fc0fcf0ef448f737424d012c986354",
}
EXPECTED_REPO_SCHEMA = EXPECTED_SOURCE["recovery_schema.py"]
REVOKED_DIGESTS = (
    "7393d5f7e759f3b4248fde2da37014611a3072b0a1fac7857d52686e49ca3d6e",
    "346655fb3bfcc59cf96bfe5cf82d920bcfdee6d827c5a081a4ba2e75df886be5",
    "552f78f355c01dd67cc705d016833babf8e64c6bed0aa1da416b62266756ca40",
)

BASE_PINS = '''# Every change of direction stages the verified running build for recovery.
BASE_SHA=7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a
BASE_COMMIT=999bb4273670e97168f9fd924d65a6edd97f05b6
PREVIOUS_SHA=fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2
PREVIOUS_COMMIT=8b5b5b44634836565902c6146f0619012b340619
'''
ARCHIVED_PINS = '''CANDIDATE_SHA=""
CANDIDATE_COMMIT=41c61c3ba9c012376bf3896e23e1cbc2cee2d5b1
STABLE_SHA=""
STABLE_COMMIT=""
STABLE_REL=""
RELEASE_NAME=""
'''
RELEASE_PINS = '''CANDIDATE_SHA=2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9
CANDIDATE_COMMIT=7587336ae91587564c4ccf6a2a307afbd25daa4d
STABLE_SHA=be6e780f98b68c1ad84dfa3756e69449604bc8b505f3c73a2398fbcbb61aa2bb
STABLE_COMMIT=3a5186889397531c66db0e506ef34f2fa0310890
STABLE_REL="rollback/stable-3a51868"
RELEASE_NAME="v0.4.16"
'''
RELEASE_PINS_0417 = '''CANDIDATE_SHA=d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9
CANDIDATE_COMMIT=3377cf9c571cf00bb66179d60d7b0390e77c7d42
STABLE_SHA=2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9
STABLE_COMMIT=7587336ae91587564c4ccf6a2a307afbd25daa4d
STABLE_REL="rollback/stable-7587336"
RELEASE_NAME="v0.4.17"
'''
RELEASE_PINS_0418 = '''CANDIDATE_SHA=74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1
CANDIDATE_COMMIT=01e85a1b863873c30935ce7277ffd6ee89816312
STABLE_SHA=d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9
STABLE_COMMIT=3377cf9c571cf00bb66179d60d7b0390e77c7d42
STABLE_REL="rollback/stable-3377cf9"
RELEASE_NAME="v0.4.18"
'''
RELEASE_PINS_0419 = '''CANDIDATE_SHA=74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c
CANDIDATE_COMMIT=34ae3704d1d094c9df7f25bd4e6e83dfdc879c52
STABLE_SHA=74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1
STABLE_COMMIT=01e85a1b863873c30935ce7277ffd6ee89816312
STABLE_REL="rollback/stable-01e85a1"
RELEASE_NAME="v0.4.19"
'''
RELEASE_PINS_0420 = '''CANDIDATE_SHA=a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009
CANDIDATE_COMMIT=c951c472774633873d95a4acb2f0a14de6522510
STABLE_SHA=74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c
STABLE_COMMIT=34ae3704d1d094c9df7f25bd4e6e83dfdc879c52
STABLE_REL="rollback/stable-34ae370"
RELEASE_NAME="v0.4.20"
'''
# Populate only after reviewing the published Linux artifact and its immutable commit.
# No environment or command-line overrides are permitted.
RELEASE_0421_SHA = "b945facda6289c231003f593f69153bd550830c353e5e80026a95b6975502130"
RELEASE_0421_COMMIT = "14b3472a4490ddab129e87f65423619cadef8cb7"


def reviewed_421():
    digest, commit = RELEASE_0421_SHA, RELEASE_0421_COMMIT
    if not re.fullmatch("[0-9a-f]{64}", digest) or not re.fullmatch("[0-9a-f]{40}", commit):
        raise PrepareError("v0.4.21 requires reviewed SHA-256 and commit pins")
    policy = runpy.run_path(str(HERE / "rollback-preflight.py"))
    expected = policy["Target"]("v0.4.21", True, True, restricted_staff=True, replay_privacy=True)
    if policy["TARGETS"].get(digest) != expected or digest in policy["REVOKED"] or digest in policy["HISTORICAL"]:
        raise PrepareError("v0.4.21 artifact has not passed preflight review")
    if commit != recovery_identity.PINS["v0.4.21"].embedded:
        raise PrepareError("v0.4.21 requires the original embedded commit")
    return digest, commit


SELECT_ROUTE = '''
MODERN_SHA=""
MODERN_COMMIT=3584f82ce27c75a38d81ac0caab4c49b225124fd-compat

block() { echo "BLOCKED: $*" >&2; exit 2; }
select_route() {
  [[ "${ALLOW_FORWARD_MIGRATION:-0}" == 0 ]] || block "reversible migrations required"
  [[ -f "$LIVE_BIN" && ! -L "$LIVE_BIN" ]] || block "unsafe live binary"
  EXPECTED_OLD_SHA=$(sha256sum < "$LIVE_BIN")
  EXPECTED_OLD_SHA=${EXPECTED_OLD_SHA%% *}
  case "$EXPECTED_OLD_SHA" in
    "$BASE_SHA") EXPECTED_OLD_COMMIT=$BASE_COMMIT ;;
    "$PREVIOUS_SHA")
      [[ -z "$STABLE_SHA" ]] || block "unexpected source version"
      EXPECTED_OLD_COMMIT=$PREVIOUS_COMMIT ;;
    "$STABLE_SHA") EXPECTED_OLD_COMMIT=$STABLE_COMMIT ;;
    "$CANDIDATE_SHA") EXPECTED_OLD_COMMIT=$CANDIDATE_COMMIT ;;
    "$MODERN_SHA") EXPECTED_OLD_COMMIT=$MODERN_COMMIT ;;
    *) block "unknown live binary" ;;
  esac
  ROLLBACK_BIN=$LIVE_BIN
  EXPECTED_ROLLBACK_SHA=$EXPECTED_OLD_SHA
  EXPECTED_ROLLBACK_COMMIT=$EXPECTED_OLD_COMMIT
  if [[ -n "$STABLE_SHA" ]]; then
    STABLE_BIN="$APP_DIR/$STABLE_REL"
    [[ -f "$STABLE_BIN" && -x "$STABLE_BIN" && ! -L "$STABLE_BIN" ]] ||
      block "missing or unsafe ${STABLE_REL#rollback/}"
    local digest
    digest=$(sha256sum < "$STABLE_BIN")
    [[ "${digest%% *}" == "$STABLE_SHA" ]] || block "wrong ${STABLE_REL#rollback/} digest"
  fi
  case "$1" in
    deploy|check)
      [[ "$CANDIDATE_SHA" =~ ^[0-9a-f]{64}$ && "${EXPECTED_NEW_SHA:-}" == "$CANDIDATE_SHA" ]] ||
        block "missing or mismatched CANDIDATE_SHA"
      [[ "${EXPECTED_NEW_COMMIT:-}" == "$CANDIDATE_COMMIT" ]] || block "candidate commit" ;;
    rollback-modern|check-modern)
      [[ "$MODERN_SHA" =~ ^[0-9a-f]{64}$ ]] || block "missing MODERN_SHA"
      NEW_BIN="$APP_DIR/rollback/modern-compat-b1"
      EXPECTED_NEW_SHA=$MODERN_SHA
      EXPECTED_NEW_COMMIT=$MODERN_COMMIT ;;
    rollback|check-current)
      if [[ -n "$STABLE_SHA" ]]; then
        [[ "$EXPECTED_OLD_SHA" != "$STABLE_SHA" ]] || block "already installed"
        [[ "$EXPECTED_OLD_SHA" == "$CANDIDATE_SHA" ]] || block "rollback requires $RELEASE_NAME"
        NEW_BIN=$STABLE_BIN
        EXPECTED_NEW_SHA=$STABLE_SHA
        EXPECTED_NEW_COMMIT=$STABLE_COMMIT
      elif [[ "$EXPECTED_OLD_SHA" == "$BASE_SHA" ]]; then
        NEW_BIN="$APP_DIR/rollback/stable-8b5b5b4"
        EXPECTED_NEW_SHA=$PREVIOUS_SHA
        EXPECTED_NEW_COMMIT=$PREVIOUS_COMMIT
      else
        NEW_BIN="$APP_DIR/rollback/stable-999bb42"
        EXPECTED_NEW_SHA=$BASE_SHA
        EXPECTED_NEW_COMMIT=$BASE_COMMIT
      fi ;;
    *) block "unknown route" ;;
  esac
  [[ "$EXPECTED_OLD_SHA" != "$EXPECTED_NEW_SHA" ]] || block "already installed"
  [[ "${NEW_BIN:-}" == /* && -f "$NEW_BIN" && ! -L "$NEW_BIN" ]] || block "unsafe target"
}
'''


ROUTES = BASE_PINS + ARCHIVED_PINS + SELECT_ROUTE


def release_routes(release: str = "v0.4.16") -> str:
    if release == "v0.4.16":
        return BASE_PINS + RELEASE_PINS + SELECT_ROUTE
    if release == "v0.4.17":
        return BASE_PINS + RELEASE_PINS_0417 + SELECT_ROUTE
    if release == "v0.4.18":
        return BASE_PINS + RELEASE_PINS_0418 + SELECT_ROUTE
    if release == "v0.4.19":
        return BASE_PINS + RELEASE_PINS_0419 + SELECT_ROUTE
    if release == "v0.4.20":
        return BASE_PINS + RELEASE_PINS_0420 + SELECT_ROUTE
    if release == "v0.4.21":
        digest, commit = reviewed_421()
        return BASE_PINS + f"""CANDIDATE_SHA={digest}
CANDIDATE_COMMIT={commit}
STABLE_SHA=a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009
STABLE_COMMIT=c951c472774633873d95a4acb2f0a14de6522510
STABLE_REL="rollback/stable-c951c47"
RELEASE_NAME="v0.4.21"
""" + SELECT_ROUTE
    raise PrepareError("unsupported release")


CLEANUP = r'''# Once stopping begins, retain both the stage and an independent original
# until either the new release or the restored one passes all probes.
preserve=0
finish_switch() {
  local rc=$?
  if (( preserve )); then
    echo "RECOVERY REQUIRED: retained $work/emergency" >&2
    echo "Verify SHA256 and commit independently and repeat policy checks before recovery." >&2
    exit 1
  fi
  rm -rf -- "$work"
  exit "$rc"
}
trap finish_switch EXIT
'''

PROTECT = r'''preflight
mkdir -m 700 "$work/emergency"
install -m 500 "$work/fallback" "$work/emergency/original"
printf '%s\n' "$EXPECTED_ROLLBACK_COMMIT" > "$work/emergency/commit"
printf '%s  original\n' "$EXPECTED_ROLLBACK_SHA" > "$work/emergency/SHA256SUMS"
(cd "$work/emergency" && sha256sum -c SHA256SUMS)
preserve=1
stop_server
'''


class PrepareError(Exception):
    pass


def read_regular_file(path: Path) -> bytes:
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as handle:
            mode = os.fstat(fd).st_mode
            if not stat.S_ISREG(mode):
                raise PrepareError(f"not a regular file: {path.name}")
            return handle.read()
    except OSError as exc:
        raise PrepareError(f"unable to read {path.name}: {exc.strerror or exc}") from None


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def replace_once(text: str, target: str, replacement: str, label: str) -> str:
    count = text.count(target)
    if count != 1:
        raise PrepareError(f"expected exactly 1 {label} anchor, found {count}")
    return text.replace(target, replacement, 1)


def verify_route_identities(routes, release):
    # Offline preparation has no Git dependency. CI independently resolves the
    # source tags and checks these same pairs against the full checkout.
    roles = {"BASE": "v0.4.14", "PREVIOUS": "v0.4.13", "MODERN": "v0.4.5"}
    if release:
        roles["CANDIDATE"] = release
        roles["STABLE"] = {
            "v0.4.16": "v0.4.15", "v0.4.17": "v0.4.16", "v0.4.18": "v0.4.17",
            "v0.4.19": "v0.4.18", "v0.4.20": "v0.4.19", "v0.4.21": "v0.4.20",
        }[release]
    for role, tag in roles.items():
        pins = re.findall(rf"^{role}_COMMIT=(.*)$", routes, re.MULTILINE)
        suffix = "-compat" if role == "MODERN" else ""
        if pins != [recovery_identity.PINS[tag].embedded + suffix]:
            raise PrepareError(f"unexpected embedded commit for {role} ({tag})")


def transform_deploy_plan(raw: bytes, *, release=None) -> bytes:
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        raise PrepareError("deploy-plan.sh is not valid UTF-8") from None
    # The full input is pinned before transformation. Keep the site's service
    # manager and probes, but share one staged switch for all three directions.
    def section(start, end, replacement):
        nonlocal text
        if text.count(start) != 1 or text.count(end) != 1 or text.index(start) >= text.index(end):
            raise PrepareError(f"unexpected plan section: {start}")
        text = text[:text.index(start)] + replacement + text[text.index(end):]

    if release not in (None, "v0.4.16", "v0.4.17", "v0.4.18", "v0.4.19", "v0.4.20", "v0.4.21"):
        raise PrepareError("unsupported release")
    routes = release_routes(release) if release else ROUTES
    verify_route_identities(routes, release)
    section("# A failed forward deploy", '[[ "$APP_DIR" = /*', routes)
    if release:
        text = replace_once(text, '  review_target "$ROLLBACK_BIN"',
                            '  review_target "$STABLE_BIN"\n  review_target "$ROLLBACK_BIN"',
                            "review stable fallback")
    section("check_recovery() {", "preflight() {", "")
    section(" check) preflight;", " *) echo \"Usage:", """ check|check-current|check-modern)
   select_route "$cmd"
   preflight
   exit ;;
 deploy|rollback|rollback-modern) select_route "$cmd" ;;
""")
    section('if [[ "$cmd" != deploy ]];', 'stage "${NEW_BIN:', "")
    section('    if [ "${ALLOW_FORWARD_MIGRATION', '  )\n}\nreview_target()',
            '    env -i HOME="$scratch" TMPDIR="$scratch" timeout 60 "$ROLLBACK_BIN" --migrate-only\n')
    text = replace_once(text, '  guard_state="$(systemctl show',
                        '  guard_state=""\n'
                        '  if [ "$(readlink -f "$APP_DIR")" = "$(readlink -f "$PROD_APP_DIR")" ]; then\n'
                        '    guard_state="$(systemctl show', "standalone guard")
    text = replace_once(text, '  case "$guard_state" in', '  fi\n  case "$guard_state" in', "guard end")
    section("trap 'rm -r -- \"$work\"' EXIT", 'stage "$ROLLBACK_BIN"', CLEANUP)
    text = replace_once(text, 'preflight\nstop_server\n', PROTECT, "protect before stop")
    text = replace_once(text, '  echo "Deploy passed"', '  preserve=0\n  echo "Deploy passed"', "verified switch")
    text = replace_once(text, '  restore_binary\n  exit 1', '  restore_binary\n  preserve=0\n  exit 1',
                        "verified restore")
    for digest in REVOKED_DIGESTS:
        if digest in text:
            raise PrepareError(f"revoked digest remains in deploy-plan.sh: {digest}")
    if routes not in text or 'MODERN_SHA=""' not in text:
        raise PrepareError("transformed deploy-plan.sh missing reviewed routes")
    result = text.encode("utf-8")
    check = subprocess.run(
        ["bash", "-n"],
        input=result,
        capture_output=True,
        timeout=10,
    )
    if check.returncode != 0:
        detail = check.stderr.decode("utf-8", errors="replace").strip()
        raise PrepareError(f"transformed deploy-plan.sh failed bash -n: {detail}")
    return result


def write_bundle(source: Path, output: Path, *, release=None) -> None:
    if output.exists() or output.is_symlink():
        raise PrepareError("output directory already exists; refusing to overwrite")
    if source.is_symlink() or not source.is_dir():
        raise PrepareError("source must be an existing regular directory")

    if output.resolve().is_relative_to(source.resolve()):
        raise PrepareError("output must be outside the archived source")

    source_data = {}
    for name, expected_sha in EXPECTED_SOURCE.items():
        data = read_regular_file(source / name)
        actual_sha = sha256_hex(data)
        if actual_sha != expected_sha:
            raise PrepareError(
                f"unexpected override for {name}: got {actual_sha}, expected {expected_sha}"
            )
        source_data[name] = data

    repo_schema = read_regular_file(HERE / "recovery_schema.py")
    if sha256_hex(repo_schema) != EXPECTED_REPO_SCHEMA:
        raise PrepareError("repository recovery_schema.py differs from expected digest")
    repo_preflight = read_regular_file(HERE / "rollback-preflight.py")

    transformed_plan = transform_deploy_plan(source_data["deploy-plan.sh"], release=release)
    checksums = (
        f"{sha256_hex(transformed_plan)}  deploy-plan.sh\n"
        f"{sha256_hex(repo_preflight)}  scripts/rollback-preflight.py\n"
    ).encode("utf-8")

    output.mkdir(mode=0o700, exist_ok=False)
    try:
        scripts_dir = output / "scripts"
        scripts_dir.mkdir(mode=0o700, exist_ok=False)
        plan_path = output / "deploy-plan.sh"
        plan_path.write_bytes(transformed_plan)
        plan_path.chmod(0o700)
        preflight_path = scripts_dir / "rollback-preflight.py"
        preflight_path.write_bytes(repo_preflight)
        preflight_path.chmod(0o600)
        sums_path = output / "SHA256SUMS"
        sums_path.write_bytes(checksums)
        sums_path.chmod(0o600)
    except BaseException:
        shutil.rmtree(output, ignore_errors=True)
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="archived site policy directory")
    parser.add_argument("output", type=Path, help="new output bundle directory")
    parser.add_argument("--release", choices=("v0.4.16", "v0.4.17", "v0.4.18", "v0.4.19", "v0.4.20", "v0.4.21"), help="use the reviewed release and stable fallback")
    args = parser.parse_args()
    try:
        write_bundle(args.source, args.output, release=args.release)
    except PrepareError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    except OSError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
