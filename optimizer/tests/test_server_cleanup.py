"""Exercise session cleanup with a dummy server and engine sharing a listener."""
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest

SCRIPT = [sys.executable, str(Path(__file__).resolve())]


def simulate(role, ready):
    if role == "forge":
        subprocess.run([*SCRIPT, "optimizer", ready], start_new_session=True,
                       env={**os.environ, "BASALT_FORGE_PARENT": str(os.getpid())})
    elif role == "optimizer":
        sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
        from tools.optimize.drivers import _spawn_server, _kill_pg, watch_forge
        watch_forge()
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
        server = _spawn_server([*SCRIPT, "server", ready], None)
        try:
            time.sleep(15)
        finally:
            _kill_pg(server)
    elif role == "server":
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            subprocess.Popen([*SCRIPT, "engine", ready], stdin=listener)
            time.sleep(15)
    elif role == "engine":
        with socket.socket(fileno=0) as listener:
            Path(ready).write_text(str(listener.getsockname()[1]))
            time.sleep(15)


@unittest.skipUnless(os.name == "posix", "Windows uses Job Objects")
class ServerCleanup(unittest.TestCase):
    def test_listener_released(self):
        for role, sig in [("optimizer", signal.SIGTERM), ("optimizer", signal.SIGKILL),
                          ("forge", signal.SIGKILL)]:
            with self.subTest(role=role, sig=sig), tempfile.TemporaryDirectory() as tmp:
                ready = Path(tmp) / "port"
                with subprocess.Popen([*SCRIPT, role, ready], start_new_session=True) as proc:
                    try:
                        deadline = time.monotonic() + 8
                        while not ready.exists() or not ready.stat().st_size:
                            self.assertIsNone(proc.poll())
                            self.assertLess(time.monotonic(), deadline)
                            time.sleep(0.02)
                        address = ("127.0.0.1", int(ready.read_text()))
                        proc.send_signal(sig)
                        proc.wait(timeout=4)
                        deadline = time.monotonic() + 4
                        while True:
                            with socket.socket() as check:
                                try:
                                    check.bind(address)
                                    break
                                except OSError:
                                    if time.monotonic() >= deadline:
                                        raise
                                    time.sleep(0.05)
                    finally:
                        if proc.poll() is None:
                            proc.kill()


if __name__ == "__main__":
    simulate(*sys.argv[1:])
