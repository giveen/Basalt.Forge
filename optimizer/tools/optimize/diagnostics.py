"""Opt-in, per-run JSON lines. Never dump argv, environment, paths or HTTP bodies."""
import json
import os
import platform
import re
import subprocess
import sys
import threading
import time
from bisect import bisect_left
from contextlib import contextmanager
from contextvars import ContextVar
from datetime import datetime, timezone
from pathlib import Path

from .factors import KNOWN_FACTORS

_current = ContextVar("forge_log", default=None)
_fields = "index,memory.used,memory.free,utilization.gpu,utilization.memory,clocks.sm,power.draw,temperature.gpu"


def enabled():
    return _current.get() is not None


def _devices(probe, cfg, *, require_all=False):
    topology = cfg.get("gpu_topology", "single")
    cards = {"peer": probe.profile.peer_gpus, "split": probe.profile.split_gpus,
             "tensor": probe.profile.split_gpus, "pool": probe.profile.split_gpus}.get(
                 topology, str(probe.profile.main_gpu)).split(",")
    ids = {g.smi_index for g in probe.hardware.gpus if str(g.index) in cards and g.smi_index >= 0}
    return ids if not require_all or len(ids) == len(cards) else set()


def thermal_count(probe, cfg):
    log = _current.get()
    return sum(log.thermal_events.get(i, 0) for i in _devices(probe, cfg)) if log else 0


def power_metrics(probe, cfg, started, result):
    """Estimate board power from complete, simultaneous samples of participating GPUs."""
    log = _current.get()
    if not log or result.get("status") != "OK":
        return {}
    ids = _devices(probe, cfg, require_all=True)
    if not ids:
        return {}
    with log.lock:
        samples = [sum(draw[i] for i in ids) for stamp, draw in log.power
                   if stamp >= started and all(draw.get(i, 0) > 0 for i in ids)]
    if len(samples) < 2:
        return {}
    watts = sum(samples) / len(samples)
    rate = result.get("agg_tps") or result.get("tg_tps")
    if not rate or rate <= 0:
        return {}
    return dict(mean_gpu_w=round(watts, 2), peak_gpu_w=round(max(samples), 2),
                power_samples=len(samples), tokens_per_joule=round(rate / watts, 5))


def scoring_batches(active):
    log = _current.get()
    if log:
        if active:
            log.scoring.set()
        else:
            log.scoring.clear()


def batch_power(probe, cfg, batches):
    """Integrate only the scored server requests, including any extra passes."""
    log = _current.get()
    if not log or not batches:
        return {}
    ids = _devices(probe, cfg, require_all=True)
    if not ids:
        return {}
    with log.lock:
        first = bisect_left(log.power, (batches[0][0],))
        readings = log.power[first:]
    samples = [(stamp, sum(draw[i] for i in ids)) for stamp, draw in readings
               if all(draw.get(i, 0) > 0 for i in ids)]
    sparse = {"power_note": "Too few complete GPU power samples during scored batches."}
    energy = duration = peak = 0.0
    count = tokens = 0
    for start, end, generated in batches:
        points = [(t, w) for t, w in samples if start <= t < end]
        if not points:
            return sparse
        # Hold the nearest in-batch reading at each edge. Never bridge gaps between batches.
        edges = [(start, points[0][1]), *points, (end, points[-1][1])]
        for (t0, w0), (t1, w1) in zip(edges, edges[1:]):
            if t1 - t0 > 0.6:
                return sparse
            energy += (w0 + w1) * (t1 - t0) / 2
            peak = max(peak, w1)
        count += len(points)
        duration += end - start
        tokens += generated
    if count < 2 or energy <= 0:
        return sparse
    return dict(mean_gpu_w=round(energy / duration, 2), peak_gpu_w=round(peak, 2),
                power_samples=count, gpu_joules=round(energy, 3), power_tokens=tokens,
                tokens_per_joule=round(tokens / energy, 5))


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
        self.scoring = threading.Event()
        self.lock = threading.Lock()
        self.thread = None
        self.thermal_events = {}
        self.power = []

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
        basic = command.copy()
        command[2] += ",clocks_event_reasons.hw_thermal_slowdown,clocks_event_reasons.sw_thermal_slowdown"
        while not self.stop.is_set():
            try:
                draw = {}
                rows = subprocess.check_output(command, text=True, stderr=subprocess.DEVNULL, timeout=2)
                stamp = time.monotonic()
                for row in rows.splitlines():
                    fields = [v.strip() for v in row.split(",")]
                    values = [float(v) if re.fullmatch(r"[\d]+(?:\.\d+)?", v) else None
                              for v in fields[:8]]
                    if values and values[0] in ids and len(values) == 8:
                        if any(v.lower() in ("active", "yes", "1") for v in fields[8:10]):
                            self.thermal_events[values[0]] = self.thermal_events.get(values[0], 0) + 1
                            self.write("thermal_throttle", smi_index=values[0])
                        if values[6]:
                            draw[values[0]] = values[6]
                        self.write("gpu", **dict(zip(("smi_index", "used_mib", "free_mib", "gpu_pct",
                            "memory_pct", "sm_mhz", "watts", "temp_c"), values)))
                with self.lock:
                    self.power.append((stamp, draw))
            except (OSError, subprocess.SubprocessError, UnicodeError) as exc:
                if isinstance(exc, subprocess.CalledProcessError) and command != basic:
                    command = basic
                    continue
                self.write("gpu_unavailable", error_type=type(exc).__name__)
                if not isinstance(exc, subprocess.TimeoutExpired):
                    break
            # Wake promptly for short server batches. Keep normal logging cheap elsewhere.
            if self.scoring.is_set():
                self.stop.wait(0.2)
            else:
                self.scoring.wait(2)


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
        log.scoring.set()
        if log.thread:
            log.thread.join(timeout=2.5)
        _current.reset(token)
        file.close()
