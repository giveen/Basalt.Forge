"""Check text and, when enabled, image input on a saved Basalt profile."""
from __future__ import annotations

import argparse
import base64
import http.client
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
from tools.optimize.drivers import failure_detail, _classify_failure, _free_port, _kill_pg, _spawn_server, decode_rate, watch_forge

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
    body = json.dumps({
        "model": model_id,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "reasoning_effort": "none",
        "stream": True,
        "stream_options": {"include_usage": True},
    })
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout_s)
    started = time.monotonic()
    ttft = 0.0
    chunks = 0
    comp_toks = 0
    reasoning_toks = 0
    try:
        conn.request(
            "POST",
            "/v1/chat/completions",
            body,
            {"Content-Type": "application/json", "X-Session-Id": f"basalt-forge-verify-{name.lower()}"},
        )
        resp = conn.getresponse()
        if resp.status != 200:
            detail = resp.read().decode("utf-8", errors="replace").strip()[:300]
            raise RuntimeError(f"HTTP {resp.status} from /v1/chat/completions: {detail}")
        for raw in resp:
            line = raw.decode("utf-8", errors="replace").strip()
            if not line.startswith("data:"):
                continue
            data = line[5:].strip()
            if data == "[DONE]":
                break
            try:
                event = json.loads(data)
            except ValueError:
                continue
            if event.get("error"):
                raise RuntimeError(f"{name} request failed: {str(event['error'])[:300]}")
            if event.get("usage"):
                usage = event["usage"]
                comp_toks = int(usage.get("completion_tokens") or comp_toks)
                ctd = usage.get("completion_tokens_details") or {}
                reasoning_toks = int(ctd.get("reasoning_tokens") or reasoning_toks)
            for choice in event.get("choices") or []:
                delta = choice.get("delta") or {}
                if delta.get("content") or delta.get("reasoning_content"):
                    if ttft == 0.0:
                        ttft = time.monotonic() - started
                    chunks += 1
        wall = time.monotonic() - started
    finally:
        conn.close()
    tokens = comp_toks if comp_toks > 0 else chunks
    if ttft <= 0.0 or chunks == 0:
        raise RuntimeError("the server returned no streamed tokens")
    if tokens <= 1:
        raise RuntimeError(f"the server returned {tokens} token(s)")
    tps, decode_s = decode_rate(tokens, ttft, wall)
    return {
        "name": name,
        "tokens": tokens,
        "ttft_ms": round(ttft * 1000.0, 1),
        "decode_tps": round(tps, 2),
        "decode_s": round(decode_s, 3),
        "wall_s": round(wall, 2),
        "reasoning_tokens": reasoning_toks,
    }


def _warmup(port: int, model_id: str, timeout_s: float = 60.0) -> None:
    body = json.dumps({
        "model": model_id,
        "messages": [{"role": "user", "content": "Reply with one short word."}],
        "max_tokens": 8,
        "temperature": 0.0,
        "reasoning_effort": "none",
    })
    try:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=min(60.0, timeout_s))
        conn.request("POST", "/v1/chat/completions", body, {"Content-Type": "application/json"})
        conn.getresponse().read()
        conn.close()
    except (OSError, http.client.HTTPException, ValueError):
        pass


def _wait_ready(proc: subprocess.Popen[str], port: int, timeout_s: float) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"the server exited with code {proc.returncode}")
        try:
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=2)
            conn.request("GET", "/health")
            resp = conn.getresponse()
            body = resp.read().decode("utf-8", errors="replace")
            conn.close()
            if resp.status == 200 and json.loads(body).get("loaded") is True:
                return
        except (OSError, http.client.HTTPException, json.JSONDecodeError, ValueError):
            pass
        time.sleep(0.5)
    raise RuntimeError("the server did not finish loading in time")


def _model_id(port: int) -> str:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        conn.request("GET", "/v1/models")
        resp = conn.getresponse()
        body = resp.read().decode("utf-8", errors="replace")
        if resp.status != 200:
            raise RuntimeError(f"HTTP {resp.status} from /v1/models")
        models = json.loads(body)
        return str(models["data"][0]["id"])
    finally:
        conn.close()


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--basalt-root", required=True)
    ap.add_argument("--config", required=True)
    ap.add_argument("--log-dir")
    ap.add_argument("--max-tokens", type=int, default=MAX_TOKENS)
    ap.add_argument("--load-timeout", type=float, default=LOAD_TIMEOUT_S)
    args = ap.parse_args(argv)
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

    root = Path(args.basalt_root)
    config = Path(args.config)
    ext = ".exe" if sys.platform == "win32" else ""
    engine = root / "bin" / f"basalt{ext}"
    stderr_f = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    proc: subprocess.Popen[str] | None = None
    try:
        if not engine.is_file():
            raise RuntimeError(f"missing Basalt engine: {engine}")
        if not config.is_file():
            raise RuntimeError(f"missing saved profile: {config}")
        model = json.loads(config.read_text(encoding="utf-8-sig"))["models"][0]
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
        prompts = []
        for name, prompt in PROMPTS:
            prompts.append(_stream_prompt(port, model_id, name, prompt, max_tokens=args.max_tokens))
            diagnostics.event("verify_prompt", **prompts[-1])
        if vision:
            try:
                prompts.append(_stream_prompt(port, model_id, "Image", _image_prompt(), max_tokens=args.max_tokens))
                diagnostics.event("verify_prompt", **prompts[-1])
            except (RuntimeError, OSError, http.client.HTTPException) as exc:
                raise RuntimeError(f"Image check failed: {exc}") from exc
        print(json.dumps({"ok": True, "model": model_id, "prompts": prompts}))
        return 0
    except Exception as exc:
        diagnostics.event("verify_failure", error_type=type(exc).__name__)
        print(json.dumps({"ok": False, "error": str(exc)}))
        return 1
    finally:
        if proc is not None:
            _kill_pg(proc)
        stderr_f.close()


if __name__ == "__main__":
    sys.exit(main())
