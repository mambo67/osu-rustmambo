"""Real HTTP matrix. Run with python3 -B scripts/test-replay-availability.py."""
from base64 import b64decode
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import lzma
import os
from pathlib import Path
import statistics
import subprocess
import time
import unittest

from replay_test_support import ROOT, Sandbox, database, digest


class Availability(Sandbox):
    @classmethod
    def setUpClass(cls):
        result = subprocess.run(['cargo', 'test', '--offline', '--locked', '-j1', '--test',
                                 'replay_http_fixture', '--', '--nocapture'], cwd=ROOT,
                                env=dict(os.environ, REPLAY_TEST_EXPORT='1'),
                                stdout=subprocess.PIPE, text=True, check=True)
        cls.fixtures = {}
        for line in result.stdout.splitlines():
            if 'FIXTURE ' in line:
                item = json.loads(line.split('FIXTURE ', 1)[1])
                cls.fixtures[item['mods']] = item
        if set(cls.fixtures) != {0, 128}:
            raise RuntimeError('missing test fixture')

    def setup_game(self, mods):
        f = self.fixtures[mods]
        self.mods = mods
        self.md5 = f['md5']
        self.raw = b64decode(f['raw'])
        self.other = b64decode(f['other'])
        self.assertNotEqual(digest(self.raw), digest(self.other))
        self.assertNotEqual(lzma.decompress(self.raw), lzma.decompress(self.other))
        self.rep.mkdir(exist_ok=True)
        self.final = self.rep / '1.osr'
        maps = self.data / 'beatmaps'
        maps.mkdir(exist_ok=True)
        (maps / '990001.osu').write_bytes(f['map'].encode('utf-8'))
        self.auth = 'u=TestGamer&h=' + hashlib.md5(b'password123').hexdigest()
        for user, uid in [('OwnerQa', 2), ('TestGamer', 3)]:
            status, raw = self.request('/api/auth/register', json.dumps(dict(
                username=user, email=user+'@example.com', password='password123', country='TH')),
                {'Content-Type': 'application/json'})
            self.assertEqual(status, 201)
            response = json.loads(raw)
            self.assertEqual(response['user']['id'], uid)
            if uid == 2:
                self.admin = {'Authorization': 'Bearer ' + response['token']}
        with database(self.db) as db:
            # Release defaults do not automatically promote the first user.
            db.execute("UPDATE users SET privileges=privileges|32 WHERE id=2")
            db.execute("INSERT INTO beatmaps VALUES(990001,880001,?,'QA Simulation Map',"
                       "'RustMambo','Insane','Tester',0,2,2.5,120,10)", (self.md5,))

    def submit(self):
        f = self.fixtures[self.mods]
        return self.request('/web/osu-submit-modular-selector.php', b64decode(f['body']),
                            {'Content-Type': f['ct']})

    def stats(self):
        with database(self.db) as db:
            return {table: db.execute(f'SELECT * FROM {table}').fetchall()
                    for table in ['scores', 'user_stats', 'user_stats_rx', 'score_flags',
                                  'user_medals', 'user_rank_history']}

    def conflict(self):
        self.final.write_bytes(self.other)
        status, response = self.submit()
        self.assertEqual(status, 200)
        self.assertIn(b'onlineScoreId:1', response)
        self.assertEqual(self.final.read_bytes(), self.other)
        self.assertEqual(len(list(self.stage.glob('*.staged'))), 1)
        staged = next(self.stage.glob('*.staged'))
        self.assertEqual(staged.read_bytes(), self.raw)
        self.assertEqual((self.stage / '1.pending').read_text(), staged.name)
        with database(self.db) as db:
            self.assertEqual(db.execute('SELECT id,mods,replay_hash FROM scores').fetchall(),
                             [(1, self.mods, digest(self.raw))])
            db.execute("INSERT INTO score_flags(score_id,user_id,flag_type) VALUES(1,3,'qa')")

    def get(self, url, headers=None):
        status, body = self.request(url, headers=headers)
        if status != 200:
            raise RuntimeError(f'fixture route {url.split("?")[0]} returned {status}')
        return json.loads(body)

    def flag(self, rows, score=1, key='id'):
        match = [row for row in rows if row[key] == score]
        if not match or any(row['mods'] != self.mods for row in match):
            raise RuntimeError(f'fixture missing score {score} mods={self.mods}')
        flags = {row['has_replay'] for row in match}
        self.assertEqual(len(flags), 1)
        return flags.pop()

    def stable(self):
        status, body = self.request(f'/web/osu-osz2-getscores.php?c={self.md5}&m=0&mods={self.mods}&{self.auth}')
        rows = [line.split('|') for line in body.decode().splitlines()[4:] if line]
        if status != 200 or len(rows) != 2 or any(
                len(r) != 16 or r[0:2] != ['1', 'TestGamer'] or int(r[11]) != self.mods
                or r[15] not in ('0', '1') for r in rows):
            raise RuntimeError(f'stable fixture status={status} rows={len(rows)}')
        self.assertEqual(rows[0][-1], rows[1][-1])
        return rows[0][-1] == '1'

    def matrix(self, state, expected):
        rx = int(bool(self.mods))
        profile = f'/api/users/3?rx={rx}'
        routes = {
            'C01.top': lambda: self.flag(self.get(profile)['top_scores']),
            'C01.recent': lambda: self.flag(self.get(profile)['recent_scores']),
            'C02': lambda: self.flag(self.get(f'/api/scores/recent?rx={rx}')),
            'C03': lambda: self.flag([self.get('/api/scores/1')]),
            'C04': lambda: self.flag(self.get(f'/api/beatmaps/{self.md5}?rx={rx}')['scores'], key='score_id'),
            'C05': lambda: self.flag(self.get('/api/admin/flags', self.admin)['flags'], key='score_id'),
            'C06': self.stable,
        }
        for case, read in routes.items():
            with self.subTest(state=state, endpoint=case):
                actual = read()
                print('FLAG', self.mods, state, case, expected, actual, flush=True)
                self.assertIs(actual, expected)
        paths = ['/api/replays/1', '/api/replays/1/data', '/web/osu-getreplay.php?c=1&'+self.auth]
        for case, url in zip(['C07', 'C08', 'C09'], paths):
            with self.subTest(state=state, endpoint=case):
                status, body = self.request(url)
                print('HTTP', self.mods, state, case, 200 if expected else 404, status, flush=True)
                self.assertEqual(status, 200 if expected else 404)
                self.assertNotIn(self.other, body)
                if not expected:
                    self.assertNotIn(b'frames', body)
                    self.assertNotIn(self.raw, body)
                elif case == 'C08':
                    decoded = json.loads(body)
                    self.assertEqual(decoded['score']['id'], 1)
                    self.assertTrue(decoded['frames'])
                    self.assertEqual(decoded['frames'][0][1:3], [256, 192])
                elif case == 'C09':
                    self.assertEqual(body, self.raw)
                else:
                    self.assertIn(self.raw, body)

    def flow(self, mods):
        with self.server():
            self.setup_game(mods)
            self.conflict()
            self.matrix('conflict', False)
            with self.subTest(case='C17'):
                before = self.stats()
                evidence = {p.name: p.read_bytes() for p in self.stage.iterdir()}
                self.assertEqual(self.submit()[0], 200)
                self.assertEqual(self.stats(), before)
                self.assertEqual(self.final.read_bytes(), self.other)
                self.assertEqual({p.name: p.read_bytes() for p in self.stage.iterdir()}, evidence)
            self.final.unlink()
            self.matrix('C12-staged', False)
        with self.server():
            self.assertEqual(self.final.read_bytes(), self.raw)
            self.assertFalse(list(self.stage.iterdir()))
            self.matrix('C12-recovered', True)
            self.matrix('C10-valid', True)
            self.final.unlink()
            self.matrix('C11-missing', False)
            with database(self.db) as db:
                db.execute('UPDATE scores SET replay_hash=NULL')
            self.final.write_bytes(self.raw)
            self.matrix('C13-legacy', True)
            self.final.unlink()
            self.matrix('C14-legacy-missing', False)

    def test_C01_to_C15_vanilla(self):
        self.flow(0)

    def test_C01_to_C15_rx(self):
        self.flow(128)

    def test_C18_stage_failure(self):
        with self.server():
            self.setup_game(0)
            before = self.stats()
            self.stage.write_bytes(b'block staging')
            status, body = self.submit()
            self.assertEqual(status, 500)
            self.assertIn(b'error: no', body)
            self.assertEqual(before, self.stats())
            self.assertEqual(list(self.rep.iterdir()), [self.stage])
            self.assertEqual(self.stage.read_bytes(), b'block staging')


    def clone(self, db, score, mods, status=1, legacy=False):
        row = dict(zip([c[1] for c in db.execute('PRAGMA table_info(scores)')],
                       db.execute('SELECT * FROM scores WHERE id=1').fetchone()))
        row.update(id=score, mods=mods, status=status,
                   verification_status='cursor_simulated' if mods else 'simulated_verified',
                   replay_hash=None if legacy else digest(self.raw))
        db.execute(f"INSERT INTO scores ({','.join(row)}) VALUES ({','.join('?' for _ in row)})",
                   tuple(row.values()))
        db.execute("INSERT INTO score_flags(score_id,user_id,flag_type) VALUES(?,3,'qa')", (score,))

    def test_C16_non_pb_unranked(self):
        with self.server():
            self.setup_game(0)
            self.conflict()
            with database(self.db) as db:
                self.clone(db, 2, 0)
            (self.rep / '2.osr').write_bytes(self.raw)
            for status in (2, 0):
                with self.subTest(map_status=status):
                    with database(self.db) as db:
                        db.execute('UPDATE beatmaps SET status=?', (status,))
                    self.assertTrue(self.flag(self.get('/api/users/3')['recent_scores'], 2))
                    detail = self.get('/api/scores/2')
                    self.assertTrue(self.flag([detail], 2))
                    self.assertEqual(detail['beatmap_status'], status)
                    self.assertIn(self.raw, self.request('/api/replays/2')[1])

    def test_C19_mixed(self):
        with self.server():
            self.setup_game(0)
            self.conflict()
            expected = {}
            with database(self.db) as db:
                db.execute('DELETE FROM score_flags')
                for mods in (0, 128):
                    self.raw = b64decode(self.fixtures[mods]['raw'])
                    for state in ('valid', 'missing', 'conflict', 'legacy'):
                        sid = len(expected)+2
                        self.clone(db, sid, mods, legacy=state == 'legacy')
                        expected[sid] = (mods, state in ('valid', 'legacy'))
                        if state != 'missing':
                            data = self.raw if state != 'conflict' else b64decode(self.fixtures[mods]['other'])
                            (self.rep / f'{sid}.osr').write_bytes(data)
            flags = self.get('/api/admin/flags', self.admin)['flags']
            self.assertEqual({f['score_id'] for f in flags}, set(expected))
            for sid, (self.mods, available) in expected.items():
                with self.subTest(score=sid, mods=self.mods):
                    self.assertIs(self.flag(flags, sid, 'score_id'), available)

    def test_D05_local_latency(self):
        with self.server() as proc:
            self.setup_game(0)
            self.conflict()
            self.final.write_bytes(self.raw)
            with database(self.db) as db:
                db.execute('DELETE FROM score_flags')
                db.execute("INSERT INTO score_flags(score_id,user_id,flag_type) VALUES(1,3,'qa')")
                for i in range(2, 101):
                    self.clone(db, i, 0)
                    (self.rep / f'{i}.osr').write_bytes(self.raw)

            def measure(n, profile=False):
                start = time.perf_counter()
                if profile:
                    records = self.get('/api/users/3')['recent_scores']
                else:
                    records = self.get(f'/api/admin/flags?limit={n}', self.admin)['flags']
                elapsed = 1000*(time.perf_counter()-start)
                self.assertEqual(len({row['id' if profile else 'score_id'] for row in records}), n)
                self.assertTrue(all(row['has_replay'] for row in records))
                return elapsed

            def rss():
                path = Path(f'/proc/{proc.pid}/status')
                if path.is_file():
                    return int(path.read_text().split('VmRSS:')[1].split()[0])

            with ThreadPoolExecutor(max_workers=2) as pool:
                for n, profile in [(1, False), (10, False), (50, False), (100, False),
                                   (10, True), (1, True)]:
                    if profile and n == 1:
                        with database(self.db) as db:
                            db.execute('DELETE FROM score_flags WHERE score_id>1')
                            db.execute('DELETE FROM scores WHERE id>1')
                    before = rss()
                    samples = [measure(n, profile) for _ in range(3)]
                    jobs = [pool.submit(measure, n, profile) for _ in range(2)]
                    start = time.perf_counter()
                    self.assertEqual(self.request('/api/health')[0], 200)
                    health = 1000*(time.perf_counter()-start)
                    pair = [round(j.result(), 2) for j in jobs]
                    print(f'BENCH profile={profile} scores={n} bytes={n*len(self.raw)} '
                          f'median_ms={statistics.median(samples):.2f} concurrent_ms={pair} '
                          f'health_ms={health:.2f} rss_kib={before}->{rss()}', flush=True)


if __name__ == '__main__':
    unittest.main(verbosity=2)
