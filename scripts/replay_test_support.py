"""Loopback-only process and SQLite helpers for replay integration tests."""
import contextlib
import hashlib
import http.client
import os
from pathlib import Path
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
BINARY = ROOT / 'target/release/osu-aio-server'


def start_server(root, env, log):
    options = {}
    binary = BINARY
    if os.name == 'nt':
        # Winsock needs SystemRoot. Isolate the console so Ctrl+C only reaches
        # the sandbox server and its shutdown helper.
        env['SystemRoot'] = os.environ['SystemRoot']
        binary = BINARY.with_suffix('.exe')
        startup = subprocess.STARTUPINFO()
        startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
        startup.wShowWindow = 0
        options.update(startupinfo=startup, creationflags=subprocess.CREATE_NEW_CONSOLE)
    return subprocess.Popen([binary], cwd=root, env=env, stdout=log, stderr=log, **options)


def stop_server(proc):
    if os.name != 'nt':
        proc.send_signal(signal.SIGTERM)
        return
    # A separate process attaches to the private console, leaving the test
    # runner's console and interrupt handler intact.
    subprocess.run([sys.executable, '-c', """
import ctypes, sys, time
kernel = ctypes.windll.kernel32
kernel.FreeConsole()
if not kernel.AttachConsole(int(sys.argv[1])):
    raise ctypes.WinError()
if not kernel.SetConsoleCtrlHandler(None, True):
    raise ctypes.WinError()
if not kernel.GenerateConsoleCtrlEvent(0, 0):
    raise ctypes.WinError()
time.sleep(0.2)
""", str(proc.pid)], check=True, timeout=5)


def digest(data):
    return hashlib.sha256(data).hexdigest()


@contextlib.contextmanager
def database(path):
    with contextlib.closing(sqlite3.connect(path)) as db, db:
        yield db


class Sandbox(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix='replay-test-')
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.data = self.root / 'data'
        self.data.mkdir()
        self.rep = self.data / 'replays'
        self.stage = self.rep / '.staging'
        self.db = self.data / 'osu_aio.db'

    def request(self, url, body=None, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        try:
            conn.request('GET' if body is None else 'POST', url, body, headers or {})
            response = conn.getresponse()
            return response.status, response.read()
        finally:
            conn.close()

    @contextlib.contextmanager
    def server(self, root=None):
        root = root or self.root
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            self.port = sock.getsockname()[1]
        env = dict(PATH=os.environ['PATH'], HOME=str(root), TMPDIR=str(root),
                   OSU_HOST='127.0.0.1', OSU_PORT=str(self.port),
                   OSU_DOMAIN='localhost', OSU_DATA_DIR=str(root / 'data'))
        with tempfile.TemporaryFile() as log:
            proc = start_server(root, env, log)
            try:
                for _ in range(200):
                    if proc.poll() is not None:
                        raise RuntimeError('server exited before readiness')
                    try:
                        if self.request('/api/health')[0] == 200:
                            break
                    except ConnectionError:
                        pass
                    time.sleep(.05)
                else:
                    raise TimeoutError('health check')
                yield proc
            finally:
                if proc.poll() is None:
                    try:
                        stop_server(proc)
                        proc.wait(timeout=35)
                    except (OSError, subprocess.SubprocessError):
                        proc.kill()
                        proc.wait()
                        raise
                self.assertEqual(proc.returncode, 0)
