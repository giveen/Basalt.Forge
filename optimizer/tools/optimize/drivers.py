"""Benchmark drivers (basalt-bench, basalt serve concurrency) and measurement validity."""
from __future__ import annotations

import http.client
import json
import math
import os
import re
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import contextmanager, suppress
from contextvars import copy_context
from typing import Any

from .factors import UseCaseSpec, config_to_engine_flags, config_to_server_flags, resolve_model_max_context
from . import diagnostics
from .engine_metrics import EngineMetrics, stream_timings
from .probe import ProbeResult, context_limits

MAX_PLAUSIBLE_TG_TPS = 2500.0
MAX_PLAUSIBLE_PP_TPS = 60000.0
PREFILL_CONTEXT_MARGIN = 2048
MIN_PREFILL_DEPTH = 512


def clamped_prefill_depths(use_case: UseCaseSpec, eff_ctx: int) -> list[int]:
    """Fit requested prefill depths inside the trial context.

    basalt-bench builds a chat prompt whose token count is higher than the
    requested depth because of the template overhead, and it also needs room
    for the generated token. Keep at least 2048 tokens of headroom so depths
    at or near max_context do not fail with context_overflow.
    """
    max_depth = max(MIN_PREFILL_DEPTH, eff_ctx - PREFILL_CONTEXT_MARGIN)
    return sorted({min(d, max_depth) for d in use_case.prefill_depths})


def validate_measurements(
    samples: list[dict[str, float]],
    *,
    max_ceiling: float = MAX_PLAUSIBLE_TG_TPS,
    accepted: list[float] | None = None,
) -> tuple[float, float, int, str]:
    """Filter implausible reps and return (median, spread_pct, rejected_count, reason)."""
    valid: list[float] = []
    rejected = 0
    last_reason = ""
    for s in samples:
        tps = float(s.get("tps", 0.0) or 0.0)
        tokens = float(s.get("tokens", 0.0) or 0.0)
        wall_s = float(s.get("wall_s", 0.0) or 0.0)
        if not math.isfinite(tps) or tps <= 0.0 or tokens <= 0.0:
            rejected += 1
            last_reason = "non-positive tokens or throughput"
            continue
        if tps > max_ceiling:
            rejected += 1
            last_reason = f"reported {tps:.1f} t/s exceeds physical ceiling {max_ceiling:.0f}"
            continue
        if wall_s > 0.05 and (tokens / wall_s) * 2.5 < tps:
            rejected += 1
            last_reason = f"reported {tps:.1f} t/s exceeds wall-clock bound ({tokens / wall_s:.1f} t/s)"
            continue
        valid.append(tps)

    if not valid:
        return 0.0, 0.0, rejected, last_reason or "no valid measurements"

    if accepted is not None:
        accepted.extend(valid)
    med = statistics.median(valid)
    return round(med, 2), _spread_pct(valid, med), rejected, ""


def decode_rate(tokens: int, ttft_s: float, wall_s: float) -> tuple[float, float]:
    """Return (decode_tps, decode_s) with the first token removed from decode.

    The first token is the TTFT sample. Decode speed counts the remaining
    tokens over the time after it: (completion_tokens - 1) / (wall - ttft).
    """
    decode_tokens = max(int(tokens) - 1, 0)
    decode_s = max(0.01, wall_s - ttft_s) if ttft_s > 0 and wall_s > ttft_s else max(0.01, wall_s)
    tps = decode_tokens / decode_s if decode_tokens > 0 else 0.0
    return tps, decode_s


HOST_MEMORY_ERROR = re.compile(r"\bRAM (?:critical|ran out)\b", re.I)


class HostMemoryStop(RuntimeError):
    """No further model loads are safe in this invocation."""


def check_memory(row):
    if HOST_MEMORY_ERROR.search(str(row.get("error", ""))):
        raise HostMemoryStop(row["error"])
    return row


def failure_detail(stderr: str, fallback: str) -> str:
    """Keep actionable failures even when shutdown messages follow them."""
    lines = stderr.strip().splitlines()
    for line in reversed(lines):
        if HOST_MEMORY_ERROR.search(line):
            return line.strip()
    for line in reversed(lines):
        if re.search(r"\b(?:error|fatal|out of memory|does not fit)\b", line, re.I):
            return line.strip()
    return lines[-1] if lines else fallback


def _classify_failure(rc: int, stderr: str) -> str:
    low = stderr.lower()
    if "out of memory" in low or "cuda error" in low and "memory" in low or "does not fit" in low:
        return "OOM"
    if rc < 0:
        return "SIGNAL"
    return "ERROR"


def _timeout_memory(exc):
    log = exc.stderr or ""
    if isinstance(log, bytes):
        log = log.decode(errors="replace")
    if HOST_MEMORY_ERROR.search(log):
        raise HostMemoryStop(failure_detail(log, "RAM critical")) from exc


def _live_bench(cmd, timeout_s, trial_id, context):
    """Relay Basalt's stderr milestones while keeping stdout exclusively for JSON."""
    started = time.monotonic()
    errors = []

    def relay(stream):
        tg = pp = 0.0
        depths = {}
        for line in stream:
            errors.append(line)
            load = re.search(r"loading .*\((\d+)%\)", line)
            rate = re.match(r"\s*run (\d+)\s+(\w+)\s+(?:\d+ tokens, )?([\d.]+) (?:tok/s|t/s engine)", line)
            if load:
                stage = f"Loading model {load[1]}%"
            elif "engine ready in" in line:
                stage = "Measuring throughput"
            elif rate:
                try:
                    value = float(rate[3])
                except ValueError:
                    continue
                if not math.isfinite(value) or value <= 0:
                    continue
                if rate[2].startswith("pp") and rate[2][2:].isdigit():
                    pp = value
                    depth = int(rate[2][2:])
                    depths[depth] = value
                    fixture = f"Prefill at {depth:,} tokens"
                else:
                    tg = value
                    fixture = "Decode · " + {"conv": "Conversation", "struct": "Structured output",
                                             "prose": "Prose"}.get(rate[2], rate[2])
                stage = f"Pass {rate[1]} · {fixture}"
            else:
                continue
            print(f"[{trial_id}] RUNNING tg={tg:.2f} pp={pp:.2f} ctx={context} "
                  f"({time.monotonic() - started:.1f}s) depths={json.dumps(depths, separators=(',', ':'))} "
                  f"stage={stage}", file=sys.stderr, flush=True)

    # Drain the log concurrently so neither pipe can block the timeout or JSON reader.
    read_fd, write_fd = os.pipe()
    def drain():
        with os.fdopen(read_fd, encoding="utf-8", errors="replace") as reader:
            relay(reader)

    worker = threading.Thread(target=drain, daemon=True)
    worker.start()
    try:
        with os.fdopen(write_fd, "wb") as writer:
            result = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=writer, text=True, timeout=timeout_s)
    except subprocess.TimeoutExpired as exc:
        worker.join(timeout=2)
        exc.stderr = "".join(errors)
        raise
    worker.join(timeout=2)
    result.stderr = "".join(errors)
    return result


def _bench_placement(info: Any) -> dict[str, int]:
    if not isinstance(info, dict):
        return {}
    placement = {}
    for key in ("spill_bytes", "spill_experts", "ram_experts_mib"):
        value = str(info.get(key, ""))
        if value.isascii() and value.isdigit():
            placement[key] = int(value)
    return placement


def run_bench_trial(
    bench_bin: str,
    model_path: str,
    cfg: dict[str, Any],
    probe: ProbeResult,
    use_case: UseCaseSpec,
    *,
    reps: int = 1,
    timeout_s: int = 600,
    min_tgs: float = 0.0,
    trial_id: str = "",
    contender_tps: float = 0.0,
    repeat_close: bool = False,
) -> dict[str, Any]:
    engine_flags = config_to_engine_flags(cfg, probe)
    eff_ctx = int(cfg.get("max_context") or probe.gpu_plan.get("max_context") or 16384)
    clamped_depths = clamped_prefill_depths(use_case, eff_ctx)
    depths_str = ",".join(str(d) for d in clamped_depths)
    fixtures = use_case.fixtures
    if cfg.get("max_context") and eff_ctx < 8192 + PREFILL_CONTEXT_MARGIN:
        # basalt-bench reserves 8192 generated tokens for struct, plus its
        # prompt. The conversational and prose fixtures reserve only 1200.
        fixtures = ",".join(f for f in fixtures.split(",") if f != "struct")
        if not fixtures or eff_ctx < 2048:
            return {"status": "ERROR", "tg_tps": 0.0, "pp_tps": 0.0,
                    "error": "Benchmark fixtures need at least 2048 tokens of context"}
    cmd = [
        bench_bin,
        "--model", model_path,
        "-o", "json",
        "--seed", "42",
        "-t", fixtures,
        "-p", depths_str,
        "-r", str(max(1, reps)),
        "--",
        *engine_flags,
    ]
    t0 = time.monotonic()
    try:
        p = (_live_bench(cmd, timeout_s, trial_id, eff_ctx) if trial_id else
             subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s))
    except subprocess.TimeoutExpired as exc:
        _timeout_memory(exc)
        return {"status": "TIMEOUT", "tg_tps": 0.0, "pp_tps": 0.0, "elapsed_s": round(time.monotonic() - t0, 1), "error": f"timed out after {timeout_s}s"}
    except OSError as exc:
        return {"status": "ERROR", "tg_tps": 0.0, "pp_tps": 0.0, "elapsed_s": round(time.monotonic() - t0, 1), "error": str(exc)}

    elapsed = round(time.monotonic() - t0, 2)
    if p.returncode != 0 or HOST_MEMORY_ERROR.search(p.stderr or ""):
        diagnostics.event("bench_failure", code=p.returncode, host_memory=bool(HOST_MEMORY_ERROR.search(p.stderr)))
        return {
            "status": _classify_failure(p.returncode, p.stderr),
            "tg_tps": 0.0,
            "pp_tps": 0.0,
            "elapsed_s": elapsed,
            "error": failure_detail(p.stderr, f"exit {p.returncode}"),
        }

    try:
        doc = json.loads(p.stdout)
    except json.JSONDecodeError as e:
        return {"status": "PARSE_FAIL", "tg_tps": 0.0, "pp_tps": 0.0, "elapsed_s": elapsed, "error": str(e)}

    metrics: dict[str, Any] = _bench_placement(doc.get("engine_info"))
    results = doc.get("results") or []
    # Check a noisy contender once more. Keep every original sample in the
    # median and stay inside the per-trial time budget.
    additional = 0
    retry_warning = ""
    if reps > 1:
        totals = {}
        for row in results:
            if str(row.get("test", "")).startswith("tg "):
                tokens, ms = totals.get(row.get("repetition"), (0, 0))
                totals[row.get("repetition")] = (tokens + float(row.get("tokens") or 0),
                                                 ms + float(row.get("decode_ms") or 0))
        rates = [1000 * tokens / ms for tokens, ms in totals.values() if ms > 0 and tokens > 0]
        median = statistics.median(rates) if rates else 0
        close = repeat_close and contender_tps > 0 and .97 <= median / contender_tps <= 1.03
        if len(rates) == reps and (_noisy(rates) or close) and median >= contender_tps * .97:
            trigger = "Close decode rates" if close else "Variable decode speed"
            retry_warning = trigger + ". Two additional passes could not be completed."
            if timeout_s - elapsed > elapsed * 2 / reps:
                retry = cmd.copy()
                retry[retry.index("-r") + 1] = "2"
                try:
                    follow = subprocess.run(retry, capture_output=True, text=True, timeout=timeout_s - elapsed)
                    if HOST_MEMORY_ERROR.search(follow.stderr or ""):
                        return dict(status="ERROR", tg_tps=0, error=failure_detail(follow.stderr, "RAM critical"))
                    if follow.returncode == 0:
                        retry_doc = json.loads(follow.stdout)
                        extra = retry_doc.get("results") or []
                        # A fresh process can leave more experts on disk even with identical flags.
                        placement = _bench_placement(retry_doc.get("engine_info"))
                        changes = [f"{key} {metrics.get(key, 'unknown')} vs {placement.get(key, 'unknown')}"
                                   for key in ("spill_experts", "spill_bytes")
                                   if metrics.get(key) != placement.get(key)]
                        if changes:
                            retry_warning = f"Skipped both extra passes. Disk spill reports differed ({', '.join(changes)})."
                            diagnostics.event("bench_retry_spill", original=metrics, retry=placement)
                        elif {r.get("repetition") for r in extra if str(r.get("test", "")).startswith("tg ")} == {1, 2}:
                            results.extend(dict(r, repetition=reps + r["repetition"]) for r in extra)
                            additional = 2
                            metrics["repeat_reason"] = trigger
                            reps += additional
                            retry_warning = ""
                except subprocess.TimeoutExpired as exc:
                    _timeout_memory(exc)
                except (OSError, ValueError, KeyError):
                    pass
                elapsed = round(time.monotonic() - t0, 2)
    by_rep_tg: dict[int, tuple[float, float]] = {}
    measured_fixtures: dict[int, set[str]] = {}
    pp_by_depth: dict[int, list[dict[str, float]]] = {}
    drafted = accepted_tokens = windows = 0
    window_ms = window_tokens = 0.0
    acc_vals: list[float] = []
    ms_win_vals: list[float] = []
    sm_clocks: list[int] = []

    for r in results:
        rep = int(r.get("repetition", 1))
        test = str(r.get("test", ""))
        sm_val = r.get("sm_mhz") or r.get("sm_mhz_after")
        if sm_val and int(sm_val) > 0:
            sm_clocks.append(int(sm_val))
        if test.startswith("pp"):
            m_depth = re.search(r"(\d+)", test)
            depth = int(m_depth.group(1)) if m_depth else 0
            pp_by_depth.setdefault(depth, []).append({
                "repetition": rep,
                "tps": float(r.get("engine_tok_s", 0.0) or 0.0),
                "tokens": float(r.get("prompt_tokens", 0.0) or 0.0),
                "wall_s": float(r.get("wall_s", 0.0) or 0.0),
            })
        elif test.startswith("tg "):
            measured_fixtures.setdefault(rep, set()).add(test[3:])
            toks = float(r.get("tokens", 0.0) or 0.0)
            ms = float(r.get("decode_ms", 0.0) or 0.0)
            prev_toks, prev_ms = by_rep_tg.get(rep, (0.0, 0.0))
            by_rep_tg[rep] = (prev_toks + toks, prev_ms + ms)
            offered, kept = r.get("drafted"), r.get("accepted")
            if type(offered) is int and type(kept) is int and 0 <= kept <= offered:
                drafted += offered
                accepted_tokens += kept
            count = r.get("windows")
            if type(count) is int and count > 0 and ms > 0:
                windows += count
                window_ms += ms
                window_tokens += toks
            if r.get("acceptance_pct") is not None:
                acc_vals.append(float(r["acceptance_pct"]))
            if r.get("ms_per_window") is not None:
                ms_win_vals.append(float(r["ms_per_window"]))

    tg_samples = [
        {"tps": (toks / (ms / 1000.0)) if ms > 0 else 0.0, "tokens": toks, "wall_s": ms / 1000.0}
        for toks, ms in by_rep_tg.values()
    ]
    tg_med, tg_spread, tg_rej, tg_reason = validate_measurements(tg_samples, max_ceiling=MAX_PLAUSIBLE_TG_TPS)
    diagnostics.event("bench", decode=tg_samples, prefill=pp_by_depth, sm_mhz=sm_clocks,
                      acceptance_pct=acc_vals, ms_per_window=ms_win_vals)
    if tg_med <= 0.0:
        return {"status": "IMPLAUSIBLE", "tg_tps": 0.0, "pp_tps": 0.0, "elapsed_s": elapsed, "error": tg_reason}

    # Separate the first pass from subsequent passes without assuming that
    # the OS file cache was empty. Keep the all-pass median for selection.
    if 1 in by_rep_tg and len(by_rep_tg) > 1 and not tg_rej:
        rates = {rep: sample["tps"] for rep, sample in zip(by_rep_tg, tg_samples)}
        if additional:
            metrics["decode_pass_tps"] = [rates[rep] for rep in sorted(rates)]
        metrics["first_tg_tps"] = round(rates.pop(1), 2)
        metrics["repeat_tg_tps"] = round(statistics.median(rates.values()), 2)

    if drafted:
        metrics.update(drafted=drafted, accepted=accepted_tokens)
        acc_vals = [100 * accepted_tokens / drafted]
    if windows:
        metrics.update(windows=windows, tokens_per_window=round(window_tokens / windows, 2))
        ms_win_vals = [window_ms / windows]
    if len(tg_samples) >= 3 and not tg_rej and len(tg_samples) == reps:
        values = [s["tps"] for s in tg_samples]
        # Two-sided Student t critical values, conservatively rounded up beyond 10 df.
        critical = (0, 12.707, 4.303, 3.183, 2.777, 2.571, 2.447, 2.365, 2.307, 2.263, 2.229)
        mean = statistics.mean(values)
        radius = critical[min(len(values) - 1, 10)] * statistics.stdev(values) / math.sqrt(len(values))
        metrics["decode_mean_ci95"] = [round(mean - radius, 2), round(mean + radius, 2)]
    pp_by_depth_med: dict[str, float] = {}
    anomalies = [retry_warning] if retry_warning else []
    if tg_rej or len(by_rep_tg) < reps:
        anomalies.append("Some decode repetitions were missing or rejected.")
    if any(tests != set(fixtures.split(",")) for tests in measured_fixtures.values()):
        anomalies.append("The returned decode fixtures differ from the requested workload.")
    if tg_spread > 15:
        anomalies.append(f"Decode throughput varied by {tg_spread:.1f}% across repetitions.")
    if sm_clocks and min(sm_clocks) < max(sm_clocks) * 0.8:
        anomalies.append("GPU clock varied by more than 20% across tests.")
    for depth in clamped_depths:
        samples = pp_by_depth.get(depth, [])
        accepted = []
        med_depth, spread, rejected, _ = validate_measurements(samples, max_ceiling=MAX_PLAUSIBLE_PP_TPS, accepted=accepted)
        if len(samples) < reps:
            anomalies.append(f"Missing {reps - len(samples)} of {reps} prefill measurements at {depth:,} tokens.")
        if rejected:
            anomalies.append(f"Rejected {rejected} prefill measurements at {depth:,} tokens.")
        # A noisy-decode retry starts a new engine. Its first pass is cold again.
        original = reps - additional
        initial = [s for s in samples if s["repetition"] <= original]
        if (len(initial) > 1 and not rejected
                and sorted(s["repetition"] for s in initial) == list(range(1, original + 1))):
            ordered = sorted(samples, key=lambda s: s["repetition"])
            cold = {1}
            if additional:
                cold.add(original + 1)
            steady = [s for s in ordered if s["repetition"] not in cold]
            first = ordered[0]
            metrics.setdefault("first_pp_by_depth", {})[str(depth)] = round(first["tps"], 2)
            metrics.setdefault("repeat_pp_by_depth", {})[str(depth)] = round(
                statistics.median(s["tps"] for s in steady), 2)
            if len(steady) > 1:
                accepted = [s["tps"] for s in steady]
                spread = _spread_pct(accepted, statistics.median(accepted))
        metrics.setdefault("prefill_spread_pct", {})[str(depth)] = spread
        if spread > 15:
            rates = ", ".join(f"{rate:,.1f}" for rate in accepted)
            anomalies.append(f"Prefill at {depth:,} tokens varied by {spread:.1f}% across passes ({rates} t/s).")
        if med_depth > 0:
            pp_by_depth_med[str(depth)] = med_depth
    pp_med = pp_by_depth_med.get("16384", next(iter(pp_by_depth_med.values()), 0.0))
    if min_tgs > 0 and tg_med < min_tgs:
        return {"status": "SLOW", "tg_tps": tg_med, "pp_tps": pp_med, "elapsed_s": elapsed, "error": f"below --min-tgs {min_tgs}"}

    return {
        "status": "OK",
        **metrics,
        "tg_tps": tg_med,
        "pp_tps": pp_med,
        "pp_by_depth": pp_by_depth_med,
        "fixtures": fixtures,
        "anomalies": anomalies,
        "valid_reps": len(tg_samples) - tg_rej,
        "extra_reps": additional,
        "spread_pct": tg_spread,
        "rejected_reps": tg_rej,
        "acceptance_pct": round(statistics.mean(acc_vals), 1) if acc_vals else 0.0,
        "ms_per_window": round(statistics.mean(ms_win_vals), 2) if ms_win_vals else 0.0,
        "sm_mhz_after": sm_clocks[-1] if sm_clocks else 0,
        "context": int(cfg.get("max_context") or probe.gpu_plan.get("max_context") or 8192),
        "elapsed_s": elapsed,
        "engine_flags": engine_flags,
    }


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


# Run inside the trial's private session. Keeping the supervisor as group
# leader lets it clean up even when Forge kills the optimizer with SIGKILL.
_SERVER_SUPERVISOR = """
import os, signal, subprocess, sys
owner = int(sys.argv[1])
if os.getppid() != owner:
    sys.exit(1)
child = subprocess.Popen(sys.argv[2:])
signal.signal(signal.SIGTERM, lambda *_: None)
while os.getppid() == owner:
    try:
        sys.exit(child.wait(timeout=0.2))
    except subprocess.TimeoutExpired:
        pass
os.killpg(os.getpgrp(), signal.SIGKILL)
"""


def watch_forge() -> None:
    """A GUI crash skips Rust's Drop. Stop our private group on reparenting."""
    parent = os.environ.pop("BASALT_FORGE_PARENT", None)
    if not parent or os.name != "posix" or os.getpgrp() != os.getpid():
        return
    def watch():
        while str(os.getppid()) == parent:
            time.sleep(0.2)
        os.killpg(os.getpgrp(), signal.SIGKILL)

    threading.Thread(target=watch, daemon=True).start()


def _spawn_server(cmd, stderr_f):
    kwargs = {"stdout": stderr_f, "stderr": subprocess.STDOUT}
    if sys.platform == "win32":
        return subprocess.Popen(cmd, creationflags=subprocess.CREATE_NEW_PROCESS_GROUP, **kwargs)
    return subprocess.Popen(
        [sys.executable, "-I", "-c", _SERVER_SUPERVISOR, str(os.getpid()), *cmd],
        start_new_session=True, **kwargs,
    )


def _kill_pg(proc: subprocess.Popen[str]) -> None:
    if sys.platform == "win32":
        try:
            import psutil  # type: ignore[import-untyped]
            parent = psutil.Process(proc.pid)
            children = parent.children(recursive=True)
            for ch in children:
                ch.terminate()
            parent.terminate()
            _, alive = psutil.wait_procs([*children, parent], timeout=5)
            for p in alive:
                p.kill()
            return
        except Exception:
            try:
                subprocess.run(["taskkill", "/F", "/T", "/PID", str(proc.pid)], capture_output=True, timeout=5)
                return
            except Exception:
                pass
    # The leader can exit before the engine. Always address the original
    # private group, including when poll() has already reaped its leader.
    try:
        os.killpg(proc.pid, signal.SIGTERM)
        proc.wait(timeout=0.5)
    except (ProcessLookupError, subprocess.TimeoutExpired):
        pass
    finally:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait()


def _spread_pct(rates, median):
    # Use the same precision for retries, confidence and the displayed spread.
    return round((max(rates) - min(rates)) / median * 100, 1) if median > 0 else 0.0


def _noisy(rates):
    return _spread_pct(rates, statistics.median(rates)) > 15


def _stream_timing(streams):
    """Common interval from the last first-token arrival to the first completion."""
    if len(streams) < 2 or not all(r["ttft_s"] > 0 for r in streams):
        return {}
    first = [r["finished_at"] - r["wall_s"] + r["ttft_s"] for r in streams]
    end = min(r["finished_at"] for r in streams)
    return dict(first_token_gap_ms=round((max(first) - min(first)) * 1000, 1),
                decode_overlap_ms=round(max(0, end - max(first)) * 1000, 1))


def _batch_diagnostics(rates, spread, replayed, waves=()):
    warnings = []
    warmup = None
    if spread > 15:
        note = f"Aggregate throughput varied by {spread:.1f}% across repetitions."
        if len(rates) >= 3:
            warm = rates[1:]
            median = statistics.median(warm)
            note += (f" First batch {rates[0]:.1f} t/s. Later batches had a median of "
                     f"{median:.1f} t/s and a spread of {_spread_pct(warm, median):.1f}%.")
            hits = [w["cache_hit_pct"] for w in waves if w["phase"] != "replay"]
            if hits and all(h is not None for h in hits) and len(hits) == len(rates):
                later = statistics.median(hits[1:])
                if later > hits[0]:
                    note += (f" The first batch reused {hits[0]:.1f}% of prompt tokens. "
                             f"Later batches reused a median of {later:.1f}%.")
                if (len(warm) >= 3 and rates[0] < min(warm) and not _noisy(warm)
                        and min(hits[1:]) > hits[0]):
                    warmup = note + " Only the first batch was slow. All fresh batches count toward the score."
        if not warmup:
            warnings.append(note)
    if not replayed:
        warnings.append("Prompt replay unavailable.")
    return warnings, warmup


def _remaining(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("Trial deadline exceeded")
    return remaining


@contextmanager
def _response(port, path, deadline, payload=None, session=None):
    """A socket inactivity timeout alone cannot stop a trickle of SSE keep-alives."""
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=_remaining(deadline))
    timer = None
    try:
        headers = {"Content-Type": "application/json"}
        if session:
            headers["X-Session-Id"] = session
        conn.request("POST" if payload is not None else "GET", path,
                     json.dumps(payload) if payload is not None else None, headers)
        sock = conn.sock  # getresponse may transfer ownership to HTTPResponse
        def interrupt():
            if sock is not None:
                with suppress(OSError):
                    sock.shutdown(socket.SHUT_RDWR)
        timer = threading.Timer(_remaining(deadline), interrupt)
        timer.daemon = True
        timer.start()
        response = conn.getresponse()
        try:
            if response.status != 200:
                if path != "/health" or response.status != 503:
                    diagnostics.event("http_error", endpoint=path, http_status=response.status)
                raise RuntimeError(f"HTTP {response.status} from {path}")
            yield response
            _remaining(deadline)
        finally:
            response.close()
    except Exception as exc:
        if time.monotonic() >= deadline:
            raise TimeoutError(f"Deadline exceeded during {path}") from exc
        raise
    finally:
        if timer is not None:
            timer.cancel()
        conn.close()


def _read_stream(response, started, deadline, cap, observations=None, output=None):
    if observations is None:
        observations = {}
    first = finish = usage = None
    for raw in response:
        _remaining(deadline)
        line = raw.decode("utf-8").strip()
        if not line or line.startswith(":"):
            continue
        if not line.startswith("data:"):
            raise ValueError("Invalid server event")
        data = line[5:].strip()
        if data == "[DONE]":
            observations["done"] = True
            break
        event = json.loads(data)
        if not isinstance(event, dict) or event.get("error") is not None:
            observations["server_error"] = True
            raise RuntimeError("Server reported a stream error")
        if "timings" in event:
            observations["engine_timings"] = stream_timings(event["timings"])
        if event.get("usage") is not None:
            if usage is not None or not isinstance(event["usage"], dict):
                raise ValueError("Invalid or duplicate usage")
            usage = event["usage"]
            observations["saw_usage"] = True
        choices = event.get("choices", [])
        if not isinstance(choices, list) or len(choices) > 1 or (not choices and not event.get("usage")):
            raise ValueError("Invalid stream choices")
        for choice in choices:
            if not isinstance(choice, dict) or not isinstance(choice.get("delta", {}), dict):
                raise ValueError("Invalid stream delta")
            if finish is not None:
                raise ValueError("Unexpected choice after finish")
            delta = choice.get("delta") or {}
            content = delta.get("content") or delta.get("reasoning_content")
            if content is not None and not isinstance(content, str):
                raise ValueError("Invalid streamed text")
            if output is not None and delta.get("content"):
                output.append(delta["content"])
            if first is None and content:
                first = time.monotonic()
                observations["ttft_s"] = first - started
            finish = choice.get("finish_reason")
            if finish is not None:
                observations["normal_finish"] = finish in ("length", "stop")
        if usage is not None and finish is None:
            raise ValueError("Usage before stream finish")
    else:
        raise ValueError("Incomplete stream: missing [DONE]")
    end = time.monotonic()
    if finish not in ("stop", "length") or first is None:
        raise ValueError("Expected streamed text and a normal finish reason")
    if not usage:
        raise ValueError("Missing token usage")
    tokens = usage.get("completion_tokens")
    prompt = usage.get("prompt_tokens")
    if any(not isinstance(usage.get(k, {}), dict) for k in ("prompt_tokens_details", "completion_tokens_details")):
        raise ValueError("Invalid usage details")
    cached = (usage.get("prompt_tokens_details") or {}).get("cached_tokens")
    reasoning = (usage.get("completion_tokens_details") or {}).get("reasoning_tokens", 0)
    if (type(tokens) is not int or not 1 < tokens <= cap or type(prompt) is not int or prompt <= 0
            or usage.get("total_tokens", prompt + tokens) != prompt + tokens
            or type(reasoning) is not int or not 0 <= reasoning <= tokens
            or (cached is not None and (type(cached) is not int or not 0 <= cached <= prompt))):
        raise ValueError("Invalid token usage")
    ttft, wall = first - started, end - started
    tps, decode_s = decode_rate(tokens, ttft, wall)
    return dict(ok=True, tokens=tokens, decode_tokens=tokens - 1, prompt_tokens=prompt,
                cached_tokens=cached, finish=finish, token_source="usage", wall_s=wall,
                finished_at=end, gen_s=decode_s, ttft_s=ttft, tps=tps, reasoning_tokens=reasoning)


def stream_chat(port, model, messages, cap, session, deadline, batch_start=None, *, output=None):
    payload = dict(model=model, messages=messages, max_tokens=cap, temperature=0.0,
                   reasoning_effort="none", stream=True, stream_options={"include_usage": True})
    started = time.monotonic()
    observations = {}
    try:
        with _response(port, "/v1/chat/completions", deadline, payload, session) as response:
            sample = _read_stream(response, started, deadline, cap, observations, output)
    except Exception as exc:
        diagnostics.event("stream_failure", error_type=type(exc).__name__, **observations)
        raise
    if observations.get("engine_timings"):
        sample["engine_timings"] = observations["engine_timings"]
    if batch_start is not None:
        sample["start_offset_ms"] = round((started - batch_start) * 1000, 2)
    return sample


def _build_messages(target_tokens: int, reuse_fraction: float, stream_id: int,
                    wave: int = 0, coding: bool = False, detailed: bool = False,
                    lengths=None) -> list[dict[str, str]]:
    # ~4 chars per token; put shared prefix in system role so Basalt's prompt-cache-root can reuse it.
    total_chars = max(128, target_tokens * 4)
    shared_chars = int(total_chars * max(0.0, min(0.95, reuse_fraction)))
    unique_chars = max(64, total_chars - shared_chars)
    if lengths is not None:
        shared_chars, unique_chars = lengths
    # Change the first user tokens, keeping the shared system prefix reproducible.
    tag = f"{wave:04d}-{stream_id:04d} Stream {stream_id} "
    if coding:
        sample = "def count(xs, counts={}):\n    for x in xs: counts[x] = counts.get(x, 0) + 1\n    return counts\n"
        task = ("Fix the shared state bug in count and write twelve Python regression tests with detailed explanations."
                if detailed else "Fix the shared state bug in count and write Python regression tests.")
    elif detailed:
        sample = "Review agent scheduling, tool permissions, task retries and recovery after a failed tool call. "
        task = ("Write a detailed engineering checklist of twenty invariants for this system. "
                "For each, explain the risk, give a failure example and describe a regression test.")
    else:
        sample = "Summarize key invariants and return concise bullet points. "
        task = "List the most important invariants."
    room = max(0, unique_chars - len(tag) - len(task) - 2)
    unique_block = tag + "\n" + (sample * (room // len(sample) + 1))[:room] + "\n" + task
    if shared_chars >= 256:
        prefix = "System context block for agentic tool execution and code analysis. "
        shared_block = (prefix * ((shared_chars // len(prefix)) + 1))[:shared_chars]
        return [{"role": "system", "content": shared_block}, {"role": "user", "content": unique_block}]
    return [{"role": "user", "content": unique_block}]


def _calibrate(port, model, target, reuse, coding, detailed, deadline):
    """Measure one rendered conversation before scoring. Keep every later wave the same size."""
    def post(path, payload):
        with _response(port, path, deadline, payload) as response:
            return json.loads(response.read())

    def count(text):
        tokens = post("/tokenize", {"content": text})["tokens"]
        if not isinstance(tokens, list) or not tokens:
            raise ValueError("Missing tokenizer result")
        return len(tokens)

    messages = _build_messages(target, reuse, 0, 0, coding, detailed)
    shared = 0
    if len(messages) == 2:
        prefix = messages[0]["content"]
        shared = max(256, min(target * 16, round(len(prefix) * target * reuse / count(prefix))))
    unique = len(messages[-1]["content"])
    for _ in range(4):
        messages = _build_messages(target, reuse, 0, 0, coding, detailed, (shared, unique))
        prompt = post("/apply-template", dict(model=model, messages=messages, reasoning_effort="none"))["prompt"]
        measured = count(prompt)
        if abs(measured - target) <= target * 0.01:
            return shared, unique
        density = count(messages[-1]["content"]) / unique
        unique = max(64, min(target * 16, unique + round((target - measured) / density)))
    raise ValueError("Prompt calibration did not converge")


def _server_placement(port, deadline):
    """Read only startup placement. Older servers may not expose JSON metrics."""
    try:
        with _response(port, "/metrics", min(deadline, time.monotonic() + 2)) as resp:
            engine = json.loads(resp.read()).get("engine")
    except (OSError, http.client.HTTPException, RuntimeError, ValueError, AttributeError):
        return {}
    if not isinstance(engine, dict):
        return {}
    return {key: engine[key] for key in ("ram_experts_mib", "spill_bytes", "spill_experts")
            if type(engine.get(key)) is int and engine[key] >= 0}


def run_server_trial(
    engine_bin: str,
    model_path: str,
    cfg: dict[str, Any],
    probe: ProbeResult,
    use_case: UseCaseSpec,
    *,
    parallel: int | None = None,
    calibrate: bool = True,
    priority: str = "",
    quality_version: int = 2,
    service_stages: int = 1,
    reps: int = 1,
    timeout_s: int = 600,
    min_tgs: float = 0.0,
) -> dict[str, Any]:
    port = _free_port()
    srv_flags = config_to_server_flags(cfg, probe)
    cmd = [
        engine_bin,
        "serve",
        model_path,
        "--python", sys.executable,
        "--host", "127.0.0.1",
        "--port", str(port),
        *srv_flags,
    ]
    t0 = time.monotonic()
    stderr_f = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    try:
        proc = _spawn_server(cmd, stderr_f)
    except OSError as exc:
        stderr_f.close()
        return {"status": "ERROR", "tg_tps": 0.0, "agg_tps": 0.0, "pp_tps": 0.0, "elapsed_s": round(time.monotonic() - t0, 1), "error": str(exc)}
    try:
        # Poll /health until loaded
        deadline = t0 + timeout_s
        load_deadline = min(deadline, t0 + 180)
        ready = False
        while time.monotonic() < load_deadline:
            if proc.poll() is not None:
                stderr_f.seek(0)
                err_txt = stderr_f.read()
                diagnostics.event("server_failure", code=proc.returncode, host_memory=bool(HOST_MEMORY_ERROR.search(err_txt)))
                return {
                    "status": _classify_failure(proc.returncode or 1, err_txt),
                    "tg_tps": 0.0,
                    "agg_tps": 0.0,
                    "pp_tps": 0.0,
                    "elapsed_s": round(time.monotonic() - t0, 1),
                    "error": failure_detail(err_txt, f"server exited {proc.returncode}"),
                }
            try:
                with _response(port, "/health", min(load_deadline, time.monotonic() + 2)) as resp:
                    if json.loads(resp.read()).get("loaded") is True:
                        ready = True
                        break
            except (OSError, http.client.HTTPException, RuntimeError, ValueError):
                pass
            time.sleep(max(0, min(0.5, load_deadline - time.monotonic())))

        if not ready:
            return {"status": "TIMEOUT", "tg_tps": 0.0, "agg_tps": 0.0, "pp_tps": 0.0, "elapsed_s": round(time.monotonic() - t0, 1), "error": "server /health load timeout"}

        # Query served model id
        diagnostics.event("server_ready", load_s=round(time.monotonic() - t0, 3))
        try:
            with _response(port, "/v1/models", min(deadline, time.monotonic() + 10)) as resp:
                model_id = json.loads(resp.read())["data"][0]["id"]
        except TimeoutError:
            raise
        except (OSError, http.client.HTTPException, RuntimeError, ValueError, KeyError, IndexError, TypeError) as exc:
            return {"status": "ERROR", "tg_tps": 0.0, "agg_tps": 0.0, "pp_tps": 0.0, "elapsed_s": round(time.monotonic() - t0, 1), "error": f"model discovery failed: {exc}"}

        coding = use_case.fixtures == "coding"
        detailed = use_case.name == "agents" and use_case.gen_tokens == 128
        lengths = None
        if calibrate:
            try:
                lengths = _calibrate(port, model_id, use_case.prompt_tokens, use_case.reuse,
                                     coding, detailed, min(deadline, time.monotonic() + 10))
            except (OSError, http.client.HTTPException, RuntimeError, ValueError, KeyError, TypeError) as exc:
                _remaining(deadline)
                diagnostics.event("calibration_unavailable", error_type=type(exc).__name__)
        diagnostics.event("prompt_plan", target=use_case.prompt_tokens, calibrated=lengths is not None)

        n_streams = parallel or use_case.parallel
        results: list[dict[str, Any]] = [{} for _ in range(n_streams)]

        def worker(idx: int, wave: int) -> None:
            try:
                messages = _build_messages(use_case.prompt_tokens, use_case.reuse, idx, wave,
                                           coding, detailed, lengths)
                results[idx] = stream_chat(port, model_id, messages, use_case.gen_tokens,
                                           f"basalt-opt-stream-{idx}", deadline, w_start)
            except Exception as exc:
                results[idx] = {"ok": False, "error": str(exc), "error_type": type(exc).__name__}

        wave_aggs: list[float] = []
        wave_meds: list[float] = []
        wave_mins: list[float] = []
        wave_ttfts: list[float] = []
        wave_ttft_mins: list[float] = []
        wave_ttft_maxs: list[float] = []
        wave_hits: list[float] = []
        wave_samples: list[dict[str, float]] = []
        scored_batches = []
        last_ok_count = 0
        waves = []
        fresh_count = max(1, reps)
        offered = accepted = 0
        metrics = EngineMetrics(port, deadline, _response)
        metrics.sample("baseline", 0)
        # One diagnostic replay after all scored batches. Never rank a replay.
        while len(wave_aggs) <= fresh_count:
            replay = len(wave_aggs) == fresh_count
            diagnostics.scoring_batches(not replay)
            wave = fresh_count - 1 if replay else len(wave_aggs)
            results[:] = [{} for _ in range(n_streams)]
            # Each worker needs its own copy of the active forge.log session.
            threads = [threading.Thread(target=copy_context().run, args=(worker, i, wave), daemon=True)
                       for i in range(n_streams)]
            w_start = time.monotonic()
            for th in threads:
                th.start()
            for th in threads:
                th.join(max(0, deadline - time.monotonic()))
            if time.monotonic() >= deadline or any(r.get("error_type") == "TimeoutError" for r in results):
                diagnostics.event("batch_timeout", batch=wave + 1, replay=replay)
                if replay:
                    break
                raise TimeoutError(f"Trial deadline exceeded during batch {wave + 1}")
            w_end = time.monotonic()
            w_wall = max(0.01, w_end - w_start)
            phase = "replay" if replay else "cold" if wave == 0 else "warm"
            engine_stats = metrics.sample(phase, wave + 1)
            ok_streams = [r for r in results if r.get("ok")]
            timing = _stream_timing(ok_streams)
            diagnostics.event("batch", phase=phase, batch=wave + 1, wall_s=w_wall, cap=use_case.gen_tokens,
                              **timing, streams=[{k: v for k, v in r.items() if k not in ("error", "finished_at")}
                                                 for r in results])
            if len(ok_streams) != n_streams:
                if replay:
                    break
                failed = [str(r.get("error", "failed")) for r in results if not r.get("ok")]
                return {
                    "status": "ERROR",
                    "tg_tps": 0.0,
                    "agg_tps": 0.0,
                    "pp_tps": 0.0,
                    "streams_ok": len(ok_streams),
                    "streams_total": n_streams,
                    "elapsed_s": round(time.monotonic() - t0, 1),
                    "error": f"{len(ok_streams)}/{n_streams} streams succeeded: {'; '.join(failed[:3])}",
                }
            stream_samples = [
                {
                    "tps": float(r["tps"]),
                    "tokens": float(r["tokens"]),
                    "wall_s": float(r.get("gen_s", r["wall_s"])),
                }
                for r in ok_streams
            ]
            _, _, stream_rej, stream_reason = validate_measurements(stream_samples, max_ceiling=MAX_PLAUSIBLE_TG_TPS)
            if stream_rej > 0:
                if replay:
                    break
                return {
                    "status": "IMPLAUSIBLE",
                    "tg_tps": 0.0,
                    "agg_tps": 0.0,
                    "pp_tps": 0.0,
                    "elapsed_s": round(time.monotonic() - t0, 1),
                    "error": stream_reason or "implausible stream measurement",
                }
            stream_tps = [float(r["tps"]) for r in ok_streams]
            total_toks = sum(int(r["tokens"]) for r in ok_streams)
            ttfts_ms = [float(r["ttft_s"]) * 1000.0 for r in ok_streams]
            tot_prompt = sum(int(r.get("prompt_tokens", 0) or 0) for r in ok_streams)
            hit = None
            if all(r.get("cached_tokens") is not None and
                   0 <= r["cached_tokens"] <= r["prompt_tokens"] and r["prompt_tokens"] > 0
                   for r in ok_streams):
                hit = 100.0 * sum(r["cached_tokens"] for r in ok_streams) / tot_prompt
            finishes = [r["finished_at"] for r in ok_streams]
            waves.append(dict(phase=phase, **timing, **(engine_stats or {}),
                              completion_min=min(r["tokens"] for r in ok_streams),
                              completion_max=max(r["tokens"] for r in ok_streams),
                              prompt_min=min(r["prompt_tokens"] for r in ok_streams),
                              prompt_max=max(r["prompt_tokens"] for r in ok_streams),
                              tokens=total_toks, wall_s=round(w_wall, 3),
                              finish_gap_ms=round((max(finishes) - min(finishes)) * 1000, 1),
                              agg_tps=round(total_toks / w_wall, 2),
                              tg_tps=round(statistics.median(stream_tps), 2),
                              ttft_ms=round(statistics.median(ttfts_ms), 1),
                              cache_hit_pct=round(hit, 1) if hit is not None else None))
            if replay:
                break
            last_ok_count = len(ok_streams)
            scored_batches.append((w_start, w_end, total_toks))
            for stream in ok_streams:
                values = stream.get("engine_timings", {})
                if 0 <= values.get("draft_n_accepted", -1) <= values.get("draft_n", -1):
                    offered += values["draft_n"]
                    accepted += values["draft_n_accepted"]
            reasoning = sum(int(r.get("reasoning_tokens", 0) or 0) for r in ok_streams)
            wave_aggs.append(total_toks / w_wall)
            wave_samples.append({"tps": total_toks / w_wall, "tokens": float(total_toks), "wall_s": w_wall})
            wave_mins.append(min(stream_tps))
            wave_meds.append(statistics.median(stream_tps))
            wave_ttfts.append(statistics.median(ttfts_ms))
            wave_ttft_mins.append(min(ttfts_ms))
            wave_ttft_maxs.append(max(ttfts_ms))
            if hit is not None:
                wave_hits.append(hit)
            if priority != "service" and len(wave_aggs) == reps and reps >= 2 and _noisy(wave_aggs):
                fresh_count += 2

        agg_med, agg_spread, agg_rej, agg_reason = validate_measurements(
            wave_samples, max_ceiling=MAX_PLAUSIBLE_TG_TPS * max(1, n_streams)
        )
        if agg_med <= 0 or agg_rej > 0:
            return {
                "status": "IMPLAUSIBLE",
                "tg_tps": 0.0,
                "agg_tps": 0.0,
                "pp_tps": 0.0,
                "elapsed_s": round(time.monotonic() - t0, 1),
                "error": agg_reason or "implausible aggregate measurement",
            }
        agg_tps = round(statistics.median(wave_aggs), 2)
        min_s = round(statistics.median(wave_mins), 2)
        med_s = round(statistics.median(wave_meds), 2)
        ttft_ms = round(statistics.median(wave_ttfts), 1)
        ttft_min_ms = round(statistics.median(wave_ttft_mins), 1)
        ttft_max_ms = round(statistics.median(wave_ttft_maxs), 1)
        cache_hit_pct = round(statistics.median(wave_hits), 1) if wave_hits else None
        warnings, warmup = _batch_diagnostics(wave_aggs, agg_spread, waves[-1]["phase"] == "replay", waves)
        if priority == "service":
            warnings = [w for w in warnings if not w.startswith("Aggregate throughput varied")]
            warmup = None
        target = use_case.prompt_tokens
        if calibrate and any(abs(w[k] - target) > target * 0.05 for w in waves
                             if w["phase"] != "replay" for k in ("prompt_min", "prompt_max")):
            warnings.append(f"Actual prompt length differed from the {target:,}-token target by more than 5%.")

        if min_tgs > 0 and min_s < min_tgs:
            return {"status": "SLOW", "tg_tps": med_s, "agg_tps": agg_tps, "min_stream_tps": min_s, "pp_tps": 0.0, "elapsed_s": round(time.monotonic() - t0, 1), "error": f"min_stream_tps {min_s} < {min_tgs}"}

        extra = diagnostics.batch_power(probe, cfg, scored_batches)
        if offered:
            extra["acceptance_pct"] = round(100 * accepted / offered, 2)
        if priority in ("service", "followup", "quality"):
            from .checks import measure_service, quality_checks
            from types import SimpleNamespace
            if priority == "quality":
                extra["quality_version"] = quality_version
                extra["answers"] = quality_checks(port, model_id, int(cfg.get("max_context") or 4096),
                                                  None, trial_deadline=deadline, strict=quality_version == 1)
            else:
                options = SimpleNamespace(duration=5 if priority == "service" else 0,
                                          conversations=4, ttft_target=2, latency_target=10)
                extra["service"] = measure_service(port, model_id, n_streams, options, metrics,
                                                   deadline, service_stages)
            _remaining(deadline)
        return {
            "status": "OK",
            **_server_placement(port, deadline),
            **extra,
            "tg_tps": med_s,
            "agg_tps": agg_tps,
            "valid_reps": len(wave_samples),
            "spread_pct": agg_spread,
            "anomalies": warnings,
            "warmup_note": warmup,
            "min_stream_tps": min_s,
            "ttft_ms": ttft_ms,
            "ttft_spread_pct": _spread_pct(wave_ttfts, ttft_ms),
            "ttft_min_ms": ttft_min_ms,
            "ttft_max_ms": ttft_max_ms,
            "cache_hit_pct": cache_hit_pct,
            "reasoning_tokens": reasoning,
            "waves": waves,
            "gen_tokens": use_case.gen_tokens,
            "prompt_target": target,
            "legacy_prompt": not calibrate,
            "prompt_calibrated": lengths is not None,
            "fixtures": use_case.fixtures,
            "extra_reps": fresh_count - max(1, reps),
            "pp_tps": 0.0,
            "streams_ok": last_ok_count,
            "streams_total": n_streams,
            "context": int(cfg.get("max_context") or probe.gpu_plan.get("max_context") or 8192),
            "elapsed_s": round(time.monotonic() - t0, 2),
            "engine_flags": srv_flags,
        }
    except TimeoutError as exc:
        return dict(status="TIMEOUT", tg_tps=0.0, agg_tps=0.0, pp_tps=0.0,
                    elapsed_s=round(time.monotonic() - t0, 2), error=str(exc))
    finally:
        diagnostics.scoring_batches(False)
        _kill_pg(proc)
        with stderr_f:
            stderr_f.seek(0)
            for line in stderr_f:
                if HOST_MEMORY_ERROR.search(line):
                    raise HostMemoryStop(line.strip())


def probe_context_ceiling(
    bench_bin: str,
    model_path: str,
    base_cfg: dict[str, Any],
    probe: ProbeResult,
    use_case: UseCaseSpec,
    *,
    max_ctx_cap: int = 0,
    max_steps: int = 4,
    timeout_s: int = 300,
) -> dict[str, Any]:
    """Test model-native max context first, then binary-search if it fails."""
    kv = str(base_cfg.get("kv") or (probe.gpu_plan.get("kv") or {}).get("default") or "fp16")
    largest = context_limits(probe, dict(base_cfg, kv=kv))
    model_max = resolve_model_max_context(probe, max_ctx_cap)
    hi = (min(model_max, int(largest.get("starts") or model_max)) // 1024) * 1024
    lo = int(base_cfg.get("max_context") or use_case.ctx_floor or 16384)
    if hi <= lo:
        return {
            "ceiling_ctx": lo,
            "recommended_ctx": lo,
            "tg_tps": 0.0,
            "measured": False,
            "at_model_max": (lo >= model_max),
            "config": dict(base_cfg, max_context=lo),
        }

    small_uc = UseCaseSpec(
        name="ceiling",
        driver="bench",
        fixtures="conv",
        prefill_depths=(min(4096, lo),),
        parallel=1,
        ctx_floor=lo,
        prompt_tokens=512,
        gen_tokens=64,
        reuse=0.0,
        objective="tg_tps",
    )

    # Test hi (up to model native max) directly first
    hi_cfg = dict(base_cfg, max_context=hi)
    hi_res = run_bench_trial(bench_bin, model_path, hi_cfg, probe, small_uc, reps=1, timeout_s=timeout_s)
    check_memory(hi_res)
    if hi_res.get("status") == "OK":
        return {
            "ceiling_ctx": hi,
            "recommended_ctx": hi,
            "tg_tps": float(hi_res.get("tg_tps", 0.0)),
            "measured": True,
            "at_model_max": (hi >= model_max),
            "config": hi_cfg,
        }

    floor_ctx = lo
    best_ctx = lo
    best_tg = 0.0
    best_measured = False
    best_cfg = dict(base_cfg, max_context=lo)

    for _ in range(max_steps):
        if hi - lo < 4096:
            break
        mid = ((lo + hi) // 2 // 1024) * 1024
        if mid <= lo:
            break
        cand = dict(base_cfg, max_context=mid)
        res = run_bench_trial(bench_bin, model_path, cand, probe, small_uc, reps=1, timeout_s=timeout_s)
        check_memory(res)
        status = res.get("status")
        if status == "OK":
            best_ctx = mid
            best_tg = float(res.get("tg_tps", 0.0))
            best_measured = True
            best_cfg = cand
            lo = mid
        elif status == "OOM":
            hi = mid
        else:
            break

    rec = max(floor_ctx, (int(best_ctx * 0.95) // 1024) * 1024)
    rec_cfg = dict(best_cfg, max_context=rec)
    return {
        "ceiling_ctx": best_ctx,
        "recommended_ctx": rec,
        "tg_tps": best_tg,
        "measured": best_measured,
        "at_model_max": False,
        "config": rec_cfg,
    }
