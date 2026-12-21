"""Opt-in, per-run JSON lines. Never dump argv, environment, paths or HTTP bodies."""
import json
import os
import platform
import re
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from contextvars import ContextVar
from datetime import datetime, timezone
from pathlib import Path

from .factors import KNOWN_FACTORS

_current = ContextVar("forge_log", default=None)
_fields = "index,memory.used,memory.free,utilization.gpu,utilization.memory,clocks.sm,power.draw,temperature.gpu"


def enabled():
    return _current.get() is not None


def event(kind, **data):
    log = _current.get()
    if log:
        log.write(kind, **data)


def settings(cfg):
    return {k: v for k, v in cfg.items() if (k in KNOWN_FACTORS or k == "vision")
            and re.fullmatch(r"[\w.,+-]{1,64}", str(v))}


class _Log:
    def __init__(self, file):
        self.file = file
        self.start = time.monotonic()
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.thread = None

    def write(self, kind, **data):
        with self.lock:
            if self.file.closed:
                return
            try:
                self.file.write(json.dumps(dict(utc=datetime.now(timezone.utc).isoformat(),
                    elapsed_ms=round((time.monotonic() - self.start) * 1000), event=kind, **data)) + "\n")
                self.file.flush()
            except (OSError, TypeError, ValueError):
                print("Could not write forge.log. Continuing without diagnostics.", file=sys.stderr)
                self.stop.set()
                try:
                    self.file.close()
                except OSError:
                    pass

    def sample(self, ids):
        command = ["nvidia-smi", "--id=" + ",".join(map(str, ids)), "--query-gpu=" + _fields,
                   "--format=csv,noheader,nounits"]
        while not self.stop.is_set():
            try:
                rows = subprocess.check_output(command, text=True, stderr=subprocess.DEVNULL, timeout=2)
                for row in rows.splitlines():
                    values = [float(v) if re.fullmatch(r"[\d]+(?:\.\d+)?", v) else None
                              for v in map(str.strip, row.split(","))]
                    if values and values[0] in ids and len(values) == 8:
                        self.write("gpu", **dict(zip(("smi_index", "used_mib", "free_mib", "gpu_pct",
                            "memory_pct", "sm_mhz", "watts", "temp_c"), values)))
            except (OSError, subprocess.SubprocessError, UnicodeError) as exc:
                self.write("gpu_unavailable", error_type=type(exc).__name__)
                if not isinstance(exc, subprocess.TimeoutExpired):
                    break
            self.stop.wait(2)


def hardware(probe):
    log = _current.get()
    if not log:
        return
    doc = probe.to_dict()
    pack = doc["pack"]
    log.write("probe", hardware=doc["hardware"], profile=doc["profile"],
              pack={k: pack[k] for k in ("model", "arch", "quant", "total_bytes", "context_length",
                                         "has_vision", "has_drafter", "expert_count")})
    for mode, plan in (probe.mode_plans or {"single": probe.gpu_plan}).items():
        mem = plan.get("memory") or {}
        log.write("capacity", topology=mode, cards=mem.get("cards"), host=mem.get("host"), limits=mem.get("largest_context"),
                  verdict=mem.get("verdict"))
    ids = [g.smi_index for g in probe.hardware.gpus if g.smi_index >= 0]
    if ids:
        log.thread = threading.Thread(target=log.sample, args=(ids,), daemon=True)
        try:
            log.thread.start()
        except RuntimeError:
            log.thread = None
            log.write("gpu_unavailable", error_type="ThreadStart")


@contextmanager
def session(folder, **details):
    if not folder:
        yield
        return
    directory = Path(folder)
    try:
        directory.mkdir(parents=True, exist_ok=True)
        if (directory / "forge.log").is_symlink():
            raise OSError("Refusing a linked log")
        file = open(directory / "forge.log", "a", encoding="utf-8", opener=lambda p, flags:
            os.open(p, flags | getattr(os, "O_NOFOLLOW", 0), 0o600))
    except OSError as exc:
        print(f"Could not open forge.log ({type(exc).__name__}). Continuing without diagnostics.", file=sys.stderr)
        yield
        return
    log = _Log(file)
    token = _current.set(log)
    try:
        event("start", schema=1, python=platform.python_version(), **details)
        yield
    except BaseException as exc:
        event("exception", error_type=type(exc).__name__)
        raise
    finally:
        log.stop.set()
        if log.thread:
            log.thread.join(timeout=2.5)
        _current.reset(token)
        file.close()
