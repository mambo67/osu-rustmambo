#!/usr/bin/env python3
"""Permanent regression tests for Round C.2.1 identity validation & inventory consistency.

Covers C21-R01..R20 (Baseline Role Verification & Pre-execution) and
C21-M01..M30 (Whole-set Inventory Consistency & Strict Legacy Helpers).
Runs offline in CI with zero flags (50/50 synthetic + mock runner); pass artifact
flags for additional real-binary verification in a private sandbox.
"""
import argparse
import ast
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import test_identity as identity  # noqa: E402

A2_SCRIPT = HERE / "test-round-a2.py"
C2_SCRIPT = HERE / "test-round-c2-identity.py"
INVENTORIES_DIR = HERE / "inventories"

# Verified 64-hex-char reference digests (test-only; never grant Production approval).
BASE_SHA = "7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a"
GH_SHA = "758764416727dd6c5fca4b714f3339d2580202f8664b1ee9cf100e3449b659ec"
V0413_SHA = "fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2"
CAND_C_SHA = "667bf76fb17c9dfcc74ca87c63c7e7c4d301804ad636b74b1e5681687460c537"
CAND_B11_SHA = "7e351f3e54e0f029bf2c2ebbfa9548a52c0cfae8744cc24f0797dc25ff240022"
CAND_B1_SHA = "091b7d7fc4624b0bbfbd55314b17667dfa9425470253340811355196262b46e1"
CAND_A3_SHA = "2d795719ddc2d625ebd885c75081c399e2fb6099757c29273e64f7ca9ce28eb6"
INST_B11_SHA = "f619b51c149d1a68ad9bdd4777afeb5b88bd3924a2b55793137164144e900504"
INST_B1_SHA = "4a0d64b8a9d31cd5db67d4a737178a1e4d6b5964c28ecc53b9147ce27367e859"
INST_A3_SHA = "60c227e2d6c6e92b1dd20ff8cbd5f5d442f29edc2af549a52ca59c7174fa29b1"
MOD_A3_SHA = "746a9c4499ffa15b5c4f90a96024f99f58c0e7e6e0c4bf9ce5d1b5d90ee026e4"
MOD_B1_SHA = "018f52447d8550373a43440f91d12d5796337feb13c6bb8f669e095037d74047"

V14_VER = "0.4.14"
V14_COMMIT = "999bb4273670e97168f9fd924d65a6edd97f05b6"
V13_VER = "0.4.13"
V13_COMMIT = "8b5b5b44634836565902c6146f0619012b340619"
CAND_C_COMMIT = "41c61c3ba9c012376bf3896e23e1cbc2cee2d5b1"
MOD_VER = "0.4.5"
MOD_COMMIT = "3584f82ce27c75a38d81ac0caab4c49b225124fd-compat"

ARGS = argparse.Namespace(
    bin_dir_c=None,
    bin_dir_b11=None,
    bin_dir_a3=None,
    fixtures_json=None,
    round_c_pins=None,
    baseline_0414=None,
    gh_0414=None,
    v0413=None,
    candidate_c=None,
    candidate_b11=None,
    candidate_b1=None,
    candidate_a3=None,
    instrumented_b11=None,
    instrumented_b1=None,
    instrumented_a3=None,
    modern_a3=None,
    modern_b1=None,
    retired_modern=None,
)


def sha256_file(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def make_fake_exec(path: Path, body: bytes = b"synthetic-binary") -> Path:
    path.write_bytes(body)
    path.chmod(0o700)
    return path


def make_sentinel(path: Path, marker: Path, output: str = f"osu!RustMambo {V14_VER} ({V14_COMMIT})") -> str:
    path.write_text(f"#!/bin/sh\ntouch '{marker}'\necho '{output}'\n", encoding="utf-8")
    path.chmod(0o700)
    return sha256_file(path)


def make_synthetic_fixtures(path: Path) -> Path:
    raw = base64.b64encode(b"synthetic-replay-bytes").decode("ascii")
    entry = {"raw": raw}
    path.write_text(
        json.dumps({"distinct": {"0": entry, "128": entry}, "shared": {"0": entry, "128": entry}}),
        encoding="utf-8",
    )
    return path


def load_a2_module() -> dict:
    return runpy.run_path(str(A2_SCRIPT))


def load_c2_module() -> dict:
    return runpy.run_path(str(C2_SCRIPT))


def snapshot_globals() -> dict:
    a2 = load_a2_module()
    return {
        "a2_pins": dict(a2["PINS"]),
        "a2_versions": dict(a2["VERSIONS"]),
        "a2_modern": dict(a2["REVIEWED_MODERN_COMPAT"]),
        "a2_retired": frozenset(a2["RETIRED_MODERN_COMPAT"]),
        "id_inv_keys": tuple(sorted(identity.INVENTORIES.keys())),
        "id_invs": {k: v.pins() for k, v in identity.INVENTORIES.items()},
        "id_mods": dict(identity.MODERN_REVISIONS),
    }


def make_b1_sandbox_doc(pins: dict, rev: str = "b1") -> dict:
    return {
        "schema_version": "b1-sandbox-v1",
        "modern_compat_revision": rev,
        "pins": dict(pins),
    }


def make_v2_doc(inv_name: str, modern_rev: str, artifacts: dict) -> dict:
    return {
        "schema_version": "test-inventory-v2",
        "inventory": inv_name,
        "modern_compat_revision": modern_rev,
        "artifacts": artifacts,
    }


def run_cli(script: Path, *cli_args: str, timeout: int = 60) -> subprocess.CompletedProcess:
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "PYTHONDONTWRITEBYTECODE": "1",
        "LC_ALL": "C",
    }
    return subprocess.run(
        [sys.executable, "-B", str(script), *cli_args],
        cwd=REPO,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


class TestRoleVerification(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory(prefix="c21-role-")
        self.addCleanup(td.cleanup)
        self.root = Path(td.name).resolve()

    def _assert_pre_exec_rejected(self, path: Path, spec: identity.ArtifactSpec, *, other_sha: str | None = None, inv=None):
        calls = []

        def mock_runner(cmd, tmp):
            calls.append((cmd, tmp))
            return f"osu!RustMambo {spec.version} ({spec.commit})"

        with self.assertRaises(identity.IdentityError):
            identity.stage_artifact(path, spec, self.root, mock_runner, other_sha=other_sha, inventory=inv)
        self.assertEqual(calls, [], f"command runner invoked despite identity failure for role={spec.role}")

    def test_C21_R01_correct_baseline_passes(self):
        inv = identity.get_inventory("round-c")
        spec = inv.artifacts["baseline-v0414"]
        self.assertEqual(spec.sha256, BASE_SHA)
        self.assertEqual(spec.version, V14_VER)
        self.assertEqual(spec.commit, V14_COMMIT)
        if ARGS.baseline_0414:
            staged = identity.stage_artifact(
                ARGS.baseline_0414,
                spec,
                self.root,
                lambda cmd, tmp: subprocess.run(
                    cmd, cwd=tmp, env={"HOME": str(tmp), "TMPDIR": str(tmp), "TOKIO_WORKER_THREADS": "1"},
                    stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=True,
                ).stdout.strip(),
                inventory=inv,
            )
            self.assertEqual(staged.sha256, BASE_SHA)

    def test_C21_R02_gh_release_as_baseline_rejected_without_exec(self):
        c2 = load_c2_module()
        fake = make_fake_exec(self.root / "gh_spoof", b"not-baseline-gh-release")
        target = ARGS.gh_0414 if ARGS.gh_0414 else fake
        calls = []

        def spy_run(*args, **kwargs):
            calls.append(args)
            return subprocess.CompletedProcess(args[0], 0, stdout=f"osu!RustMambo {V14_VER} ({V14_COMMIT})\n", stderr="")

        tc = c2["TestCandidateIdentity"]("test_C2_I04_baseline_commit_unchanged")
        tc.setUp()
        try:
            with mock.patch.dict(c2["TestCandidateIdentity"].test_C2_I04_baseline_commit_unchanged.__globals__,
                                 ARGS=argparse.Namespace(baseline_0414=target)), \
                 mock.patch.object(subprocess, "run", side_effect=spy_run):
                with self.assertRaises(identity.IdentityError):
                    tc.test_C2_I04_baseline_commit_unchanged()
        finally:
            tc.doCleanups()
        self.assertEqual(calls, [], "test_C2_I04 executed wrong-role binary before SHA256 verification")

    def test_C21_R03_baseline_as_gh_release_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        target = ARGS.baseline_0414 if ARGS.baseline_0414 else make_fake_exec(self.root / "base", b"base")
        self._assert_pre_exec_rejected(target, inv.artifacts["gh-v0414"], inv=inv)

    def test_C21_R04_candidate_as_baseline_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        target = ARGS.candidate_c if ARGS.candidate_c else make_fake_exec(self.root / "cand", b"cand")
        self._assert_pre_exec_rejected(target, inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R05_instrumented_as_baseline_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        target = ARGS.instrumented_b11 if ARGS.instrumented_b11 else make_fake_exec(self.root / "inst", b"inst")
        self._assert_pre_exec_rejected(target, inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R06_modern_as_baseline_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        target = ARGS.modern_b1 if ARGS.modern_b1 else make_fake_exec(self.root / "mod", b"mod")
        self._assert_pre_exec_rejected(target, inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R07_matching_version_commit_wrong_sha_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        marker = self.root / "ran"
        sentinel = self.root / "spoof.sh"
        make_sentinel(sentinel, marker, f"osu!RustMambo {V14_VER} ({V14_COMMIT})")
        self._assert_pre_exec_rejected(sentinel, inv.artifacts["baseline-v0414"], inv=inv)
        self.assertFalse(marker.exists())

    def test_C21_R08_modified_binary_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        copy = self.root / "modified"
        if ARGS.baseline_0414:
            shutil.copyfile(ARGS.baseline_0414, copy)
            with copy.open("ab") as handle:
                handle.write(b"X")
        else:
            copy.write_bytes(b"modified-bytes")
        copy.chmod(0o700)
        self._assert_pre_exec_rejected(copy, inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R09_symlink_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        target = ARGS.baseline_0414 if ARGS.baseline_0414 else make_fake_exec(self.root / "real", b"real")
        link = self.root / "link"
        link.symlink_to(target)
        self._assert_pre_exec_rejected(link, inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R10_non_executable_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        path = self.root / "noexec"
        if ARGS.baseline_0414:
            shutil.copyfile(ARGS.baseline_0414, path)
        else:
            path.write_bytes(b"data")
        path.chmod(0o600)
        self._assert_pre_exec_rejected(path, inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R11_missing_file_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        self._assert_pre_exec_rejected(self.root / "missing", inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R12_empty_file_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        empty = self.root / "empty"
        empty.write_bytes(b"")
        empty.chmod(0o700)
        with self.assertRaisesRegex(identity.IdentityError, "empty"):
            identity.verify_binary_pre_exec(empty, inv.artifacts["baseline-v0414"], inventory=inv)
        self._assert_pre_exec_rejected(empty, inv.artifacts["baseline-v0414"], inv=inv)

    def test_C21_R13_unknown_role_rejected_pre_exec(self):
        fake = make_fake_exec(self.root / "fake", b"fake")
        spec = identity.ArtifactSpec("unknown-role", sha256_file(fake), V14_VER, V14_COMMIT)
        self._assert_pre_exec_rejected(fake, spec)

    def test_C21_R14_duplicate_digest_rejected_pre_exec(self):
        inv = identity.get_inventory("round-c")
        spec = inv.artifacts["baseline-v0414"]
        target = ARGS.baseline_0414 if ARGS.baseline_0414 else make_fake_exec(self.root / "dup", b"dup")
        self._assert_pre_exec_rejected(target, spec, other_sha=spec.sha256, inv=inv)

    def test_C21_R15_wrong_version_rejected(self):
        spec = identity.get_inventory("round-c").artifacts["baseline-v0414"]
        with self.assertRaisesRegex(identity.IdentityError, "version mismatch"):
            identity.verify_version_output(f"osu!RustMambo 9.9.9 ({V14_COMMIT})", spec)

    def test_C21_R16_wrong_commit_rejected(self):
        spec = identity.get_inventory("round-c").artifacts["baseline-v0414"]
        with self.assertRaisesRegex(identity.IdentityError, "commit mismatch"):
            identity.verify_version_output(f"osu!RustMambo {V14_VER} ({CAND_C_COMMIT})", spec)

    def test_C21_R17_mismatch_never_calls_real_binary_or_subprocess(self):
        c2 = load_c2_module()
        marker = self.root / "ran"
        sentinel = self.root / "sentinel.sh"
        make_sentinel(sentinel, marker, f"osu!RustMambo {V14_VER} ({V14_COMMIT})")
        calls = []

        def spy_run(*args, **kwargs):
            calls.append(args)
            return subprocess.CompletedProcess(args[0], 0, stdout=f"osu!RustMambo {V14_VER} ({V14_COMMIT})\n", stderr="")

        tc = c2["TestCandidateIdentity"]("test_C2_I04_baseline_commit_unchanged")
        tc.setUp()
        try:
            with mock.patch.dict(c2["TestCandidateIdentity"].test_C2_I04_baseline_commit_unchanged.__globals__,
                                 ARGS=argparse.Namespace(baseline_0414=sentinel)), \
                 mock.patch.object(subprocess, "run", side_effect=spy_run):
                with self.assertRaises(identity.IdentityError):
                    tc.test_C2_I04_baseline_commit_unchanged()
        finally:
            tc.doCleanups()
        self.assertEqual(calls, [])
        self.assertFalse(marker.exists())

    def test_C21_R18_staged_copy_verified_before_execute(self):
        src = make_fake_exec(self.root / "src_bin", b"verified-content")
        spec = identity.ArtifactSpec("baseline-v0414", sha256_file(src), V14_VER, V14_COMMIT)
        observed = []

        def mock_runner(cmd, _tmp):
            observed.append((Path(cmd[0]), sha256_file(Path(cmd[0]))))
            return f"osu!RustMambo {V14_VER} ({V14_COMMIT})"

        identity.stage_artifact(src, spec, self.root, mock_runner)
        self.assertEqual(len(observed), 1)
        staged_path, staged_sha = observed[0]
        self.assertNotEqual(staged_path, src)
        self.assertEqual(staged_path, self.root / "baseline-v0414")
        self.assertEqual(staged_sha, spec.sha256)
        self.assertEqual(staged_path.stat().st_mode & 0o777, 0o500)

    def test_C21_R19_no_unverified_subprocess_call_in_c2_tests(self):
        tree = ast.parse(C2_SCRIPT.read_text(encoding="utf-8"), filename=str(C2_SCRIPT))
        bad_calls = []
        for node in ast.walk(tree):
            if isinstance(node, ast.ClassDef) and node.name == "TestCandidateIdentity":
                for method in node.body:
                    if isinstance(method, ast.FunctionDef) and method.name.startswith("test_C2_I0"):
                        if method.name == "test_C2_I04_baseline_commit_unchanged":
                            src_segment = ast.get_source_segment(C2_SCRIPT.read_text(encoding="utf-8"), method) or ""
                            if "stage_artifact" not in src_segment:
                                bad_calls.append(f"{method.name}: missing stage_artifact pre-exec verification")
                            for sub in ast.walk(method):
                                if isinstance(sub, ast.Call) and isinstance(sub.func, ast.Attribute) and sub.func.attr == "run":
                                    # subprocess.run is only permitted inside a callback passed to stage_artifact
                                    arg0 = sub.args[0] if sub.args else None
                                    if isinstance(arg0, ast.List) and arg0.elts:
                                        first = ast.unparse(arg0.elts[0])
                                        if "baseline_0414" in first:
                                            bad_calls.append(f"{method.name}: direct subprocess.run on ARGS.baseline_0414")
        self.assertEqual(bad_calls, [], f"unverified CLI binary call sites: {bad_calls}")

    def test_C21_R20_baseline_and_gh_release_distinguished_by_role(self):
        inv = identity.get_inventory("round-c")
        base_spec = inv.artifacts["baseline-v0414"]
        gh_spec = inv.artifacts["gh-v0414"]
        self.assertEqual(base_spec.version, gh_spec.version)
        self.assertEqual(base_spec.commit, gh_spec.commit)
        self.assertNotEqual(base_spec.sha256, gh_spec.sha256)
        if ARGS.baseline_0414 and ARGS.gh_0414:
            self.assertEqual(identity.verify_binary_pre_exec(ARGS.baseline_0414, base_spec, inventory=inv), BASE_SHA)
            self.assertEqual(identity.verify_binary_pre_exec(ARGS.gh_0414, gh_spec, inventory=inv), GH_SHA)
            self._assert_pre_exec_rejected(ARGS.gh_0414, base_spec, inv=inv)
            self._assert_pre_exec_rejected(ARGS.baseline_0414, gh_spec, inv=inv)


class TestInventoryConsistency(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory(prefix="c21-inv-")
        self.addCleanup(td.cleanup)
        self.root = Path(td.name).resolve()

    def _write_json(self, name: str, obj) -> Path:
        path = self.root / name
        path.write_text(json.dumps(obj), encoding="utf-8")
        return path

    def test_C21_M01_valid_historical_a3(self):
        inv_v2 = identity.load_inventory_file(INVENTORIES_DIR / "historical-a3.json")
        self.assertEqual(inv_v2.name, "historical-a3")
        flat = self._write_json("a3_flat.json", inv_v2.pins())
        inv_flat = identity.load_inventory_file(flat)
        self.assertEqual(inv_flat.name, "historical-a3")
        self.assertEqual(inv_flat.pins(), inv_v2.pins())

    def test_C21_M02_valid_round_b1(self):
        inv_v2 = identity.load_inventory_file(INVENTORIES_DIR / "round-b1.json")
        self.assertEqual(inv_v2.name, "round-b1")
        b1_doc = self._write_json("b1.json", make_b1_sandbox_doc(inv_v2.pins(), "b1"))
        inv_b1 = identity.load_inventory_file(b1_doc)
        self.assertEqual(inv_b1.name, "round-b1")
        self.assertEqual(inv_b1.pins(), inv_v2.pins())

    def test_C21_M03_valid_round_b11(self):
        inv_v2 = identity.load_inventory_file(INVENTORIES_DIR / "round-b11.json")
        self.assertEqual(inv_v2.name, "round-b11")
        b1_doc = self._write_json("b11.json", make_b1_sandbox_doc(inv_v2.pins(), "b1"))
        inv_b11 = identity.load_inventory_file(b1_doc)
        self.assertEqual(inv_b11.name, "round-b11")
        self.assertEqual(inv_b11.pins(), inv_v2.pins())

    def test_C21_M04_valid_round_c_and_shared_instrumented(self):
        inv_v2 = identity.load_inventory_file(INVENTORIES_DIR / "round-c.json")
        inv_b11 = identity.load_inventory_file(INVENTORIES_DIR / "round-b11.json")
        self.assertEqual(inv_v2.name, "round-c")
        self.assertEqual(inv_v2.artifacts["instrumented"].sha256, inv_b11.artifacts["instrumented"].sha256)
        self.assertEqual(inv_v2.artifacts["instrumented"].sha256, INST_B11_SHA)
        b1_doc = self._write_json("rc.json", make_b1_sandbox_doc(inv_v2.pins(), "b1"))
        inv_rc = identity.load_inventory_file(b1_doc)
        self.assertEqual(inv_rc.name, "round-c")
        if ARGS.round_c_pins:
            loaded = identity.load_inventory_file(ARGS.round_c_pins)
            self.assertEqual(loaded.name, "round-c")

    def test_C21_M05_mixed_round_c_cand_plus_b1_inst_rejected(self):
        pins = dict(identity.get_inventory("round-c").pins(), instrumented=INST_B1_SHA)
        p = self._write_json("m05.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M06_mixed_round_c_cand_plus_a3_inst_rejected(self):
        pins = dict(identity.get_inventory("round-c").pins(), instrumented=INST_A3_SHA)
        p = self._write_json("m06.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M07_mixed_b11_cand_plus_b1_inst_rejected(self):
        pins = dict(identity.get_inventory("round-b11").pins(), instrumented=INST_B1_SHA)
        p = self._write_json("m07.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M08_mixed_b1_cand_plus_round_c_inst_rejected(self):
        pins = dict(identity.get_inventory("round-b1").pins(), instrumented=INST_B11_SHA)
        p = self._write_json("m08.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M09_mixed_a3_cand_plus_modern_b1_rejected(self):
        pins = dict(identity.get_inventory("historical-a3").pins())
        pins["modern-compat"] = MOD_B1_SHA
        p = self._write_json("m09.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M10_modern_revision_mismatch_rejected(self):
        raw_c = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        raw_c["modern_compat_revision"] = "a3"
        p1 = self._write_json("m10a.json", raw_c)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p1)
        raw_a3 = json.loads((INVENTORIES_DIR / "historical-a3.json").read_text(encoding="utf-8"))
        raw_a3["modern_compat_revision"] = "b1"
        p2 = self._write_json("m10b.json", raw_a3)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p2)

    def test_C21_M11_legacy_flat_json_mixed_rejected(self):
        pins = dict(identity.get_inventory("historical-a3").pins(), candidate=CAND_C_SHA)
        p = self._write_json("m11.json", pins)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M12_b1_sandbox_v1_mixed_rejected(self):
        pins = dict(identity.get_inventory("round-b11").pins(), candidate=CAND_C_SHA, instrumented=INST_A3_SHA)
        p = self._write_json("m12.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M13_v2_mixed_rejected(self):
        raw = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        raw["artifacts"]["instrumented"]["sha256"] = INST_B1_SHA
        p = self._write_json("m13.json", raw)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M14_unknown_inventory_rejected(self):
        with self.assertRaises(identity.IdentityError):
            identity.get_inventory("round-unknown")
        raw = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        raw["inventory"] = "round-unknown"
        p = self._write_json("m14.json", raw)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M15_arbitrary_candidate_sha_rejected(self):
        pins = dict(identity.get_inventory("round-c").pins(), candidate="1" * 64)
        p = self._write_json("m15.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)
        a2 = load_a2_module()
        with self.assertRaises(a2["Failure"]):
            a2["load_pins"](p)

    def test_C21_M16_arbitrary_instrumented_sha_rejected(self):
        pins = dict(identity.get_inventory("round-c").pins(), instrumented="2" * 64)
        p = self._write_json("m16.json", make_b1_sandbox_doc(pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)
        a2 = load_a2_module()
        with self.assertRaises(a2["Failure"]):
            a2["load_pins"](p)

    def test_C21_M17_legacy_load_pins_rejects_arbitrary_digest(self):
        a2 = load_a2_module()
        flat = dict(identity.get_inventory("historical-a3").pins(), candidate="1" * 64)
        p_flat = self._write_json("m17_flat.json", flat)
        with self.assertRaises(a2["Failure"]):
            a2["load_pins"](p_flat)
        b1_arb = make_b1_sandbox_doc(
            dict(identity.get_inventory("round-b1").pins(), candidate="3" * 64), "b1"
        )
        p_b1 = self._write_json("m17_b1.json", b1_arb)
        with self.assertRaises(a2["Failure"]):
            a2["load_pins"](p_b1)

    def test_C21_M18_missing_and_extra_role_rejected(self):
        base_pins = identity.get_inventory("historical-a3").pins()
        missing = {k: v for k, v in base_pins.items() if k != "candidate"}
        extra = dict(base_pins, extra="a" * 64)
        for label, obj in (
            ("flat_missing", missing),
            ("flat_extra", extra),
            ("b1_missing", make_b1_sandbox_doc(missing, "b1")),
            ("b1_extra", make_b1_sandbox_doc(extra, "b1")),
        ):
            with self.subTest(case=label):
                p = self._write_json(f"{label}.json", obj)
                with self.assertRaises(identity.IdentityError):
                    identity.load_inventory_file(p)
        v2 = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        del v2["artifacts"]["v0413"]
        p_v2m = self._write_json("v2_missing.json", v2)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p_v2m)
        v2e = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        v2e["artifacts"]["bonus"] = {"sha256": "a" * 64, "version": "0.4.14", "commit": V14_COMMIT}
        p_v2e = self._write_json("v2_extra.json", v2e)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p_v2e)

    def test_C21_M19_duplicate_json_keys_rejected(self):
        raw_text = (INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8")
        dup_top = raw_text.replace(
            '"inventory": "round-c",',
            '"inventory": "round-c",\n  "inventory": "round-c",',
            1,
        )
        dup_art = raw_text.replace(
            f'"sha256": "{CAND_C_SHA}",',
            f'"sha256": "{CAND_C_SHA}",\n      "sha256": "{CAND_C_SHA}",',
            1,
        )
        dup_role = raw_text.replace(
            '"v0413": {',
            '"v0413": {"sha256": "' + V0413_SHA + '", "version": "0.4.13", "commit": "' + V13_COMMIT + '"},\n    "v0413": {',
            1,
        )
        dup_pins = (
            '{"schema_version":"b1-sandbox-v1","modern_compat_revision":"b1","pins":{'
            f'"baseline-v0414":"{BASE_SHA}","gh-v0414":"{GH_SHA}","v0413":"{V0413_SHA}",'
            f'"candidate":"{CAND_C_SHA}","candidate":"{CAND_C_SHA}",'
            f'"instrumented":"{INST_B11_SHA}","modern-compat":"{MOD_B1_SHA}"}}}}'
        )
        for label, txt in (("top", dup_top), ("field", dup_art), ("role", dup_role), ("pins", dup_pins)):
            with self.subTest(case=label):
                p = self.root / f"dup_{label}.json"
                p.write_text(txt, encoding="utf-8")
                with self.assertRaises(identity.IdentityError):
                    identity.load_inventory_file(p)

    def test_C21_M20_duplicate_sha_across_roles_rejected(self):
        raw = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        raw["artifacts"]["instrumented"]["sha256"] = CAND_C_SHA
        p = self._write_json("m20.json", raw)
        with self.assertRaisesRegex(identity.IdentityError, "duplicate"):
            identity.load_inventory_file(p)

    def test_C21_M21_invalid_sha256_format_rejected(self):
        base = identity.get_inventory("round-c").pins()
        for label, bad_val in (
            ("len63", "a" * 63),
            ("len65", "a" * 65),
            ("upper", "A" * 64),
            ("int", 12345),
            ("none", None),
        ):
            with self.subTest(case=label):
                p = self._write_json(f"m21_{label}.json", make_b1_sandbox_doc(dict(base, candidate=bad_val), "b1"))
                with self.assertRaises(identity.IdentityError):
                    identity.load_inventory_file(p)

    def test_C21_M22_malformed_json_rejected(self):
        for label, content in (("trunc", '{"a":'), ("bad", "not-json"), ("list", "[]")):
            with self.subTest(case=label):
                p = self.root / f"m22_{label}.json"
                p.write_text(content, encoding="utf-8")
                with self.assertRaises(identity.IdentityError):
                    identity.load_inventory_file(p)

    def test_C21_M23_invalid_version_and_commit_types_rejected(self):
        for label, field, val in (
            ("ver_int", "version", 414),
            ("ver_none", "version", None),
            ("ver_bool", "version", True),
            ("ver_empty", "version", ""),
            ("ver_ws", "version", " 0.4.14 "),
            ("commit_int", "commit", 123),
            ("commit_none", "commit", None),
            ("commit_empty", "commit", ""),
            ("commit_nonhex", "commit", "z" * 40),
            ("commit_zero", "commit", "0" * 40),
        ):
            with self.subTest(case=label):
                raw = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
                raw["artifacts"]["candidate"][field] = val
                p = self._write_json(f"m23_{label}.json", raw)
                with self.assertRaises(identity.IdentityError):
                    identity.load_inventory_file(p)

    def test_C21_M24_symlink_inventory_rejected(self):
        link = self.root / "sym_inv.json"
        link.symlink_to(INVENTORIES_DIR / "round-c.json")
        with self.assertRaisesRegex(identity.IdentityError, "symlink"):
            identity.load_inventory_file(link)

    def test_C21_M25_unknown_schema_version_rejected_no_fallback(self):
        raw = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        for label, sv in (("null", None), ("v1", "v1"), ("int", 2), ("v99", "test-inventory-v99")):
            with self.subTest(case=label):
                mutated = dict(raw, schema_version=sv)
                p = self._write_json(f"m25_{label}.json", mutated)
                with self.assertRaises(identity.IdentityError):
                    identity.load_inventory_file(p)

    def test_C21_M26_inventory_name_mismatch_rejected(self):
        raw = json.loads((INVENTORIES_DIR / "round-b11.json").read_text(encoding="utf-8"))
        raw["artifacts"]["candidate"] = {
            "sha256": CAND_C_SHA, "version": V14_VER, "commit": CAND_C_COMMIT,
        }
        p = self._write_json("m26.json", raw)
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)

    def test_C21_M27_cli_mixed_inventory_fails_before_stage(self):
        pins = dict(identity.get_inventory("round-c").pins(), instrumented=INST_B1_SHA)
        mixed_json = self._write_json("mixed_cli.json", make_b1_sandbox_doc(pins, "b1"))
        if ARGS.bin_dir_c and ARGS.fixtures_json:
            bin_dir = ARGS.bin_dir_c
            fx = ARGS.fixtures_json
        else:
            bin_dir = self.root / "bins"
            bin_dir.mkdir()
            for role in identity.EXPECTED_ROLES:
                make_fake_exec(bin_dir / role, f"bin-{role}".encode())
            fx = make_synthetic_fixtures(self.root / "fx.json")
        res = run_cli(
            A2_SCRIPT,
            "--pins-json", str(mixed_json),
            "--bin-dir", str(bin_dir),
            "--fixtures-json", str(fx),
            "--case", "M05",
        )
        self.assertNotEqual(res.returncode, 0, f"mixed CLI passed unexpectedly:\n{res.stdout}\n{res.stderr}")
        self.assertIn("IDENTITY FAIL", res.stdout + res.stderr)
        self.assertNotIn("artifact=", res.stdout, "staging started despite mixed inventory")

    def test_C21_M28_rejected_inventory_zero_binary_executions(self):
        bin_dir = self.root / "sentinels"
        bin_dir.mkdir()
        marker = self.root / "any_executed"
        for role in identity.EXPECTED_ROLES:
            make_sentinel(bin_dir / role, marker)
        fx = make_synthetic_fixtures(self.root / "fx28.json")
        mixed_pins = dict(identity.get_inventory("round-c").pins(), instrumented=INST_B1_SHA)
        mixed_json = self._write_json("mixed28.json", make_b1_sandbox_doc(mixed_pins, "b1"))
        arb_pins = dict(identity.get_inventory("round-c").pins(), candidate="1" * 64)
        arb_json = self._write_json("arb28.json", make_b1_sandbox_doc(arb_pins, "b1"))
        for cfg in (mixed_json, arb_json):
            res = run_cli(
                A2_SCRIPT,
                "--pins-json", str(cfg),
                "--bin-dir", str(bin_dir),
                "--fixtures-json", str(fx),
                "--case", "M05",
            )
            self.assertNotEqual(res.returncode, 0)
        self.assertFalse(marker.exists(), "sentinel executed under rejected inventory")

    def test_C21_M29_sequential_inventories_no_global_leakage(self):
        before = snapshot_globals()
        for name in ("historical-a3", "round-b1", "round-b11", "round-c", "historical-a3"):
            inv = identity.load_inventory_file(INVENTORIES_DIR / f"{name}.json")
            self.assertEqual(inv.name, name)
        mixed = self._write_json(
            "leak_mixed.json",
            make_b1_sandbox_doc(dict(identity.get_inventory("round-c").pins(), instrumented=INST_B1_SHA), "b1"),
        )
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(mixed)
        after = snapshot_globals()
        self.assertEqual(before, after)

    def test_C21_M30_reported_inventory_matches_exact_verified_set(self):
        for name in ("historical-a3", "round-b1", "round-b11", "round-c"):
            expected = identity.get_inventory(name)
            loaded = identity.load_inventory_file(INVENTORIES_DIR / f"{name}.json")
            self.assertEqual(loaded.name, name)
            self.assertEqual(loaded.pins(), expected.pins())
            self.assertEqual(loaded.modern_revision, expected.modern_revision)
        mixed_pins = dict(identity.get_inventory("round-c").pins(), instrumented=INST_B1_SHA)
        p = self._write_json("m30_mixed.json", make_b1_sandbox_doc(mixed_pins, "b1"))
        with self.assertRaises(identity.IdentityError):
            identity.load_inventory_file(p)


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    for opt in (
        "bin-dir-c",
        "bin-dir-b11",
        "bin-dir-a3",
        "fixtures-json",
        "round-c-pins",
        "baseline-0414",
        "gh-0414",
        "v0413",
        "candidate-c",
        "candidate-b11",
        "candidate-b1",
        "candidate-a3",
        "instrumented-b11",
        "instrumented-b1",
        "instrumented-a3",
        "modern-a3",
        "modern-b1",
        "retired-modern",
    ):
        parser.add_argument(f"--{opt}", type=Path)
    return parser.parse_args()


if __name__ == "__main__":
    ARGS = parse_args()
    unittest.main(argv=[sys.argv[0]], verbosity=2)
