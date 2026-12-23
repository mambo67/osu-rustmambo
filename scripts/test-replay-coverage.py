"""Run from the repository root with python3 -B scripts/test-replay-coverage.py."""
import contextlib
import io
import os
from pathlib import Path
import runpy
import shutil
import sqlite3
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import uuid

import snapshot as snap
from replay_test_support import HERE, Sandbox, database, digest

off = runpy.run_path(str(HERE / 'test-offsite.py'))
PAYLOAD = b'synthetic coverage payload'
HASH = digest(PAYLOAD)


def seed(path, count=1, status=2, hashed=True, raw=PAYLOAD):
    with database(path) as db:
        db.execute("INSERT INTO users(id,username,safe_name,password_hash,email) "
                   "VALUES(2,'p2','p2','x','p2@example.invalid')")
        for i in range(count):
            db.execute("""INSERT INTO scores(id,user_id,beatmap_md5,score,max_combo,mods,mode,
                       count_300,count_100,count_50,count_miss,grade,accuracy,replay_hash,status,
                       verification_status) VALUES(?,2,'test',100,1,?,0,0,1,0,0,'A',33,?,?,?)""",
                       (i+1, 128 if i % 2 else 0, digest(raw) if hashed else None, status,
                        'cursor_simulated' if i % 2 else 'simulated_verified'))


def tree(folder):
    return {str(p.relative_to(folder)): digest(p.read_bytes())
            for p in folder.rglob('*') if p.is_file()}


class Coverage(Sandbox):
    def setUp(self):
        super().setUp()
        self.out = self.root / 'copies'
        self.restore = self.root / 'destination'
        self.stage.mkdir(parents=True)
        self.final = self.rep / '1.osr'
        self.direct = self.stage / (HASH + '.staged')
        self.nested = self.stage / 'nested' / self.direct.name
        self.archive = self.root / 'legacy'
        self.archive.mkdir()
        with self.server():
            pass
        shutil.copyfile(self.db, self.root / "prior.db")

    def backup(self):
        with contextlib.redirect_stdout(io.StringIO()):
            snap.backup(self.root, self.out)
        return next(self.out.iterdir())

    def recover(self, source, count=1, hashes=None):
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            snap.restore(source, self.restore)
        with self.server(self.restore):
            pass
        rep = self.restore / 'data/replays'
        hashes = hashes or [HASH] * count
        return sum((rep / f'{i}.osr').is_file() and
                   digest((rep / f'{i}.osr').read_bytes()) == h
                   for i, h in enumerate(hashes, start=1))

    def reject(self, count=1):
        # A real, retention-eligible old snapshot detects accidental pruning.
        old = self.out / '20200101-000000'
        old.mkdir(parents=True)
        (old / 'FORMAT').write_text(snap.FORMAT)
        shutil.copyfile(self.root / "prior.db", old / snap.DB)
        for media in snap.MEDIA:
            snap.pack(self.root / 'prior' / media, old / (media + '.tar.gz'))
        (old / snap.MANIFEST).write_text(snap.checksums(old))
        os.utime(old, (1, 1))
        before = tree(self.out)
        try:
            self.backup()
        except RuntimeError as error:
            self.assertRegex(str(error), 'replay')
            self.assertEqual(tree(self.out), before)
            self.assertEqual(list(self.out.iterdir()), [old])
            return
        new = next(p for p in self.out.iterdir() if p != old)
        recovered = self.recover(new, count)
        self.fail(f'expected reject before publish, got success, recovered={recovered}/{count}, '
                  f'old_preserved={old.exists()}')

    def misplaced(self, path, count=1):
        seed(self.db, count)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(PAYLOAD)
        self.reject(count)

    def test_A01_direct(self):
        seed(self.db)
        self.direct.write_bytes(PAYLOAD)
        self.assertEqual(self.recover(self.backup()), 1)

    def test_A02_uuid(self):
        seed(self.db)
        (self.stage / f'{HASH}.{uuid.uuid4()}.staged').write_bytes(PAYLOAD)
        self.assertEqual(self.recover(self.backup()), 1)

    def test_A03_nested(self):
        self.misplaced(self.nested)

    def test_A04_deep(self):
        self.misplaced(self.stage / 'a/b/c' / self.direct.name)

    def test_A05_wrong_directory(self):
        self.misplaced(self.rep / 'other/.staging' / self.direct.name)

    def test_A06_shared(self):
        self.misplaced(self.nested, 2)

    def test_A07_valid_final(self):
        seed(self.db)
        self.final.write_bytes(PAYLOAD)
        self.nested.parent.mkdir()
        self.nested.write_bytes(b'irrelevant')
        self.assertEqual(self.recover(self.backup()), 1)

    def test_A08_conflict(self):
        seed(self.db)
        self.final.write_bytes(b'wrong')
        self.direct.write_bytes(PAYLOAD)
        self.reject()
        self.assertEqual(self.final.read_bytes(), b'wrong')

    def test_A09_valid_direct(self):
        self.nested.parent.mkdir()
        self.nested.write_bytes(b'irrelevant')
        self.test_A01_direct()

    def test_A10_bad_direct(self):
        self.direct.write_bytes(b'wrong')
        self.misplaced(self.nested)

    def test_A11_not_required(self):
        seed(self.db, 2)
        with database(self.db) as db:
            db.execute('UPDATE scores SET status=0 WHERE id=1')
            db.execute('UPDATE scores SET replay_hash=NULL WHERE id=2')
        self.assertEqual(self.recover(self.backup(), 2), 0)

    def test_A12_shared_stress(self):
        from replay_test_support import BINARY
        shared = runpy.run_path(str(HERE / 'test-replay-recovery.py'))['shared']
        for i in range(10):
            with self.subTest(iteration=i), contextlib.redirect_stdout(io.StringIO()):
                shared(BINARY)

    def test_A13_race(self):
        seed(self.db, 80)
        original = os.scandir
        payloads = [f'round {i//2}'.encode() for i in range(80)]
        hashes = [digest(payload) for payload in payloads]
        with database(self.db) as db:
            db.executemany('UPDATE scores SET replay_hash=? WHERE id=?',
                           [(h, i) for i, h in enumerate(hashes, start=1)])
        for n in [2, 80]:
            with database(self.db) as db:
                db.execute('UPDATE scores SET status=CASE WHEN id<=? THEN 2 ELSE 0 END', (n,))
            for i in range(10):
                with self.subTest(scores=n, iteration=i):
                    shutil.rmtree(self.rep)
                    self.stage.mkdir(parents=True)
                    for j in range(1, n+1):
                        (self.stage / f'{j}.staged').write_bytes(payloads[j-1])
                    scans = []

                    def interleave(path):
                        if path == self.stage:
                            scans.append(1)
                            if len(scans) == 2:
                                for j in range(1, n+1):
                                    staged = self.stage / f'{j}.staged'
                                    os.link(staged, self.rep / f'{j}.osr')
                                    staged.unlink()
                        return original(path)

                    with patch('os.scandir', interleave):
                        source = self.backup()
                    self.assertGreaterEqual(len(scans), 4)
                    self.assertEqual(self.recover(source, hashes=hashes[:n]), n)
                    shutil.rmtree(self.restore)
                    shutil.rmtree(self.out)

    def legacy(self, **kwargs):
        seed(self.db, **kwargs)
        shutil.copyfile(self.db, self.archive / snap.DB)

    def preserve(self, name, raw=PAYLOAD):
        path = self.restore / 'data/replays' / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(raw)

    def blocked(self, source=None):
        before = tree(self.restore)
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            try:
                snap.restore(source or self.archive, self.restore)
            except (RuntimeError, ValueError) as error:
                self.assertRegex(str(error).lower(), 'replay')
            else:
                self.fail(f'expected reject before swap, got complete, '
                          f'changed={before != tree(self.restore)}, '
                          f'checkpoint={(self.restore / "rollback").exists()}')
        self.assertNotIn('Restore complete', output.getvalue())
        self.assertEqual(before, tree(self.restore))

    def test_B01_empty(self):
        self.legacy()
        self.blocked()

    def test_B02_preserved(self):
        self.legacy()
        self.preserve('1.osr')
        self.assertEqual(self.recover(self.archive), 1)

    def test_B03_wrong(self):
        self.legacy()
        self.preserve('1.osr', b'other')
        self.blocked()

    def test_B04_partial(self):
        self.legacy(count=2)
        self.preserve('1.osr')
        self.blocked()

    def test_B05_old_schema(self):
        with database(self.archive / snap.DB) as db:
            for table in ('users', 'beatmaps', 'scores'):
                db.execute(f'CREATE TABLE {table}(id INTEGER)')
                db.execute(f'INSERT INTO {table} VALUES(9)')
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            snap.restore(self.archive, self.restore)
        with database(self.restore / 'data' / snap.DB) as db:
            self.assertEqual(db.execute('SELECT id FROM scores').fetchall(), [(9,)])

    def test_B06_null(self):
        self.legacy(hashed=False)
        self.assertEqual(self.recover(self.archive), 0)

    def test_B07_failed(self):
        self.legacy(status=0)
        self.assertEqual(self.recover(self.archive), 0)

    def test_B08_staged(self):
        self.legacy()
        self.preserve('.staging/' + self.direct.name)
        self.assertEqual(self.recover(self.archive), 1)

    def test_B09_nested(self):
        self.legacy()
        self.preserve('.staging/nested/' + self.direct.name)
        self.blocked()

    def modern(self, conflict=False):
        source = self.backup()
        seed(source / snap.DB)
        if conflict:
            self.final.write_bytes(b'wrong')
            self.direct.write_bytes(PAYLOAD)
            snap.pack(self.rep, source / 'replays.tar.gz')
        (source / snap.MANIFEST).write_text(snap.checksums(source))
        self.blocked(source)

    def test_B10_modern_missing(self):
        self.modern()

    def test_B11_modern_conflict(self):
        self.modern(True)

    def test_B12_preservation(self):
        self.legacy()
        self.preserve('1.osr', b'prior')
        for media in ['avatars', 'banners']:
            p = self.restore / 'data' / media
            p.mkdir()
            (p / '2.png').write_bytes(b'prior')
        (self.restore / snap.CONFIG).write_text('prior=true')
        old = self.restore / 'data' / snap.DB
        with database(old) as db:
            db.execute("CREATE TABLE marker AS SELECT 'prior' AS value")
        before = tree(self.restore)
        with self.subTest(check='reject'):
            self.blocked()
        with self.subTest(check='logical and physical state'):
            with database(old) as db:
                tables = db.execute("SELECT name FROM sqlite_master WHERE name='marker'").fetchall()
                self.assertTrue(tables, f'prior table lost, db_before={before["data/"+snap.DB]}, '
                                f'db_after={digest(old.read_bytes())}')
                self.assertEqual(db.execute('SELECT value FROM marker').fetchall(), [('prior',)])
            self.assertEqual(before, tree(self.restore))

    def offsite(self, valid=False):
        fixture = off['Offsite']()
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()
        seed(fixture.snap / snap.DB, raw=b'synthetic replay' if valid else b'missing')
        (fixture.snap / snap.MANIFEST).write_text(snap.checksums(fixture.snap))
        return fixture

    def test_B13_no_upload(self):
        t = self.offsite()
        sentinel = t.remote / '20200101-000000'
        sentinel.mkdir(parents=True)
        (sentinel / 'keep').write_bytes(b'prior')
        before = tree(t.remote)
        output = t.cli(ok=False)
        self.assertIn('phase=snapshot', output)
        self.assertNotRegex(output, 'SUCCESS|SKIP verified')
        self.assertEqual(tree(t.remote), before)
        self.assertFalse(list(t.state.glob('*.json')))

    def test_B14_no_pack(self):
        t = self.offsite()
        out = t.root / 'packed'
        out.mkdir()
        self.assertIn('phase=snapshot', t.cli('--pack-only', out, ok=False))
        self.assertEqual(list(out.iterdir()), [])
        self.assertFalse(t.remote.exists())

    def test_B15_invalid_encrypted(self):
        t = self.offsite()
        bundle = t.root / 'bundle'
        with tarfile.open(bundle, 'w:gz') as tar:
            tar.add(t.snap, arcname='snapshot')
        t.archive.parent.mkdir(parents=True)
        subprocess.run(['age', '-R', t.env['RECIPIENT_FILE'], '-o', t.archive, bundle],
                       env=t.env, check=True)
        t.sidecar.write_text(f'{digest(t.archive.read_bytes())}  {t.archive.name}\n')
        output = t.cli(verify=True, ok=False)
        self.assertIn('RESTORE_DRILL_FAILED', output)
        self.assertNotIn('RESTORE_DRILL_OK', output)
        from types import SimpleNamespace
        import offsite
        with patch.dict(os.environ, t.env, clear=True), self.assertRaisesRegex(RuntimeError, 'replay'):
            offsite.verify(SimpleNamespace(local_dir=t.archive.parent, stamp=None, identity=t.identity))

    def test_B16_valid_roundtrip(self):
        t = self.offsite(valid=True)
        self.assertIn('SUCCESS', t.cli())
        result = t.cli(verify=True)
        self.assertIn('RESTORE_DRILL_OK', result)
        self.assertIn('integrity=ok fk_errors=0', result)
        import offsite
        bundle = t.root / 'bundle'
        subprocess.run(['age', '-d', '-i', t.identity, '-o', bundle, t.archive],
                       env=t.env, check=True)
        offsite.extract(bundle, t.root)
        with tarfile.open(t.root / 'snapshot/replays.tar.gz') as tar:
            self.assertEqual(tar.extractfile('replays/1.osr').read(), b'synthetic replay')

    def test_B17_cleanup(self):
        seed(self.db)
        with patch.object(tempfile, 'tempdir', str(self.out)):
            self.out.mkdir()
            for mode in ('valid', 'invalid', 'legacy'):
                self.final.write_bytes(PAYLOAD if mode == 'valid' else b'bad')
                archive = self.root / 'media'
                snap.pack(self.rep, archive)
                if mode == 'legacy':
                    with database(self.db) as db:
                        db.execute('ALTER TABLE scores RENAME TO old_scores')
                        db.execute('CREATE TABLE scores(id INTEGER)')
                for i in range(100):
                    with self.subTest(mode=mode, iteration=i):
                        scope = self.assertRaisesRegex(RuntimeError, 'replay') if mode == 'invalid' else contextlib.nullcontext()
                        with scope:
                            snap.verify_replay_coverage(self.db, archive)
                        self.assertEqual(list(self.out.iterdir()), [])

    def test_B18_error_cleanup(self):
        seed(self.db)
        self.final.write_bytes(PAYLOAD)
        bad = self.root / 'bad'
        bad.write_bytes(b'not a database or archive')
        self.out.mkdir()
        scratch = self.root / 'tmp'
        scratch.mkdir()
        original = snap.verify_replay_coverage
        for mode in ('archive', 'db', 'copy', 'open'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory(dir=scratch) as tmp:
                def inject(db, archive):
                    if mode == 'copy':
                        with patch.object(shutil, 'copyfile', side_effect=OSError('copy')):
                            return original(db, archive)
                    if mode == 'open':
                        with patch.object(sqlite3, 'connect', side_effect=sqlite3.OperationalError('open')):
                            return original(db, archive)
                    return original(bad if mode == 'db' else db, bad if mode == 'archive' else archive)

                with patch.object(tempfile, 'tempdir', tmp), patch.object(snap, 'verify_replay_coverage', inject):
                    try:
                        self.backup()
                    except (tarfile.ReadError, sqlite3.DatabaseError, OSError) as error:
                        # Keep the exception alive, as a caller logging it would.
                        self.assertEqual(list(self.out.iterdir()), [])
                        self.assertEqual(list(Path(tmp).iterdir()), [], str(error))
                    else:
                        self.fail('published despite verification error')


if __name__ == '__main__':
    unittest.main(verbosity=2)
