"""Crash-safe JSONL trial ledger and resume state for basalt-optimize."""
from __future__ import annotations

import hashlib
import json
import os
import tempfile
import time
from contextlib import suppress
from dataclasses import asdict
from pathlib import Path
from typing import Any

from tools.model_file import ModelFile
from . import diagnostics


def _digest(obj: Any) -> str:
    data = json.dumps(obj, sort_keys=True, allow_nan=False).encode()
    return hashlib.sha256(data).hexdigest()


def _stat(path: Path) -> tuple[int, ...]:
    s = path.stat()
    return s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns


class MeasurementCache:
    """Opt-in, short-lived local cache of successful driver measurements.

    One atomic JSON file per hash prefix caps storage at 256 records. A slot
    collision just evicts the older record. Verify the entire key on reads.
    """

    TTL = 30 * 60

    def __init__(self, directory, repo_root, engine_bin, bench_bin, model, probe, *, enabled=False):
        self.directory = Path(directory)
        self.enabled = enabled
        self.fingerprint = None
        try:
            # Each part's 64 KiB header includes section digests. Use those
            # and OS file identities instead of scanning multi-GB weights.
            parts = [Path(p) for p in ModelFile(str(model)).parts]
            bench_data = Path(repo_root) / "data" / "bench"
            files = [Path(engine_bin), Path(bench_bin), *parts, *sorted(bench_data.rglob("*.ids")),
                     *sorted((Path(repo_root) / "serve").rglob("*.py"))]
            self.files = {path: _stat(path) for path in files}
            identities = []
            for path, stat in self.files.items():
                with path.open("rb") as stream:
                    if path in parts:
                        digest = hashlib.sha256(stream.read(65536)).hexdigest()
                    else:
                        digest = hashlib.file_digest(stream, "sha256").hexdigest()
                identities.append((str(path.resolve()), stat, digest))

            hw = asdict(probe.hardware)
            # Bandwidth is sampled anew on each launch. Availability is
            # checked by the fit pruner before the caller reuses a result.
            hw.pop("ram_gbps")
            hw.pop("ram_available_mib")
            for gpu in hw["gpus"]:
                gpu.pop("h2d_gbps")
                gpu.pop("free_vram_mib")
            self.fingerprint = _digest({
                "files": identities,
                "hardware": hw,
                "profile": asdict(probe.profile),
                "pack": asdict(probe.pack),
                "supported": sorted(probe.supported_flags),
                "metadata": probe.flag_specs,
                "environment": {k: v for k, v in os.environ.items()
                                if k.startswith(("BASALT_", "CUDA_", "NVIDIA_", "OMP_"))},
                "source": [hashlib.sha256(Path(__file__).with_name(name).read_bytes()).hexdigest()
                           for name in ("drivers.py", "factors.py", "state.py", "checks.py")],
            })
        except (AttributeError, OSError, TypeError, ValueError):
            # An incomplete identity must never match another incomplete one.
            self.enabled = False

    def _slot(self, ckey, uc):
        if not self.enabled or any(_stat(path) != stat for path, stat in self.files.items()):
            return None
        key = _digest([self.fingerprint, ckey, asdict(uc)])
        return key, self.directory / f"measurement-{key[:2]}.json"

    @staticmethod
    def _usable(result, uc):
        if not isinstance(result, dict) or result.get("status") != "OK" or result.get("anomalies"):
            return False
        if result.keys() & {"cached", "config", "trial_id", "config_key", "event", "use_case", "ts"}:
            return False
        fields = ["tg_tps", "context", uc.objective]
        if uc.driver == "bench":
            fields.append("pp_tps")
        elif not result.get("streams_ok") or result["streams_ok"] != result.get("streams_total"):
            return False
        return all(result.get(k, 0) > 0 for k in fields) and result.get("elapsed_s", -1) >= 0

    def get(self, ckey, uc):
        try:
            slot = self._slot(ckey, uc)
            if slot is None:
                return None
            key, path = slot
            if path.stat().st_size > 65536:
                return None
            doc = json.loads(path.read_bytes())
            ts, result = doc["ts"], doc["result"]
            if (0 <= time.time() - ts < self.TTL and doc["digest"] == _digest([key, ts, result])
                    and self._usable(result, uc)):
                return {**result, "cached": True, "cached_at": ts,
                        "measured_elapsed_s": result["elapsed_s"], "elapsed_s": 0.0}
        except (OSError, ValueError, KeyError, TypeError, RecursionError, OverflowError):
            pass
        return None

    def put(self, ckey, uc, result):
        tmp = None
        try:
            slot = self._slot(ckey, uc)
            if slot is None or not self._usable(result, uc):
                return
            key, path = slot
            ts = time.time()
            doc = {"ts": ts, "result": result, "digest": _digest([key, ts, result])}
            self.directory.mkdir(mode=0o700, parents=True, exist_ok=True)
            with tempfile.NamedTemporaryFile(mode="w", dir=self.directory, delete=False) as f:
                tmp = Path(f.name)
                json.dump(doc, f)
                f.flush()
                os.fsync(f.fileno())
            tmp.replace(path)
        except (OSError, ValueError, TypeError):
            pass  # A cache write failure must not lose a completed trial.
        finally:
            if tmp:
                with suppress(OSError):
                    tmp.unlink()


class TrialLedger:
    """Append-only JSONL ledger that records PENDING before execution and RESULT after."""

    def __init__(self, out_dir: str | Path) -> None:
        self.out_dir = Path(out_dir)
        self.out_dir.mkdir(parents=True, exist_ok=True)
        self.ledger_path = self.out_dir / "trials.jsonl"
        self._trials: dict[str, dict[str, Any]] = {}
        self._load()

    def _load(self) -> None:
        if not self.ledger_path.is_file():
            return
        pending: dict[str, dict[str, Any]] = {}
        for line in self.ledger_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                ev = json.loads(line)
            except (ValueError, RecursionError):
                continue
            if not isinstance(ev, dict) or not isinstance(ev.get("trial_id"), str) or not ev["trial_id"]:
                continue
            event_type = ev.get("event")
            if event_type in ("ORDERED_PENDING", "ORDERED_RESULT"):
                event_type = ev["event"] = event_type.removeprefix("ORDERED_")
            key = ev.get("config_key")
            if not isinstance(key, str) or not key:
                continue
            if event_type == "PENDING":
                pending[key] = ev
            elif event_type == "RESULT" and isinstance(ev.get("status"), str):
                pending.pop(key, None)
                self._trials[key] = ev

        for key, ev in pending.items():
            self._trials[key] = {
                "event": "RESULT",
                "trial_id": ev.get("trial_id", ""),
                "config_key": key,
                "config": ev.get("config", {}),
                "identity": ev.get("identity"),
                "status": "CRASHED_PREV",
                "tg_tps": 0.0,
                "pp_tps": 0.0,
                "error": "previous run did not complete (crash/reboot/kill)",
                "ts": ev.get("ts", 0.0),
            }

    def _append(self, payload: dict[str, Any]) -> None:
        # Older readers ignore event types they cannot replay faithfully.
        if hasattr(self, "identity"):
            payload["identity"] = self.identity
        if (payload.get("config") or {}).get("gpu_order") == "reverse":
            payload = dict(payload, event="ORDERED_" + payload["event"])
        with self.ledger_path.open("a+b") as f:
            # A killed writer can leave an unterminated line. Preserve the
            # original bytes and start the next event on its own line.
            if f.tell():
                f.seek(-1, os.SEEK_END)
                if f.read(1) != b"\n":
                    f.write(b"\n")
            f.write(json.dumps(payload).encode() + b"\n")
            f.flush()
            os.fsync(f.fileno())

    def record_pending(self, trial_id: str, config_key: str, config: dict[str, Any], retry_reason: str = "") -> None:
        self._append(
            {
                "event": "PENDING",
                **({"retry_reason": retry_reason} if retry_reason else {}),
                "trial_id": trial_id,
                "config_key": config_key,
                "config": config,
                "ts": time.time(),
            }
        )

    def record_result(self, result: dict[str, Any]) -> None:
        diagnostics.event("trial_end", **{k: result[k] for k in (
            "trial_id", "status", "use_case", "cached", "elapsed_s", "context", "tg_tps", "pp_tps",
            "agg_tps", "spread_pct", "valid_reps", "extra_reps", "ttft_ms", "cache_hit_pct",
            "ram_experts_mib", "spill_bytes", "anomalies", "warmup_note") if k in result})
        payload = {"event": "RESULT", "ts": time.time(), **result}
        self._append(payload)
        self._trials[str(result["config_key"])] = payload

    def record_picks(self, use_case: str, metric_key: str, picks: dict[str, Any]) -> None:
        self._append(
            {
                "event": "PICKS",
                "ts": time.time(),
                "use_case": use_case,
                "metric": metric_key,
                "picks": picks,
            }
        )

    def get(self, config_key: str) -> dict[str, Any] | None:
        return self._trials.get(config_key)

    def all_results(self) -> list[dict[str, Any]]:
        return list(self._trials.values())

    def save_json(self, name: str, data: Any) -> Path:
        p = self.out_dir / name
        tmp = None
        try:
            with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=p.parent, delete=False) as f:
                tmp = Path(f.name)
                json.dump(data, f, indent=2, allow_nan=False)
                f.write("\n")
                f.flush()
                os.fsync(f.fileno())
            tmp.replace(p)
        finally:
            if tmp is not None:
                tmp.unlink(missing_ok=True)
        return p
