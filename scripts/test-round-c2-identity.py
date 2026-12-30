#!/usr/bin/env python3
"""Permanent regression tests for Round C.2 test identity and CLI reproducibility.

Covers C2-I01..I20 (Candidate Identity / CLI) and C2-M01..M20 (Modern Identity).
Runs offline in CI with zero flags; pass artifact flags for full real-binary verification.
"""
import argparse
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

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
A2_SCRIPT = HERE / "test-round-a2.py"
PF_TEST_SCRIPT = HERE / "test-rollback-preflight.py"
PROD_GATE_SCRIPT = HERE / "rollback-preflight.py"
IDENTITY_PATH = HERE / "test_identity.py"
INVENTORIES_DIR = HERE / "inventories"

# Verified reference identities (test-only; never grant Production approval).
ROUND_C_CAND_SHA = "667bf76fb17c9dfcc74ca87c63c7e7c4d301804ad636b74b1e5681687460c537"
ROUND_C_CAND_VER = "0.4.14"
ROUND_C_CAND_COMMIT = "41c61c3ba9c012376bf3896e23e1cbc2cee2d5b1"

BASE_0414_SHA = "7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a"
BASE_0414_VER = "0.4.14"
BASE_0414_COMMIT = "999bb4273670e97168f9fd924d65a6edd97f05b6"

GH_0414_SHA = "758764416727dd6c5fca4b714f3339d2580202f8664b1ee9cf100e3449b659ec"
V0413_SHA = "fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2"
V0413_VER = "0.4.13"
V0413_COMMIT = "8b5b5b44634836565902c6146f0619012b340619"

INST_B11_SHA = "f619b51c149d1a68ad9bdd4777afeb5b88bd3924a2b55793137164144e900504"
INST_B11_COMMIT = "999bb4273670e97168f9fd924d65a6edd97f05b6"

MOD_A3_SHA = "746a9c4499ffa15b5c4f90a96024f99f58c0e7e6e0c4bf9ce5d1b5d90ee026e4"
MOD_B1_SHA = "018f52447d8550373a43440f91d12d5796337feb13c6bb8f669e095037d74047"
MOD_VER = "0.4.5"
MOD_COMMIT = "3584f82ce27c75a38d81ac0caab4c49b225124fd-compat"

RETIRED_MODERN_SHAS = (
    "7393d5f7e759f3b4248fde2da37014611a3072b0a1fac7857d52686e49ca3d6e",
    "346655fb3bfcc59cf96bfe5cf82d920bcfdee6d827c5a081a4ba2e75df886be5",
)

ARGS = argparse.Namespace(
    bin_dir_c=None,
    bin_dir_b11=None,
    bin_dir_a3=None,
    fixtures_json=None,
    round_c_pins=None,
    modern_a3=None,
    modern_b1=None,
    retired_modern=None,
    baseline_0414=None,
    historical_049=None,
)


def sha256_file(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def run_py(script: Path, *cli_args: str, timeout: int = 120) -> subprocess.CompletedProcess:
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


def load_identity_module():
    if not IDENTITY_PATH.is_file():
        return None
    if str(HERE) not in sys.path:
        sys.path.insert(0, str(HERE))
    import importlib
    return importlib.import_module("test_identity")


def make_sentinel(path: Path, marker: Path, output: str = "osu!RustMambo 0.4.14 (fake)") -> str:
    path.write_text(
        f"#!/bin/sh\ntouch '{marker}'\necho '{output}'\n",
        encoding="utf-8",
    )
    path.chmod(0o700)
    return sha256_file(path)


def snapshot_a2_globals() -> dict:
    a2 = runpy.run_path(str(A2_SCRIPT))
    return {
        "pins": dict(a2["PINS"]),
        "versions": dict(a2["VERSIONS"]),
        "modern": dict(a2.get("REVIEWED_MODERN_COMPAT", {})),
        "retired": frozenset(a2.get("RETIRED_MODERN_COMPAT", ())),
    }


def load_prod_gate() -> dict:
    return runpy.run_path(str(PROD_GATE_SCRIPT))


class TestCandidateIdentity(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory(prefix="c2-cand-")
        self.addCleanup(td.cleanup)
        self.root = Path(td.name).resolve()

    def require_identity(self):
        mod = load_identity_module()
        if mod is None:
            self.fail("[MISSING_API] scripts/test_identity.py does not exist yet")
        return mod

    def test_C2_I01_doc_cli_and_inrepo_round_c_inventory(self):
        inv_path = INVENTORIES_DIR / "round-c.json"
        self.assertTrue(
            inv_path.is_file(),
            "[MISSING_API] scripts/inventories/round-c.json missing",
        )
        raw_text = inv_path.read_text(encoding="utf-8")
        for forbidden in ("/home/", "/tmp/", "mambo67", "vps-"):
            self.assertNotIn(forbidden, raw_text, f"VPS-specific token leaked into round-c.json: {forbidden}")
        if ARGS.bin_dir_c and ARGS.fixtures_json:
            res = run_py(
                A2_SCRIPT,
                "--inventory", "round-c",
                "--bin-dir", str(ARGS.bin_dir_c),
                "--fixtures-json", str(ARGS.fixtures_json),
                "--case", "M05",
            )
            self.assertEqual(
                res.returncode, 0,
                f"[BEHAVIORAL] CLI --inventory round-c failed rc={res.returncode}\n{res.stdout}\n{res.stderr}",
            )
            self.assertIn(ROUND_C_CAND_COMMIT, res.stdout)
            self.assertIn("inventory=round-c", res.stdout)

    def test_C2_I02_cli_with_round_c_pins_json(self):
        if not (ARGS.round_c_pins and ARGS.bin_dir_c and ARGS.fixtures_json):
            self.skipTest("requires --round-c-pins, --bin-dir-c, --fixtures-json")
        res = run_py(
            A2_SCRIPT,
            "--pins-json", str(ARGS.round_c_pins),
            "--bin-dir", str(ARGS.bin_dir_c),
            "--fixtures-json", str(ARGS.fixtures_json),
            "--case", "M05",
        )
        self.assertEqual(
            res.returncode, 0,
            f"[BEHAVIORAL] CLI --pins-json failed rc={res.returncode}\n{res.stdout}\n{res.stderr}",
        )
        self.assertIn(ROUND_C_CAND_COMMIT, res.stdout)

    def test_C2_I03_round_c_candidate_commit_verified(self):
        mod = self.require_identity()
        inv = mod.get_inventory("round-c")
        spec = inv.artifacts["candidate"]
        self.assertEqual(spec.sha256, ROUND_C_CAND_SHA)
        self.assertEqual(spec.version, ROUND_C_CAND_VER)
        self.assertEqual(spec.commit, ROUND_C_CAND_COMMIT)
        if ARGS.bin_dir_c:
            staged = mod.stage_artifact(
                ARGS.bin_dir_c / "candidate",
                spec,
                self.root,
                lambda cmd, tmp: subprocess.run(
                    cmd, cwd=tmp, env={"HOME": str(tmp), "TMPDIR": str(tmp), "TOKIO_WORKER_THREADS": "1"},
                    stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=True,
                ).stdout.strip(),
                inventory=inv,
            )
            self.assertEqual(staged.commit, ROUND_C_CAND_COMMIT)

    def test_C2_I04_baseline_commit_unchanged(self):
        mod = self.require_identity()
        for name in ("historical-a3", "round-b1", "round-b11", "round-c"):
            with self.subTest(inventory=name):
                spec = mod.get_inventory(name).artifacts["baseline-v0414"]
                self.assertEqual(spec.sha256, BASE_0414_SHA)
                self.assertEqual(spec.version, BASE_0414_VER)
                self.assertEqual(spec.commit, BASE_0414_COMMIT)
        if ARGS.baseline_0414:
            inv = mod.get_inventory("round-c")
            staged = mod.stage_artifact(
                ARGS.baseline_0414,
                inv.artifacts["baseline-v0414"],
                self.root,
                lambda cmd, tmp: subprocess.run(
                    cmd, cwd=tmp, env={"HOME": str(tmp), "TMPDIR": str(tmp), "TOKIO_WORKER_THREADS": "1"},
                    stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=True,
                ).stdout.strip(),
                inventory=inv,
            )
            self.assertEqual(staged.sha256, BASE_0414_SHA)

    def test_C2_I05_instrumented_b11_commit_unchanged(self):
        mod = self.require_identity()
        for name in ("round-b11", "round-c"):
            with self.subTest(inventory=name):
                spec = mod.get_inventory(name).artifacts["instrumented"]
                self.assertEqual(spec.sha256, INST_B11_SHA)
                self.assertEqual(spec.version, BASE_0414_VER)
                self.assertEqual(spec.commit, INST_B11_COMMIT)
        if ARGS.bin_dir_c:
            inv = mod.get_inventory("round-c")
            mod.stage_artifact(
                ARGS.bin_dir_c / "instrumented",
                inv.artifacts["instrumented"],
                self.root,
                lambda cmd, tmp: subprocess.run(
                    cmd, cwd=tmp, env={"HOME": str(tmp), "TMPDIR": str(tmp), "TOKIO_WORKER_THREADS": "1"},
                    stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=True,
                ).stdout.strip(),
                inventory=inv,
            )

    def test_C2_I06_same_version_candidate_vs_baseline_distinguished(self):
        mod = self.require_identity()
        inv = mod.get_inventory("round-c")
        cand = inv.artifacts["candidate"]
        base = inv.artifacts["baseline-v0414"]
        self.assertEqual(cand.version, base.version)
        self.assertNotEqual(cand.sha256, base.sha256)
        self.assertNotEqual(cand.commit, base.commit)
        if ARGS.bin_dir_c and ARGS.baseline_0414:
            runner = lambda cmd, tmp: subprocess.run(
                cmd, cwd=tmp, env={"HOME": str(tmp), "TMPDIR": str(tmp), "TOKIO_WORKER_THREADS": "1"},
                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20, check=True,
            ).stdout.strip()
            mod.stage_artifact(ARGS.bin_dir_c / "candidate", cand, self.root, runner, other_sha=base.sha256, inventory=inv)
            mod.stage_artifact(ARGS.baseline_0414, base, self.root, runner, other_sha=cand.sha256, inventory=inv)

    def test_C2_I07_swap_candidate_with_baseline_rejected(self):
        mod = self.require_identity()
        inv = mod.get_inventory("round-c")
        if ARGS.bin_dir_c:
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(ARGS.bin_dir_c / "baseline-v0414", inv.artifacts["candidate"], inventory=inv)
        else:
            fake = self.root / "fake_base"
            fake.write_bytes(b"baseline")
            fake.chmod(0o700)
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(fake, inv.artifacts["candidate"], inventory=inv)

    def test_C2_I08_swap_candidate_with_instrumented_rejected(self):
        mod = self.require_identity()
        inv = mod.get_inventory("round-c")
        if ARGS.bin_dir_c:
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(ARGS.bin_dir_c / "instrumented", inv.artifacts["candidate"], inventory=inv)
        else:
            fake = self.root / "fake_inst"
            fake.write_bytes(b"instrumented")
            fake.chmod(0o700)
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(fake, inv.artifacts["candidate"], inventory=inv)

    def test_C2_I09_swap_candidate_with_modern_rejected(self):
        mod = self.require_identity()
        inv = mod.get_inventory("round-c")
        if ARGS.modern_b1:
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(ARGS.modern_b1, inv.artifacts["candidate"], inventory=inv)
        else:
            fake = self.root / "fake_mod"
            fake.write_bytes(b"modern")
            fake.chmod(0o700)
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(fake, inv.artifacts["candidate"], inventory=inv)

    def test_C2_I10_wrong_candidate_sha_never_executes(self):
        mod = self.require_identity()
        inv = mod.get_inventory("round-c")
        marker = self.root / "executed"
        sentinel = self.root / "sentinel.sh"
        make_sentinel(sentinel, marker, f"osu!RustMambo {ROUND_C_CAND_VER} ({ROUND_C_CAND_COMMIT})")
        with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL.*digest"):
            mod.stage_artifact(sentinel, inv.artifacts["candidate"], self.root, lambda *_: self.fail("executed!"), inventory=inv)
        self.assertFalse(marker.exists(), "sentinel executed despite SHA256 mismatch")

    def test_C2_I11_wrong_candidate_commit_rejected(self):
        mod = self.require_identity()
        spec = mod.get_inventory("round-c").artifacts["candidate"]
        with self.assertRaisesRegex(mod.IdentityError, "commit mismatch"):
            mod.verify_version_output(f"osu!RustMambo {ROUND_C_CAND_VER} ({BASE_0414_COMMIT})", spec)

    def test_C2_I12_wrong_candidate_version_rejected(self):
        mod = self.require_identity()
        spec = mod.get_inventory("round-c").artifacts["candidate"]
        with self.assertRaisesRegex(mod.IdentityError, "version mismatch"):
            mod.verify_version_output(f"osu!RustMambo 9.9.9 ({ROUND_C_CAND_COMMIT})", spec)

    def test_C2_I13_missing_role_rejected(self):
        mod = self.require_identity()
        inv = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        del inv["artifacts"]["candidate"]
        p = self.root / "missing.json"
        p.write_text(json.dumps(inv), encoding="utf-8")
        with self.assertRaises(mod.IdentityError):
            mod.load_inventory_file(p)

    def test_C2_I14_unexpected_role_rejected(self):
        mod = self.require_identity()
        inv = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        inv["artifacts"]["extra-role"] = {
            "sha256": "a" * 64, "version": "0.4.14", "commit": "a" * 40,
        }
        p = self.root / "extra.json"
        p.write_text(json.dumps(inv), encoding="utf-8")
        with self.assertRaises(mod.IdentityError):
            mod.load_inventory_file(p)

    def test_C2_I15_duplicate_digest_rejected(self):
        mod = self.require_identity()
        inv = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        inv["artifacts"]["instrumented"]["sha256"] = inv["artifacts"]["candidate"]["sha256"]
        p = self.root / "dup.json"
        p.write_text(json.dumps(inv), encoding="utf-8")
        with self.assertRaises(mod.IdentityError):
            mod.load_inventory_file(p)

    def test_C2_I16_invalid_inventory_schema_rejected(self):
        mod = self.require_identity()
        base = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        for label, mutated in (
            ("bad_schema", dict(base, schema_version="test-inventory-v99")),
            ("extra_top", dict(base, extra="nope")),
            ("bad_artifact_entry", dict(base, artifacts=dict(base["artifacts"], candidate="not-an-object"))),
            ("bad_hex", dict(base, artifacts=dict(base["artifacts"], candidate=dict(base["artifacts"]["candidate"], sha256="Z" * 64)))),
        ):
            with self.subTest(case=label):
                p = self.root / f"{label}.json"
                p.write_text(json.dumps(mutated), encoding="utf-8")
                with self.assertRaises(mod.IdentityError):
                    mod.load_inventory_file(p)

    def test_C2_I17_unknown_inventory_revision_rejected(self):
        mod = self.require_identity()
        with self.assertRaises(mod.IdentityError):
            mod.get_inventory("round-z")
        res = run_py(A2_SCRIPT, "--inventory", "round-z", "--controls-only")
        self.assertNotEqual(res.returncode, 0)

    def test_C2_I18_caller_arbitrary_identity_rejected(self):
        mod = self.require_identity()
        marker = self.root / "arb_ran"
        sentinel = self.root / "arb.sh"
        arb_sha = make_sentinel(sentinel, marker, "osu!RustMambo 9.9.9 (" + "b" * 40 + ")")
        base = json.loads((INVENTORIES_DIR / "round-c.json").read_text(encoding="utf-8"))
        base["artifacts"]["candidate"] = {
            "sha256": arb_sha, "version": "9.9.9", "commit": "b" * 40,
        }
        p = self.root / "arb_v2.json"
        p.write_text(json.dumps(base), encoding="utf-8")
        with self.assertRaises(mod.IdentityError):
            mod.load_inventory_file(p)
        b1_arb = {
            "schema_version": "b1-sandbox-v1",
            "modern_compat_revision": "b1",
            "pins": {
                "baseline-v0414": BASE_0414_SHA,
                "gh-v0414": GH_0414_SHA,
                "v0413": V0413_SHA,
                "candidate": arb_sha,
                "instrumented": INST_B11_SHA,
                "modern-compat": MOD_B1_SHA,
            },
        }
        p2 = self.root / "arb_b1.json"
        p2.write_text(json.dumps(b1_arb), encoding="utf-8")
        with self.assertRaises(mod.IdentityError):
            mod.load_inventory_file(p2)
        a2_mod = runpy.run_path(str(A2_SCRIPT))
        with self.assertRaises(a2_mod["Failure"]):
            a2_mod["load_pins"](p2)
        if ARGS.bin_dir_c and ARGS.fixtures_json:
            res = run_py(
                A2_SCRIPT,
                "--pins-json", str(p2),
                "--bin-dir", str(ARGS.bin_dir_c),
                "--fixtures-json", str(ARGS.fixtures_json),
                "--case", "M05",
            )
            self.assertNotEqual(res.returncode, 0)
        self.assertFalse(marker.exists(), "arbitrary caller binary executed!")

    def test_C2_I19_historical_inventories_remain_valid(self):
        mod = self.require_identity()
        for name in ("historical-a3", "round-b1", "round-b11"):
            with self.subTest(inventory=name):
                inv = mod.get_inventory(name)
                self.assertEqual(inv.artifacts["baseline-v0414"].commit, BASE_0414_COMMIT)
                self.assertEqual(inv.artifacts["v0413"].commit, V0413_COMMIT)
                loaded = mod.load_inventory_file(INVENTORIES_DIR / f"{name}.json")
                self.assertEqual(loaded, inv)
        if ARGS.bin_dir_b11 and ARGS.fixtures_json:
            res = run_py(
                A2_SCRIPT,
                "--inventory", "round-b11",
                "--bin-dir", str(ARGS.bin_dir_b11),
                "--fixtures-json", str(ARGS.fixtures_json),
                "--case", "M05",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        if ARGS.bin_dir_a3 and ARGS.fixtures_json:
            res = run_py(
                A2_SCRIPT,
                "--inventory", "historical-a3",
                "--bin-dir", str(ARGS.bin_dir_a3),
                "--fixtures-json", str(ARGS.fixtures_json),
                "--case", "M05",
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_C2_I20_direct_cli_no_external_wrapper_no_global_mutation(self):
        if not (ARGS.bin_dir_c and ARGS.fixtures_json):
            self.skipTest("requires --bin-dir-c and --fixtures-json")
        before = snapshot_a2_globals()
        res = run_py(
            A2_SCRIPT,
            "--pins-json", str(INVENTORIES_DIR / "round-c.json"),
            "--bin-dir", str(ARGS.bin_dir_c),
            "--fixtures-json", str(ARGS.fixtures_json),
            "--case", "M05",
            "--case", "M18",
        )
        after = snapshot_a2_globals()
        self.assertEqual(before, after, "test-round-a2 global identity mutated")
        self.assertEqual(
            res.returncode, 0,
            f"[BEHAVIORAL] direct CLI with in-repo round-c.json failed rc={res.returncode}\n{res.stdout}\n{res.stderr}",
        )
        self.assertIn("cases=2 unexpected=[] privacy_blocked=[]", res.stdout)


class TestModernIdentity(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory(prefix="c2-mod-")
        self.addCleanup(td.cleanup)
        self.root = Path(td.name).resolve()

    def require_identity(self):
        mod = load_identity_module()
        if mod is None:
            self.fail("[MISSING_API] scripts/test_identity.py does not exist yet")
        return mod

    def _run_preflight_modern(self, artifact: Path, revision: str) -> subprocess.CompletedProcess:
        cmd = [
            "--sandbox-modern", str(artifact),
            "--modern-revision", revision,
        ]
        if ARGS.baseline_0414 and ARGS.historical_049:
            cmd += ["--candidate", str(ARGS.baseline_0414), "--fallback", str(ARGS.historical_049)]
        if ARGS.retired_modern:
            cmd += ["--retired-modern", str(ARGS.retired_modern)]
        return run_py(PF_TEST_SCRIPT, *cmd)

    def test_C2_M01_modern_a3_migration_0009(self):
        if not ARGS.modern_a3:
            self.skipTest("requires --modern-a3")
        res = self._run_preflight_modern(ARGS.modern_a3, "a3")
        self.assertEqual(res.returncode, 0, f"[BEHAVIORAL] modern a3 0009 failed\n{res.stdout}\n{res.stderr}")
        self.assertIn(MOD_A3_SHA, res.stdout + res.stderr)

    def test_C2_M02_modern_a3_migration_0010(self):
        if not ARGS.modern_a3:
            self.skipTest("requires --modern-a3")
        res = self._run_preflight_modern(ARGS.modern_a3, "a3")
        self.assertEqual(res.returncode, 0, f"[BEHAVIORAL] modern a3 0010 failed\n{res.stdout}\n{res.stderr}")
        self.assertIn("OK", res.stderr)

    def test_C2_M03_modern_b1_migration_0009(self):
        if not ARGS.modern_b1:
            self.skipTest("requires --modern-b1")
        res = self._run_preflight_modern(ARGS.modern_b1, "b1")
        self.assertEqual(
            res.returncode, 0,
            f"[BEHAVIORAL] modern b1 0009 failed rc={res.returncode}\n{res.stdout}\n{res.stderr}",
        )
        self.assertIn(MOD_B1_SHA, res.stdout + res.stderr)

    def test_C2_M04_modern_b1_migration_0010(self):
        if not ARGS.modern_b1:
            self.skipTest("requires --modern-b1")
        res = self._run_preflight_modern(ARGS.modern_b1, "b1")
        self.assertEqual(
            res.returncode, 0,
            f"[BEHAVIORAL] modern b1 0010 failed rc={res.returncode}\n{res.stdout}\n{res.stderr}",
        )
        self.assertIn("OK", res.stderr)

    def test_C2_M05_swap_a3_to_b1_rejected(self):
        mod = self.require_identity()
        spec_a3 = mod.resolve_modern_spec("a3")
        if ARGS.modern_b1:
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(ARGS.modern_b1, spec_a3)
            res = self._run_preflight_modern(ARGS.modern_b1, "a3")
            self.assertNotEqual(res.returncode, 0, "b1 accepted under --modern-revision a3")
        else:
            fake = self.root / "not_a3"
            fake.write_bytes(b"b1-bytes")
            fake.chmod(0o700)
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(fake, spec_a3)

    def test_C2_M06_swap_b1_to_a3_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        if ARGS.modern_a3:
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(ARGS.modern_a3, spec_b1)
            res = self._run_preflight_modern(ARGS.modern_a3, "b1")
            self.assertNotEqual(res.returncode, 0, "a3 accepted under --modern-revision b1")
        else:
            fake = self.root / "not_b1"
            fake.write_bytes(b"a3-bytes")
            fake.chmod(0o700)
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(fake, spec_b1)

    def test_C2_M07_wrong_modern_sha_never_executes(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        marker = self.root / "mod_ran"
        sentinel = self.root / "mod.sh"
        make_sentinel(sentinel, marker, f"osu!RustMambo {MOD_VER} ({MOD_COMMIT})")
        with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL.*digest"):
            mod.stage_artifact(sentinel, spec_b1, self.root, lambda *_: self.fail("executed!"))
        self.assertFalse(marker.exists(), "modern sentinel executed despite SHA mismatch")

    def test_C2_M08_wrong_modern_commit_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        with self.assertRaisesRegex(mod.IdentityError, "commit mismatch"):
            mod.verify_version_output(f"osu!RustMambo {MOD_VER} ({'0' * 40}-compat)", spec_b1)

    def test_C2_M09_wrong_modern_version_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        with self.assertRaisesRegex(mod.IdentityError, "version mismatch"):
            mod.verify_version_output(f"osu!RustMambo 0.4.6 ({MOD_COMMIT})", spec_b1)

    def test_C2_M10_modern_missing_compat_suffix_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        bare_commit = MOD_COMMIT.removesuffix("-compat")
        with self.assertRaisesRegex(mod.IdentityError, "-compat"):
            mod.verify_version_output(f"osu!RustMambo {MOD_VER} ({bare_commit})", spec_b1)

    def test_C2_M11_unknown_modern_revision_rejected(self):
        mod = self.require_identity()
        with self.assertRaises(mod.IdentityError):
            mod.resolve_modern_spec("x9")
        res = run_py(PF_TEST_SCRIPT, "--modern-revision", "x9")
        self.assertNotEqual(res.returncode, 0)

    def test_C2_M12_both_retired_modern_digests_rejected(self):
        mod = self.require_identity()
        gate = load_prod_gate()
        for retired in RETIRED_MODERN_SHAS:
            with self.subTest(digest=retired):
                self.assertIn(retired, mod.RETIRED_MODERN_DIGESTS)
                self.assertIn(retired, gate["REVOKED"])
                self.assertNotIn(retired, gate["TARGETS"])
        if ARGS.retired_modern:
            spec_b1 = mod.resolve_modern_spec("b1")
            with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
                mod.verify_binary_pre_exec(ARGS.retired_modern, spec_b1)
            res = self._run_preflight_modern(ARGS.retired_modern, "b1")
            self.assertNotEqual(res.returncode, 0)

    def test_C2_M13_modified_modern_binary_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        src = ARGS.modern_b1
        copy = self.root / "modified"
        if src:
            shutil.copyfile(src, copy)
            with copy.open("ab") as handle:
                handle.write(b"X")
        else:
            copy.write_bytes(b"modified")
        copy.chmod(0o700)
        with self.assertRaisesRegex(mod.IdentityError, "IDENTITY FAIL"):
            mod.verify_binary_pre_exec(copy, spec_b1)

    def test_C2_M14_symlink_modern_binary_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        target = self.root / "target.sh"
        marker = self.root / "sym_ran"
        make_sentinel(target, marker, f"osu!RustMambo {MOD_VER} ({MOD_COMMIT})")
        link = self.root / "sym"
        link.symlink_to(ARGS.modern_b1 if ARGS.modern_b1 else target)
        with self.assertRaisesRegex(mod.IdentityError, "symlink"):
            mod.verify_binary_pre_exec(link, spec_b1)
        self.assertFalse(marker.exists())

    def test_C2_M15_non_executable_modern_binary_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        path = self.root / "noexec"
        if ARGS.modern_b1:
            shutil.copyfile(ARGS.modern_b1, path)
        else:
            path.write_bytes(b"modern")
        path.chmod(0o600)
        with self.assertRaisesRegex(mod.IdentityError, "non-executable"):
            mod.verify_binary_pre_exec(path, spec_b1)

    def test_C2_M16_candidate_and_modern_same_digest_rejected(self):
        mod = self.require_identity()
        spec_b1 = mod.resolve_modern_spec("b1")
        target = ARGS.modern_b1
        if not target:
            target = self.root / "same"
            target.write_bytes(b"same")
            target.chmod(0o700)
        with self.assertRaisesRegex(mod.IdentityError, "duplicate"):
            mod.verify_binary_pre_exec(target, spec_b1, other_sha=spec_b1.sha256)

    def test_C2_M17_prod_preflight_rejects_modern_a3(self):
        gate = load_prod_gate()
        self.assertNotIn(MOD_A3_SHA, gate["TARGETS"])
        if ARGS.modern_a3:
            pf = runpy.run_path(str(PF_TEST_SCRIPT))["Preflight"]()
            pf.setUp()
            try:
                res = run_py(PROD_GATE_SCRIPT, str(pf.path), str(ARGS.modern_a3), "--rehearse")
                self.assertEqual(res.returncode, 2, res.stdout + res.stderr)
                self.assertIn("unreviewed target digest", res.stdout)
                self.assertNotIn("REHEARSED", res.stdout)
            finally:
                pf.doCleanups()

    def test_C2_M18_prod_preflight_rejects_modern_b1(self):
        gate = load_prod_gate()
        self.assertNotIn(MOD_B1_SHA, gate["TARGETS"])
        if ARGS.modern_b1:
            pf = runpy.run_path(str(PF_TEST_SCRIPT))["Preflight"]()
            pf.setUp()
            try:
                res = run_py(PROD_GATE_SCRIPT, str(pf.path), str(ARGS.modern_b1), "--rehearse")
                self.assertEqual(res.returncode, 2, res.stdout + res.stderr)
                self.assertIn("unreviewed target digest", res.stdout)
                self.assertNotIn("REHEARSED", res.stdout)
            finally:
                pf.doCleanups()

    def test_C2_M19_prod_preflight_rejects_round_c_candidate(self):
        gate = load_prod_gate()
        self.assertNotIn(ROUND_C_CAND_SHA, gate["TARGETS"])
        if ARGS.bin_dir_c:
            pf = runpy.run_path(str(PF_TEST_SCRIPT))["Preflight"]()
            pf.setUp()
            try:
                res = run_py(PROD_GATE_SCRIPT, str(pf.path), str(ARGS.bin_dir_c / "candidate"), "--rehearse")
                self.assertEqual(res.returncode, 2, res.stdout + res.stderr)
                self.assertIn("unreviewed target digest", res.stdout)
                self.assertNotIn("REHEARSED", res.stdout)
            finally:
                pf.doCleanups()

    def test_C2_M20_sequential_inventories_no_global_state_leak(self):
        mod = self.require_identity()
        before_mod = {
            "inv_keys": tuple(sorted(mod.INVENTORIES.keys())),
            "cand_c": mod.INVENTORIES["round-c"].artifacts["candidate"],
            "cand_a3": mod.INVENTORIES["historical-a3"].artifacts["candidate"],
            "mod_a3": mod.MODERN_REVISIONS["a3"],
            "mod_b1": mod.MODERN_REVISIONS["b1"],
        }
        before_a2 = snapshot_a2_globals()
        for name in ("historical-a3", "round-c", "round-b11", "round-b1", "historical-a3"):
            inv = mod.get_inventory(name)
            loaded = mod.load_inventory_file(INVENTORIES_DIR / f"{name}.json")
            self.assertEqual(loaded, inv)
        for rev in ("a3", "b1", "a3"):
            spec = mod.resolve_modern_spec(rev)
            self.assertEqual(spec.sha256, MOD_A3_SHA if rev == "a3" else MOD_B1_SHA)
        after_mod = {
            "inv_keys": tuple(sorted(mod.INVENTORIES.keys())),
            "cand_c": mod.INVENTORIES["round-c"].artifacts["candidate"],
            "cand_a3": mod.INVENTORIES["historical-a3"].artifacts["candidate"],
            "mod_a3": mod.MODERN_REVISIONS["a3"],
            "mod_b1": mod.MODERN_REVISIONS["b1"],
        }
        after_a2 = snapshot_a2_globals()
        self.assertEqual(before_mod, after_mod)
        self.assertEqual(before_a2, after_a2)


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    for opt in (
        "bin-dir-c",
        "bin-dir-b11",
        "bin-dir-a3",
        "fixtures-json",
        "round-c-pins",
        "modern-a3",
        "modern-b1",
        "retired-modern",
        "baseline-0414",
        "historical-049",
    ):
        parser.add_argument(f"--{opt}", type=Path)
    return parser.parse_args()


if __name__ == "__main__":
    ARGS = parse_args()
    unittest.main(argv=[sys.argv[0]], verbosity=2)
