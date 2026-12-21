"""Check text and, when enabled, image input on a saved Basalt profile."""
from __future__ import annotations

import argparse
import base64
import http.client
import math
import json
import signal
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path
from typing import Any

from tools.optimize import diagnostics
from tools.optimize.checks import quality_checks, sustained
from tools.optimize.engine_metrics import EngineMetrics
from tools.optimize.drivers import (
    _classify_failure, _free_port, _kill_pg, _response, _spawn_server, failure_detail, stream_chat, watch_forge,
)

PROMPTS: tuple[tuple[str, str], ...] = (
    ("Code", "Write a Python function that checks if a word is a palindrome."),
    ("Prose", "Write a short paragraph about why a clean desk helps focus."),
    ("Chat", "Give three short tips for keeping a houseplant healthy."),
)
MAX_TOKENS = 128
LOAD_TIMEOUT_S = 180.0
REQUEST_TIMEOUT_S = 120.0


def _image_prompt() -> list[dict[str, Any]]:
    # A small RGB test pattern in the same PNG format as Basalt's serve_soak.
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", 96, 96, 8, 2, 0, 0, 0)
    rows = (b"\x00" + b"\xff\x00\x00" * 48 + b"\x00\x00\xff" * 48) * 96
    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
           + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
    url = "data:image/png;base64," + base64.b64encode(png).decode("ascii")
    return [{"type": "image_url", "image_url": {"url": url}},
            {"type": "text", "text": "Describe the two halves of this image in one sentence."}]


def _stream_prompt(
    port: int,
    model_id: str,
    name: str,
    prompt: str | list[dict[str, Any]],
    max_tokens: int = MAX_TOKENS,
    timeout_s: float = REQUEST_TIMEOUT_S,
) -> dict[str, Any]:
    try:
        sample = stream_chat(port, model_id, [{"role": "user", "content": prompt}], max_tokens,
                             f"basalt-forge-verify-{name.lower()}", time.monotonic() + timeout_s)
    except (ValueError, RuntimeError, OSError, http.client.HTTPException) as exc:
        raise RuntimeError(f"{name} request failed: {exc}") from exc
    if sample.get("engine_timings"):
        diagnostics.event("verify_timings", name=name, **sample["engine_timings"])
    return {
        "name": name,
        "tokens": sample["tokens"],
        "ttft_ms": round(sample["ttft_s"] * 1000, 1),
        "decode_tps": round(sample["tps"], 2),
        "decode_s": round(sample["gen_s"], 3),
        "wall_s": round(sample["wall_s"], 2),
        "reasoning_tokens": sample["reasoning_tokens"],
    }


def _warmup(port: int, model_id: str, timeout_s: float = 60.0) -> None:
    body = {
        "model": model_id,
        "messages": [{"role": "user", "content": "Reply with one short word."}],
        "max_tokens": 8,
        "temperature": 0.0,
        "reasoning_effort": "none",
    }
    try:
        with _response(port, "/v1/chat/completions", time.monotonic() + timeout_s, body) as resp:
            resp.read()
    except (OSError, http.client.HTTPException, RuntimeError, ValueError):
        pass


def _wait_ready(proc: subprocess.Popen[str], port: int, timeout_s: float) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"the server exited with code {proc.returncode}")
        try:
            with _response(port, "/health", min(deadline, time.monotonic() + 2)) as resp:
                if json.loads(resp.read()).get("loaded") is True:
                    return
        except (OSError, http.client.HTTPException, RuntimeError, ValueError):
            pass
        time.sleep(max(0, min(0.5, deadline - time.monotonic())))
    raise RuntimeError("the server did not finish loading in time")


def _model_id(port: int) -> str:
    with _response(port, "/v1/models", time.monotonic() + 10) as resp:
        models = json.loads(resp.read())
        return str(models["data"][0]["id"])


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--basalt-root", required=True)
    ap.add_argument("--config", required=True)
    ap.add_argument("--log-dir")
    ap.add_argument("--max-tokens", type=int, default=MAX_TOKENS)
    ap.add_argument("--load-timeout", type=float, default=LOAD_TIMEOUT_S)
    ap.add_argument("--quality", action="store_true", help="Check fixed answers and tool arguments")
    ap.add_argument("--sustained", action="store_true", help="Run staggered two-turn conversations")
    ap.add_argument("--conversations", type=int, default=4, help="Minimum conversations per concurrency level")
    ap.add_argument("--duration", type=float, default=10, help="Seconds to sustain each load, 0 for a fixed count")
    ap.add_argument("--ttft-target", type=float, default=2, help="First token target in seconds")
    ap.add_argument("--latency-target", type=float, default=10, help="End-to-end target in seconds")
    ap.add_argument("--stage-timeout", type=float, default=120, help="Seconds per concurrency level")
    args = ap.parse_args(argv)
    if not 0 <= args.duration < args.stage_timeout:
        ap.error("Duration must be nonnegative and shorter than the stage timeout.")
    if not 1 <= args.conversations <= 1000 or any(not math.isfinite(v) or v <= 0 for v in
            (args.ttft_target, args.latency_target, args.stage_timeout, args.load_timeout)):
        ap.error("Use 1–1000 conversations and positive finite time limits.")
    with diagnostics.session(args.log_dir, mode="verify", cap=args.max_tokens):
        code = _verify(args)
        diagnostics.event("exit", code=code)
        return code


def _verify(args):

    def _stop(signum: int, _frame: Any) -> None:
        raise SystemExit(128 + signum)

    for sig in (signal.SIGINT, signal.SIGTERM):
        try:
            signal.signal(sig, _stop)
        except (ValueError, OSError):
            pass

    config = Path(args.config)
    try:
        document = json.loads(config.read_text(encoding="utf-8-sig"))
        report = _run_profile(args, config, document=document)
        if args.quality:
            _compare_quality(args, config, document, report)
        if args.quality or args.sustained:
            report["needs_review"] = (
                any(row["status"] != "passed" or row.get("baseline", "passed") != "passed"
                    for row in report.get("quality", []))
                or any(row["unstarted"] or row["within_targets"] < row["attempted"]
                       for row in report.get("service", []))
            )
        print(json.dumps(report))
        return 0
    except Exception as exc:
        diagnostics.event("verify_failure", error_type=type(exc).__name__)
        print(json.dumps({"ok": False, "error": str(exc)}))
        return 1


def _compare_quality(args, config, document, report):
    """Compare the same fixed checks after releasing the candidate's GPUs."""
    removed = set()
    for section in (document.get("engine", {}), document["models"][0]):
        for key in ("route-prior", "route-tail-skip", "relaxed-drafting"):
            if key in section and section[key] not in (False, None, "off", "false"):
                removed.add(key)
                del section[key]
    if not removed:
        return
    report["lossy_settings"] = sorted(removed)
    diagnostics.event("quality_baseline", removed=sorted(removed))
    baseline = {}
    path = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=config.parent,
                                         suffix=".json", delete=False) as fp:
            path = Path(fp.name)
            json.dump(document, fp)
        result = _run_profile(args, path, baseline=True)
        if result["model"] == report["model"]:
            baseline = {r["name"]: r for r in result["quality"]}
    except (OSError, RuntimeError, ValueError, http.client.HTTPException) as exc:
        diagnostics.event("baseline_failure", error_type=type(exc).__name__)
    finally:
        if path is not None:
            path.unlink(missing_ok=True)
    for check in report["quality"]:
        ref = baseline.get(check["name"], {})
        matched = ref.get("prompt_tokens") == check.get("prompt_tokens")
        check["baseline"] = ref.get("status", "unavailable") if matched else "unavailable"
        if "unavailable" in (check["status"], check["baseline"]):
            check["comparison"] = "inconclusive"
        elif check["status"] == check["baseline"]:
            check["comparison"] = "unchanged"
        else:
            check["comparison"] = "regression" if check["baseline"] == "passed" else "improvement"
        diagnostics.event("quality_comparison", **check)


def _run_profile(args, config, baseline=False, document=None):
    root = Path(args.basalt_root)
    ext = ".exe" if sys.platform == "win32" else ""
    engine = root / "bin" / f"basalt{ext}"
    stderr_f = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    proc: subprocess.Popen[str] | None = None
    try:
        if not engine.is_file():
            raise RuntimeError(f"missing Basalt engine: {engine}")
        if not config.is_file():
            raise RuntimeError(f"missing saved profile: {config}")
        if document is None:
            document = json.loads(config.read_text(encoding="utf-8-sig"))
        model = document["models"][0]
        vision = str(model.get("vision") or "off").lower() != "off"
        port = _free_port()
        cmd = [
            str(engine),
            "serve",
            "--config",
            str(config),
            "--totals-file",
            "off",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
        ]
        watch_forge()
        try:
            proc = _spawn_server(cmd, stderr_f)
        except OSError as exc:
            raise RuntimeError(str(exc)) from exc
        try:
            _wait_ready(proc, port, args.load_timeout)
        except RuntimeError:
            stderr_f.seek(0)
            err_txt = stderr_f.read()
            last = failure_detail(err_txt, "")
            status = _classify_failure(proc.returncode or 1, err_txt)
            raise RuntimeError(f"server failed to start ({status}): {last or 'no output'}") from None
        model_id = _model_id(port)
        diagnostics.event("verify_ready", vision=vision)
        _warmup(port, model_id)
        metrics = EngineMetrics(port, float("inf"), _response)
        metrics.sample("baseline", 0)
        prompts = []
        checks = [] if baseline else list(PROMPTS)
        if vision and not baseline:
            checks.append(("Image", _image_prompt()))
        for i, (name, prompt) in enumerate(checks, 1):
            try:
                prompts.append(_stream_prompt(port, model_id, name, prompt, max_tokens=args.max_tokens))
            except (RuntimeError, OSError, http.client.HTTPException) as exc:
                if name == "Image":
                    raise RuntimeError(f"Image check failed: {exc}") from exc
                raise
            finally:
                metrics.sample(name, i)
            diagnostics.event("verify_prompt", **prompts[-1])
        report = dict(ok=True, model=model_id, prompts=prompts)
        if args.sustained and not baseline:
            slots = max(1, int(model.get("max-running") or 1))
            report["service"] = sustained(port, model_id, slots, args, metrics)
        if args.quality:
            context = int(model.get("max-context") or 4096)
            report["quality"] = quality_checks(port, model_id, context, _image_prompt() if vision else None)
            metrics.sample("quality", 0)
        return report
    finally:
        if proc is not None:
            _kill_pg(proc)
        stderr_f.close()


if __name__ == "__main__":
    sys.exit(main())
