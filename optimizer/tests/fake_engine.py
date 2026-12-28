"""A stand-in for `basalt` and `basalt-bench` that needs no GPU.

It answers the commands the optimizer runs, in the shapes real Basalt uses, and
plays back a script of benchmark results. See test_end_to_end.py for its use.

`install(root, runs)` writes a fake Basalt install and a small model. Each entry
in `runs` answers one benchmark, in order:

    {"decode": 90.2, "prefill": 3408.1}   speeds in tokens per second
    {"exit": 1, "stderr": "..."}          the engine fails with this message
    {"hang": True}                        the engine never finishes

Every command is kept in the install's `calls` folder, so a test can check what
Forge asked for. For a stand-in chat server, use Basalt's own `--mock-engine`.
"""
import json
import os
from pathlib import Path
import shlex
import shutil
import stat
import sys
import time

RECORDED = json.loads((Path(__file__).parent / "fixtures/fake_engine_gemma4.json").read_text(encoding="utf-8"))
SUFFIX = ".cmd" if os.name == "nt" else ""


def install(root, runs):
    """Create the install. Return the paths of the engine, benchmark and model."""
    from tools.model_file import ModelWriter

    root = Path(root)
    (root / "bin").mkdir(parents=True)
    (root / "data").mkdir()
    # Basalt describes its flags in this file. Forge reads their defaults and limits.
    (root / "data/flags.toml").write_text("[engine]\n" + "".join(
        f"{name}.flag = {{{', '.join(f'{key} = {json.dumps(v)}' for key, v in spec.items())}}}\n"
        for name, spec in RECORDED["flag_specs"].items()), encoding="utf-8")
    model = root / "models" / "Gemma-4-12B-it-F8.basalt"
    model.parent.mkdir()
    writer = ModelWriter(str(model))
    writer.add_bytes("meta", json.dumps(RECORDED["pack"]).encode())
    writer.close()
    paths = []
    for name in ("basalt", "basalt-bench"):
        path = root / "bin" / (name + SUFFIX)
        command = [sys.executable, str(Path(__file__).resolve()), str(root), name]
        if os.name == "nt":
            path.write_text("@" + " ".join(f'"{part}"' for part in command) + " %*\n")
        else:
            path.write_text(f'#!/bin/sh\nexec {shlex.join(command)} "$@"\n')
        path.chmod(path.stat().st_mode | stat.S_IXUSR)
        paths.append(path)
    script(root, runs)
    return *paths, model


def script(root, runs):
    """Set the results of the next benchmarks and forget earlier calls."""
    (Path(root) / "runs.json").write_text(json.dumps(runs), encoding="utf-8")
    shutil.rmtree(Path(root) / "calls", ignore_errors=True)
    (Path(root) / "calls").mkdir(exist_ok=True)


def record(root, call):
    # One file per call: Forge runs some commands at the same time. Write it under
    # another name first, so a test never reads half a file.
    path = root / "calls" / f"{time.time_ns()}-{os.getpid()}"
    path.write_text(json.dumps(call), encoding="utf-8")
    path.rename(path.with_suffix(".json"))


def calls(root, name):
    """Arguments of each call to `name` so far, oldest first."""
    paths = sorted((Path(root) / "calls").glob("*.json"))
    found = [json.loads(path.read_text(encoding="utf-8")) for path in paths]
    return [call[1:] for call in found if call[0] == name]


def benchmarks(root):
    return [args for args in calls(root, "basalt-bench") if "--model" in args]


def value(args, flag, default=None):
    return args[args.index(flag) + 1] if flag in args else default


def gpu_plan(plan, args):
    """The recorded plan, with the verdict for the requested context and KV format."""
    memory = plan["memory"]
    kv = value(args, "--kv", memory["kv"])
    context = int(value(args, "--max-context", memory["context"]))
    limit = memory["largest_context"].get(kv, {"starts": 0})["starts"]
    memory.update(kv=kv, context=context)
    if context > limit:
        memory.update(verdict="no", why=f"{context} tokens of {kv} KV do not fit, {limit} do")
    return plan


def bench(root, args):
    run_index = len(benchmarks(root)) - 1
    runs = json.loads((root / "runs.json").read_text(encoding="utf-8"))
    if run_index >= len(runs):
        print("fake basalt-bench: error: no scripted result for this benchmark", file=sys.stderr)
        return 1
    run = runs[run_index]
    if run.get("hang"):
        time.sleep(60)
        return 1
    if run.get("exit"):
        print(run["stderr"], file=sys.stderr)
        return run["exit"]
    print("engine ready in 4.8 s", file=sys.stderr)
    results = []
    for repetition in range(1, int(value(args, "-r", 1)) + 1):
        for fixture in value(args, "-t").split(","):
            print(f"  run {repetition} {fixture:<7} {run['decode']:.1f} tok/s, 1000 tokens", file=sys.stderr)
            results.append({"repetition": repetition, "test": f"tg {fixture}", "tok_s": run["decode"],
                            "tokens": 1000, "decode_ms": 1e6 / run["decode"], "acceptance_pct": 49.4,
                            "drafted": 1000 if value(args, "--spec") != "0" else 0,
                            "accepted": 494 if value(args, "--spec") != "0" else 0, "windows": 506,
                            "ms_per_window": 36.9, "sm_mhz_after": 2790})
        for depth in map(int, value(args, "-p").split(",")):
            print(f"  run {repetition} pp{depth} {depth} tokens, {run['prefill']:.0f} t/s engine, "
                  f"{run['prefill']:.0f} t/s wall", file=sys.stderr)
            results.append({"repetition": repetition, "test": f"pp{depth}", "depth_tokens": depth,
                            "prompt_tokens": depth, "wall_s": depth / run["prefill"],
                            "engine_tok_s": run["prefill"], "sm_mhz_after": 2790})
    print(json.dumps({"engine_info": {"spill_bytes": "0", "spill_experts": "0"}, "results": results}))
    return 0


def main(root, name, *args):
    root = Path(root)
    record(root, [name, *args])
    if name == "basalt-bench":
        if args == ("--hardware",):
            print("\n".join(RECORDED["hardware"]))
            return 0
        return bench(root, args)
    if args == ("--version",):
        print(RECORDED["version"])
    elif args == ("doctor", "--json"):
        print(json.dumps(RECORDED["doctor"]))
    elif args == ("--list-flags",):
        print("\n".join(RECORDED["flags"]))
    elif "--gpu-plan" in args:
        print(json.dumps(gpu_plan(RECORDED["gpu_plan"], args)))
    elif args[:2] == ("config", "check"):
        json.loads(Path(args[2]).read_text(encoding="utf-8"))
    else:
        print(f"fake basalt: error: unexpected command: {' '.join(args)}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
