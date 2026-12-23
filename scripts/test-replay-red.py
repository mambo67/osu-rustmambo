"""Run all replay regressions offline. Requires a local release server and cached Cargo deps.

Usage: python3 -B scripts/test-replay-red.py [--repeat 3]
"""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from replay_test_support import BINARY, HERE, ROOT


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repeat', type=int, default=1)
    repeat = parser.parse_args().repeat
    if repeat < 1:
        parser.error('repeat must be positive')
    with BINARY.open('rb') as f:
        h = hashlib.sha256()
        for block in iter(lambda: f.read(1024*1024), b''):
            h.update(block)
        print('Release SHA256', h.hexdigest(), flush=True)
    failed = False
    home = Path.home()
    paths = [str(home / '.cargo/bin'), str(home / '.local/bin'), os.environ['PATH']]
    for i in range(1, repeat+1):
        for suite in ('coverage', 'availability'):
            print(f'RUN {i} {suite}', flush=True)
            with tempfile.TemporaryDirectory(prefix='red-run-') as folder:
                env = dict(HOME=folder, TMPDIR=folder, PATH=os.pathsep.join(paths),
                           LANG='C.UTF-8', CARGO_NET_OFFLINE='true', CARGO_BUILD_JOBS='1',
                           CARGO_HOME=os.getenv('CARGO_HOME', str(home / '.cargo')),
                           RUSTUP_HOME=os.getenv('RUSTUP_HOME', str(home / '.rustup')))
                cmd = [sys.executable, '-B', str(HERE / f'test-replay-{suite}.py')]
                result = subprocess.run(cmd, cwd=ROOT, env=env)
                print(f'EXIT {i} {suite} {result.returncode}', flush=True)
                failed |= result.returncode != 0
    return int(failed)


if __name__ == '__main__':
    sys.exit(main())
