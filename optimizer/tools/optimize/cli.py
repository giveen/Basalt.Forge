"""CLI orchestrator and --selftest for basalt-optimize."""
from __future__ import annotations

import argparse
import json
import math
import re
import socket
import subprocess
import sys
import tempfile
import time
from dataclasses import asdict, replace
from pathlib import Path
from typing import Any
from urllib.parse import quote

from . import diagnostics
from .baselines import community_source, comparable_reference, match_baseline
from .doe import (
    ARRAYS,
    MainEffect,
    MorrisEffect,
    analyze_morris,
    detect_out_of_bounds,
    generate_morris_design,
    meets_targets,
    narrow_factors,
    select_orthogonal_array,
    taguchi_main_effects,
    verify_orthogonality,
)
from .drivers import HOST_MEMORY_ERROR, probe_context_ceiling, run_bench_trial, run_server_trial, validate_measurements
from .factors import (
    USE_CASES,
    Factor,
    FitCache,
    build_factor_space,
    config_key,
    config_to_basalt_config,
    config_to_engine_flags,
    config_to_server_flags,
    prefer_direct,
    recommend_instant_config,
    shared_context,
    resolve_model_max_context,
)
from .probe import context_limits, get_largest_context, mode_plan, probe_system, probe_system_summary
from .report import (
    build_result_view,
    describe_selection,
    format_terminal_report,
    profile_candidates,
    select_picks,
    select_retry_targets,
    write_basalt_config,
    write_html_report,
)
from .state import MeasurementCache, TrialLedger


def _parse_kv_pairs(items: list[str]) -> dict[str, list[Any]]:
    out: dict[str, list[Any]] = {}
    for item in items:
        if "=" not in item:
            continue
        k, v = item.split("=", 1)
        vals: list[Any] = []
        for raw in v.split(","):
            raw = raw.strip()
            low = raw.lower()
            if low == "true":
                vals.append(True)
                continue
            if low == "false":
                vals.append(False)
                continue
            try:
                vals.append(int(raw))
            except ValueError:
                try:
                    vals.append(float(raw))
                except ValueError:
                    vals.append(raw)
        out[k.strip()] = vals
    return out


def _parse_pins(items: list[str]) -> dict[str, Any]:
    parsed = _parse_kv_pairs(items)
    pins = {k: v[0] for k, v in parsed.items() if v}
    for item in items:
        name, sep, value = item.partition("=")
        if sep and name.strip() == "gpu_share":
            pins["gpu_share"] = value.strip()
    return pins


def _apply_vision(cfg, probe, args):
    if cfg.get("source") == "saved":
        return cfg
    if args.no_vision:
        return {k: v for k, v in cfg.items() if k not in ("vision", "media_cache")}
    if probe.pack.has_vision and "vision" not in cfg:
        return {"media_cache": True, **cfg, "vision": "dynamic"}
    return cfg


def _apply_pins(cfg: dict[str, Any], pins: dict[str, Any], probe=None) -> dict[str, Any]:
    out = dict(cfg)
    for k, v in pins.items():
        if k == "kv_pool" and v is True:
            v = "on"
        out[k] = v
    if probe and "ple_io" in out and "ple_io" not in pins and prefer_direct(probe, out):
        out["ple_io"] = "direct"
    return out


def _run_selftest() -> int:
    # 1. Taguchi OA orthogonality
    for name, (_, builder) in ARRAYS.items():
        mat = builder()
        if not verify_orthogonality(mat):
            print(f"selftest FAIL: {name} failed orthogonality", file=sys.stderr)
            return 1

    # 2. Measurement validity filter
    med, spread, rej, _ = validate_measurements([
        {"tps": 100.0, "tokens": 200, "wall_s": 2.0},
        {"tps": 104.0, "tokens": 200, "wall_s": 1.92},
        {"tps": 999999.0, "tokens": 200, "wall_s": 0.001},
    ])
    if med != 102.0 or rej != 1:
        print(f"selftest FAIL: validate_measurements med={med} rej={rej}", file=sys.stderr)
        return 1

    # 3. Crash-safe ledger resume
    with tempfile.TemporaryDirectory() as td:
        led = TrialLedger(td)
        led.record_pending("t1", "k1", {"kv": "int8"})
        led2 = TrialLedger(td)
        res = led2.get("k1")
        if not res or res.get("status") != "CRASHED_PREV":
            print(f"selftest FAIL: ledger resume got {res}", file=sys.stderr)
            return 1

    # 4. Synthetic Factor + OA selection
    f_list = [Factor("a", [1, 2, 3]), Factor("b", [10, 20, 30]), Factor("c", ["x", "y", "z"])]
    oa, cfgs = select_orthogonal_array(f_list)
    if oa != "L9" or len(cfgs) != 9:
        print(f"selftest FAIL: select_orthogonal_array got {oa} len={len(cfgs)}", file=sys.stderr)
        return 1

    print("basalt-optimize selftest: ok")
    return 0


def discover_models(search_dirs: list[Path]) -> list[Path]:
    """Find .basalt packs (including -01.basalt, skipping -02.basalt+ continuations)."""
    found: list[Path] = []
    seen: set[Path] = set()
    part_re = re.compile(r"-(\d{2})\.basalt$", re.IGNORECASE)
    for d in search_dirs:
        if not d.is_dir():
            continue
        for p in sorted(d.rglob("*.basalt")):
            if len(p.relative_to(d).parts) > 3:
                continue
            m = part_re.search(p.name)
            if m and m.group(1) != "01":
                continue
            rp = p.resolve()
            if rp not in seen:
                seen.add(rp)
                found.append(rp)
    return found


def _pick_model_interactive(models: list[Path]) -> Path:
    print("Found multiple .basalt models:")
    for i, m in enumerate(models, 1):
        print(f"  [{i}] {m.name} ({m.parent})")
    ans = input(f"Select model [1-{len(models)}] (default 1): ").strip()
    if not ans:
        return models[0]
    try:
        idx = int(ans)
        if 1 <= idx <= len(models):
            return models[idx - 1]
    except ValueError:
        pass
    return models[0]


def _validate_config(engine_bin: str, cfg_path: Path) -> bool:
    try:
        p = subprocess.run([engine_bin, "config", "check", str(cfg_path), "--python", sys.executable],
                           capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired) as exc:
        print(f"warning: config check failed for {cfg_path}: {exc}", file=sys.stderr)
        return False
    if p.returncode != 0:
        print(f"warning: config check failed for {cfg_path}: {p.stderr.strip() or p.stdout.strip()}", file=sys.stderr)
        return False
    return True


def _profile_port(requested=0):
    with socket.socket() as sock:
        try:
            sock.bind(("127.0.0.1", requested or 8080))
        except OSError:
            if requested:
                raise
            sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def _publish_config(engine_bin, destination, cfg, model_path, probe, port=0, errors=None):
    """Keep any previous profile intact until Basalt accepts its replacement."""
    target = Path(destination)
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=target.parent, suffix=".json", delete=False) as f:
        staged = Path(f.name)
    try:
        try:
            selected = _profile_port(port)
        except OSError as exc:
            message = f"Cannot use serving port {port or 'auto'}: {exc}"
            if errors is not None:
                errors.append(message)
            print(message, file=sys.stderr)
            return None
        write_basalt_config(staged, {**cfg, "serve_port": selected}, model_path, probe)
        if not _validate_config(engine_bin, staged):
            return None
        staged.replace(target)
        return target
    finally:
        staged.unlink(missing_ok=True)


def _build_anchor(
    factors: list[Factor],
    pins: dict[str, Any],
    baseline: Any,
    inst_seed: dict[str, Any],
    probe: Any,
    uc: Any,
    max_ctx_cap: int,
) -> dict[str, Any]:
    """Build the anchor config shared by --plan-only and --run."""
    anchor: dict[str, Any] = {}
    for f in factors:
        if f.name in pins:
            anchor[f.name] = pins[f.name]
        elif (f.name == "gpu_topology" and "single" in f.levels
              and (mode_plan(probe, "single").get("memory") or {}).get("verdict") == "fits"):
            anchor[f.name] = "single"
        elif (f.name, f.levels[0]) in (("pool_affinity", "default"), ("draft_experts", "auto")):
            # Omission lets Basalt adapt worker counts and draft slots to the machine.
            anchor[f.name] = f.levels[0]
        elif f.name in baseline.anchor_config and baseline.anchor_config[f.name] in f.levels:
            anchor[f.name] = baseline.anchor_config[f.name]
        elif f.name in inst_seed and inst_seed[f.name] in f.levels:
            anchor[f.name] = inst_seed[f.name]
        else:
            spec_def = (probe.flag_specs.get(f.name.replace("_", "-")) or {}).get("default")
            if spec_def is not None and spec_def in f.levels:
                anchor[f.name] = spec_def
            else:
                anchor[f.name] = f.levels[0]
    if uc.name == "max-context":
        model_max = resolve_model_max_context(probe, max_ctx_cap)
        largest = get_largest_context(mode_plan(probe, pins.get("gpu_topology", anchor.get("gpu_topology", "single"))))
        kv_f = next((f for f in factors if f.name == "kv"), None)
        if kv_f and "kv" not in pins:
            best_kv = max(kv_f.levels, key=lambda k: int((largest.get(str(k)) or {}).get("starts", 0) or 0))
            anchor["kv"] = best_kv
            kv_lim = int((largest.get(str(best_kv)) or {}).get("starts", 0) or model_max)
        else:
            kv_lim = int((largest.get(str(anchor.get("kv", ""))) or {}).get("starts", 0) or model_max)
        if "max_context" not in pins:
            anchor["max_context"] = (min(model_max, kv_lim) // 1024) * 1024
    elif "max_context" in anchor and "max_context" not in pins:
        floor = min(uc.ctx_floor, resolve_model_max_context(probe, max_ctx_cap))
        anchor["max_context"] = max(int(anchor["max_context"]), floor)
    for k, v in pins.items():
        anchor[k] = v
    ple = next((f for f in factors if f.name == "ple_io"), None)
    if ple and "direct" in ple.levels and "ple_io" not in pins and prefer_direct(probe, anchor):
        anchor["ple_io"] = "direct"
    return anchor


def _quick_candidates(anchor, configs, probe, uc):
    """Prioritize usable context, then a comparison on the preferred topology.

    Keep the rest of the design in reserve if a candidate fails or cannot fit.
    Compare actual command lines because some knobs are topology-dependent.
    """
    flags = config_to_server_flags if uc.driver == "server" else config_to_engine_flags
    seen = {tuple(flags(anchor, probe))}
    def priority(cfg):
        ctx = int(cfg.get("max_context") or 0)
        plan = mode_plan(probe, cfg.get("gpu_topology", "single"))
        limits = context_limits(probe, cfg)
        feasible = not plan.get("error") and ("starts" not in limits or 0 < ctx <= limits["starts"])
        resident = ctx > 0 and ctx <= limits.get("fits", 0)
        return (
            feasible,
            cfg.get("ple_io") != "ram" or not prefer_direct(probe, cfg),
            (ctx, resident) if uc.name == "max-context" else (),
            cfg.get("gpu_topology") == anchor.get("gpu_topology"),
            ctx,
            resident,
            # When increasing context, retain the model's recommended draft
            # strategy so we don't confound capacity and speculative speed.
            cfg.get("drafter") == anchor.get("drafter"),
            cfg.get("spec") == anchor.get("spec"),
            cfg.get("kv") == anchor.get("kv"),
            -sum(v != anchor.get(k) for k, v in cfg.items()),
        )

    choices = []
    for cfg in sorted(configs, key=priority, reverse=True):
        key = tuple(flags(cfg, probe))
        if key not in seen:
            choices.append(cfg)
            seen.add(key)
    return choices


def _auto_reference(candidate, baseline, probe):
    """Only compare a native-context trial with a close, like-for-like run."""
    if not baseline.top_matches or candidate.get("max_context") != resolve_model_max_context(probe):
        return None
    match = baseline.top_matches[0]
    limits = context_limits(probe, candidate)
    if "starts" in limits and candidate["max_context"] > limits["starts"]:
        return None
    if (match.early_stop_eligible and match.similarity >= 90 and match.kv == candidate.get("kv")
            and match.gpu_mode == candidate.get("gpu_topology")
            and match.decode_conv_tps > 0 and match.prefill_16k_tps > 0):
        return match
    return None


def _meets_reference(trial, reference):
    # Allow a 15% margin for the longer context allocation and machine variation.
    return (trial.get("status") == "OK" and not trial.get("anomalies") and trial.get("fixtures") == "conv"
            and trial.get("tg_tps", 0) >= 0.85 * reference.decode_conv_tps
            and trial.get("pp_by_depth", {}).get("16384", 0) >= 0.85 * reference.prefill_16k_tps)


def _build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(prog="basalt-optimize", description="DoE-driven parameter optimizer for Basalt")
    ap.add_argument("--reuse-measurements", action="store_true", help="Reuse recent matching benchmark results")
    ap.add_argument("model_pos", nargs="?", help="Path to .basalt model file")
    ap.add_argument("--model", dest="model_flag", default="", help="Path to .basalt model file")
    ap.add_argument("--auto", action="store_true", help="Autonomous one-command tune (single + ceiling probe + save config & report)")
    ap.add_argument("--run", action="store_true", help="Execute live benchmark sweeps")
    ap.add_argument("--plan-only", dest="plan_only", action="store_true", help="Print probe & experiment plan only (no GPU runs)")
    ap.add_argument("--serve-port", type=int, default=0, help="Saved profile port (0 chooses an available port)")
    ap.add_argument("--instant-config", default="", help="Write a probe-derived basalt_config.json immediately and exit (no sweeps)")
    ap.add_argument("--use-case", choices=["auto", "single", "max-context", "agents", "multi-user", "all"], default="auto")
    ap.add_argument("--quick", action="store_true", help="Compare two prioritized profiles, retry failed candidates. Use --exhaustive for the full quick array.")
    ap.add_argument("--full", action="store_true", help="Thorough sweep (3 reps + confirm)")
    ap.add_argument("--workload", choices=["auto", "conv", "struct", "prose", "coding"], default="auto")
    ap.add_argument("--isolate", choices=["gpu", "spec"], help="Quick matched pair varying only topology or draft window")
    ap.add_argument("--screen", action="store_true", help="Run Morris screening before Taguchi")
    ap.add_argument("--iterate", type=int, default=1, help="Refinement passes (default 1)")
    ap.add_argument("--confirm", action="store_true", help="Confirm predicted optimum")
    ap.add_argument("--probe-ceiling", action="store_true", default=None, help="Binary-search max context ceiling")
    ap.add_argument("--no-probe-ceiling", action="store_true", help="Skip max context ceiling probe")
    ap.add_argument("--target-tps", type=float, default=0.0)
    ap.add_argument("--target-pp-tps", type=float, default=0.0)
    ap.add_argument("--target-ctx", type=int, default=0)
    ap.add_argument("--min-stream-tps", type=float, default=0.0)
    ap.add_argument("--min-tgs", type=float, default=0.0)
    ap.add_argument("--exhaustive", action="store_true", help="Do not early-stop when targets are met")
    ap.add_argument("--parallel", type=int, default=0)
    ap.add_argument("--max-ctx", type=int, default=0, help="Cap max context (0 = model native max)")
    ap.add_argument("--levels", type=int, default=0)
    ap.add_argument("--reps", type=int, default=0)
    ap.add_argument("--max-runs", type=int, default=0)
    ap.add_argument("--timeout", type=int, default=600)
    ap.add_argument("--min-kv", default="auto", choices=["auto", "near-lossless", "f32", "fp16", "int8", "fp8", "k8v4", "nvfp4", "any"])
    ap.add_argument("--include-experimental", action="store_true")
    ap.add_argument("--allow-lossy", action="store_true")
    ap.add_argument("--factor", action="append", default=[])
    ap.add_argument("--pin", action="append", default=[])
    ap.add_argument("--no-fit-prune", action="store_true")
    ap.add_argument("--no-vision", action="store_true", help="Disable vision and media caching for new profiles. A saved comparison profile keeps its own settings.")
    ap.add_argument("--out", default="")
    ap.add_argument("--advanced-logging", action="store_true", help="Record diagnostics in forge.log under --out or --resume")
    ap.add_argument("--forge-version", default="standalone", help=argparse.SUPPRESS)
    ap.add_argument("--resume", default="")
    ap.add_argument("--retry-flagged", action="store_true",
                    help="Re-measure only trials with measurement warnings in the existing ledger")
    ap.add_argument("--retry-trial", action="append", default=[],
                    help="Limit the flagged-trial re-measurement to this trial id")
    ap.add_argument("--html", default="")
    ap.add_argument("--config-out", default="")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--basalt-root", default="", help="Basalt install root for engine tools, flags, models and community runs")
    ap.add_argument("--engine-bin", default="")
    ap.add_argument("--bench-bin", default="")
    ap.add_argument("--device-bin", default="")
    ap.add_argument("--community-dir", default="")
    ap.add_argument("--selftest", action="store_true")
    ap.add_argument("--compare-config", help="Compare a saved single-stream profile against Quick at the same context and RAM reserve")
    return ap


def _host_memory_failed(trials):
    return any(HOST_MEMORY_ERROR.search(str(t.get("error", ""))) for t in trials)


def _load_effects(raw: Any) -> list[MainEffect]:
    effects: list[MainEffect] = []
    if not isinstance(raw, list):
        return effects
    for item in raw:
        if not isinstance(item, dict) or not isinstance(item.get("factor"), str):
            continue
        means = item.get("level_means")
        if not isinstance(means, dict):
            continue
        try:
            level_means = {str(k): float(v) for k, v in means.items()}
            delta = float(item.get("delta", 0))
        except (TypeError, ValueError):
            continue
        if not math.isfinite(delta) or not all(math.isfinite(v) for v in level_means.values()):
            continue
        effects.append(MainEffect(factor=item["factor"], level_means=level_means,
                                  delta=delta, best_level=item.get("best_level")))
    return effects


def _load_morris(raw: Any) -> list[MorrisEffect]:
    effects: list[MorrisEffect] = []
    if not isinstance(raw, list):
        return effects
    for item in raw:
        if not isinstance(item, dict) or not isinstance(item.get("factor"), str):
            continue
        try:
            mu_star = float(item["mu_star"])
            mu = float(item["mu"])
            sigma = float(item["sigma"])
            n_effects = int(item.get("n_effects", 0))
        except (KeyError, TypeError, ValueError):
            continue
        if not all(math.isfinite(v) for v in (mu_star, mu, sigma)):
            continue
        effects.append(MorrisEffect(factor=item["factor"], mu_star=mu_star, mu=mu,
                                    sigma=sigma, n_effects=n_effects))
    return effects


def _comparison_candidate(path, model, anchor, probe, pins):
    """Import only settings Forge can preserve through a config round trip."""
    try:
        doc = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise ValueError(f"Cannot read comparison profile: {exc}") from exc
    if (not isinstance(doc, dict) or doc.get("version") != 2
            or not isinstance(doc.get("models"), list) or len(doc["models"]) != 1
            or not isinstance(doc["models"][0], dict) or not isinstance(doc.get("engine", {}), dict)):
        raise ValueError("Comparison requires a version 2 profile with one model.")
    entry = doc["models"][0]
    if not isinstance(entry.get("model"), str) or Path(entry["model"]).resolve() != Path(model).resolve():
        raise ValueError("The comparison profile must use the selected model pack.")
    if entry.get("max-running", 1) != 1 or entry.get("kv-pool"):
        raise ValueError("Choose a single-stream comparison profile.")
    engine = doc.get("engine", {})
    cfg = {k.replace("-", "_"): v for k, v in {**entry, **engine}.items()
           if k not in ("gpu", "model", "gpu-mode")}
    cfg["gpu_topology"] = entry.get("gpu-mode", "single")
    try:
        emitted = config_to_basalt_config(cfg, entry["model"], probe)
        if emitted["models"][0] != entry or emitted.get("engine", {}) != engine:
            raise ValueError("The profile contains settings or GPU placement Forge cannot reproduce.")
        config_to_engine_flags(cfg, probe)
    except (TypeError, OverflowError) as exc:
        raise ValueError("Invalid comparison profile settings.") from exc
    ctx = int(anchor["max_context"])
    if ctx > int(entry.get("max-context", ctx)):
        raise ValueError("Set Max context cap at or below the comparison profile's context.")
    cfg["max_context"] = ctx
    reserve = max(int(cfg.get("ram_reserve_mib", 0)), int(anchor.get("ram_reserve_mib", 0)))
    if reserve:
        cfg["ram_reserve_mib"] = reserve
    for key, value in pins.items():
        if cfg.get(key) != value:
            raise ValueError(f"Comparison profile conflicts with pin {key}.")
    first = dict(anchor)
    if reserve:
        if "--ram-reserve-mib" not in config_to_engine_flags(cfg, probe):
            raise ValueError("This engine cannot apply the comparison RAM reserve.")
        first["ram_reserve_mib"] = reserve
    return first, {**cfg, "source": "saved"}


def _refine_one_at_a_time(trials, effects, metric, measure, remaining):
    """Check up to two large effects against a measured configuration."""
    best = select_picks(trials, metric_key=metric)["balanced"]
    if not best or remaining <= 0 or _host_memory_failed(trials):
        return []
    checks = []
    for effect in sorted(effects, key=lambda e: e.delta, reverse=True):
        cfg = best["config"]
        if effect.delta <= 0 or cfg.get(effect.factor) == effect.best_level:
            continue
        # A placement change can require different shares and memory limits.
        if effect.factor in ("gpu_topology", "max_context"):
            continue
        candidate = dict(cfg, **{effect.factor: effect.best_level})
        if any(t["config"] == candidate for t in trials):
            continue
        trial = measure(candidate)
        trial["refinement"] = {"from": best["trial_id"], "factor": effect.factor}
        checks.append(trial)
        if trial["status"] == "OK" and trial[metric] > best[metric]:
            best = trial
        if len(checks) >= min(remaining, 2) or _host_memory_failed(checks):
            break
    return checks


def _size_context(cfg, probe, uc, args, *, anchor=False):
    if (uc.name != "multi-user" or "max_context" in _parse_pins(args.pin)
            or "max_context" in _parse_kv_pairs(args.factor)):
        return cfg
    limit = shared_context(probe, cfg, args.parallel or uc.parallel, args.max_ctx)
    return dict(cfg, max_context=limit if anchor else min(limit, cfg.get("max_context", limit)))


def _quick_plan(anchor, design, probe, uc, baseline, args):
    """Preview and execution must prioritize the same first two candidates."""
    if args.isolate:
        pins = _parse_pins(args.pin)
        if args.isolate == "gpu":
            if "gpu_topology" in pins or "gpu_share" in pins:
                raise ValueError("Clear GPU mode and GPU share pins before comparing cards.")
            if "peer" not in probe.valid_modes or len(probe.hardware.gpus) < 2:
                raise ValueError("A peer comparison needs two compatible GPUs.")
            single = dict(anchor, gpu_topology="single")
            single.pop("gpu_share", None)
            peer = dict(single, gpu_topology="peer")
            if anchor.get("gpu_topology") == "peer" and anchor.get("gpu_share"):
                peer["gpu_share"] = anchor["gpu_share"]
            return single, [peer], None
        if "spec" in pins or not probe.pack.has_drafter or anchor.get("spec", 0) <= 1:
            raise ValueError("Draft comparison needs an active drafter and no spec pin.")
        return anchor, [dict(anchor, spec=0)], None
    if args.compare_config:
        first, saved = _comparison_candidate(args.compare_config, args.model_flag or args.model_pos,
                                             anchor, probe, _parse_pins(args.pin))
        if not args.allow_lossy and (saved.get("relaxed_drafting") or saved.get("route_tail_skip")):
            raise ValueError("The saved profile uses lossy settings. Enable Allow lossy to compare it.")
        return first, [saved], None
    choices = _quick_candidates(anchor, [_size_context(c, probe, uc, args) for c in design], probe, uc)
    # At a fixed context compare only the cost of drafting. Preserve larger
    # context candidates and explicitly pinned windows.
    if (uc.name == "single" and probe.pack.has_drafter and anchor.get("spec", 0) > 1
            and "spec" not in _parse_pins(args.pin)
            and (not choices or choices[0].get("max_context", 0) <= anchor.get("max_context", 0))):
        control = dict(anchor, spec=0)
        choices = [control, *(c for c in choices if c != control)]
    reference = None
    if (args.use_case == "auto" and uc.fixtures == "conv" and not args.max_runs and choices
            and choices[0].get("gpu_topology", "single") == anchor.get("gpu_topology", "single")
            and choices[0].get("spec") == anchor.get("spec")):
        reference = _auto_reference(choices[0], baseline, probe)
        if reference:
            anchor, choices[0] = choices[0], anchor
    return anchor, choices, reference


def main(argv: list[str] | None = None) -> int:
    ap = _build_parser()
    a = ap.parse_args(argv)
    if a.advanced_logging and not (a.out or a.resume):
        ap.error("Advanced logging needs --out or --resume.")
    folder = (a.resume or a.out) if a.advanced_logging else None
    with diagnostics.session(folder, forge=a.forge_version,
            mode="instant" if a.instant_config else "plan" if a.plan_only else "run",
            resume=bool(a.resume), goal=a.use_case, workload=a.workload, quick=a.quick,
            reps=a.reps, parallel=a.parallel, timeout_s=a.timeout, max_ctx=a.max_ctx,
            max_runs=a.max_runs, reuse=a.reuse_measurements, vision_off=a.no_vision):
        code = _execute(ap, a)
        diagnostics.event("exit", code=code)
        return code


def _execute(ap, a):
    if a.isolate and (a.compare_config or a.instant_config or a.max_runs == 1 or a.use_case == "all"):
        ap.error("Controlled comparisons require a single goal, two trials and no saved comparison.")
    if a.workload != "auto":
        if a.instant_config or a.use_case == "all":
            ap.error("Choose one goal and Preview or Run to select a workload.")
        if a.use_case in ("agents", "multi-user") and a.workload != "coding":
            ap.error("Server goals support their default workload or coding.")
        if a.workload == "coding" and a.use_case == "max-context":
            ap.error("Choose Auto, Single stream or a server goal for coding.")
        if a.workload == "struct" and 0 < a.max_ctx < 10240:
            ap.error("Structured output needs at least 10240 tokens of context.")
    if not 0 <= a.serve_port <= 65535:
        ap.error("--serve-port must be between 0 and 65535")
    if a.selftest:
        return _run_selftest()
    if a.serve_port and (a.instant_config or a.run or a.auto):
        try:
            _profile_port(a.serve_port)
        except OSError as exc:
            message = f"Cannot use serving port {a.serve_port}: {exc}"
            print(json.dumps({"error": message, "valid": False}) if a.json else message,
                  file=sys.stdout if a.json else sys.stderr)
            return 1

    repo_root = Path(a.basalt_root).resolve() if a.basalt_root else Path(__file__).resolve().parents[2]
    ext = ".exe" if sys.platform == "win32" else ""
    engine_bin = a.engine_bin or str(repo_root / "bin" / f"basalt{ext}")
    bench_bin = a.bench_bin or str(repo_root / "bin" / f"basalt-bench{ext}")
    device_bin = a.device_bin or str(repo_root / "bin" / f"basalt-device{ext}")
    community_dir = community_source(repo_root, a.community_dir)

    model_path = a.model_flag or a.model_pos or ""
    if not model_path:
        search_dirs = [Path.cwd(), Path.cwd() / "models", repo_root / "models", repo_root.parent / "models", Path.home() / "models"]
        candidates = discover_models(search_dirs)
        if len(candidates) == 1:
            model_path = str(candidates[0])
            if not a.json:
                print(f"Auto-selected model: {model_path}")
        elif len(candidates) > 1 and sys.stdin.isatty() and sys.stdout.isatty() and not a.json:
            model_path = str(_pick_model_interactive(candidates))
        else:
            msg = "No .basalt model specified."
            if candidates:
                msg += " Found:\n  " + "\n  ".join(str(c) for c in candidates[:8])
            ap.error(msg + "\nPass MODEL.basalt or --model FILE.basalt.")

    pins = _parse_pins(a.pin)
    if a.compare_config:
        a.model_flag = model_path
        if a.instant_config or a.use_case not in ("auto", "single") or a.max_runs == 1 or a.min_kv != "auto":
            ap.error("Compare requires Auto or Single stream, automatic KV floor and room for two trials.")
        if a.config_out and Path(a.config_out).resolve() == Path(a.compare_config).resolve():
            ap.error("Choose a different output path to preserve the comparison profile.")
    factor_overrides = _parse_kv_pairs(a.factor)
    probe = probe_system(model_path, engine_bin, bench_bin, device_bin, repo_root)
    diagnostics.hardware(probe)
    baseline = match_baseline(probe, community_dir, gpu_mode_filter=str(pins.get("gpu_topology", "")))

    if a.instant_config:
        inst_uc = USE_CASES["single" if a.use_case in ("auto", "all") else a.use_case]
        inst_fit = None if a.no_fit_prune else FitCache(engine_bin, str(Path(model_path).resolve()), probe)
        try:
            build_factor_space(
                probe, baseline, inst_uc,
                min_kv=a.min_kv,
                include_experimental=a.include_experimental,
                allow_lossy=a.allow_lossy,
                max_ctx_cap=a.max_ctx,
                parallel_override=a.parallel or None,
                factor_overrides=factor_overrides,
                pins=pins,
            )
            inst_cfg = recommend_instant_config(
                probe,
                baseline,
                inst_uc,
                max_ctx_cap=a.max_ctx,
                parallel_override=a.parallel or None,
                min_kv=a.min_kv,
                fit_cache=None if inst_uc.name == "multi-user" else inst_fit,
            )
            inst_cfg = _apply_pins(inst_cfg, pins, probe)
            inst_cfg = _apply_vision(inst_cfg, probe, a)
            inst_cfg = _size_context(inst_cfg, probe, inst_uc, a, anchor=True)
            if inst_fit is not None:
                fv = inst_fit.check(inst_cfg)
                if not fv.ok:
                    raise RuntimeError(f"no fitting config found: {fv.why or 'fit pruner rejected pinned config'}")
        except (ValueError, RuntimeError) as exc:
            if a.json:
                print(json.dumps({"error": str(exc)}))
            else:
                print(f"error: {exc}", file=sys.stderr)
            return 2 if isinstance(exc, ValueError) else 1
        publish_errors = []
        out_p = _publish_config(engine_bin, a.instant_config, inst_cfg, str(Path(model_path).resolve()), probe, a.serve_port, publish_errors)
        valid = out_p is not None
        diagnostics.event("instant", valid=valid, config=diagnostics.settings(inst_cfg))
        if a.json:
            print(json.dumps({"config_path": str(out_p) if valid else None, "config": inst_cfg, "valid": valid,
                              **({"error": publish_errors[0]} if publish_errors else {})}, indent=2))
        elif valid:
            print(probe_system_summary(probe))
            print(f"\nInstant config written to {out_p}")
            print(f"Start serving with:\n  {engine_bin} serve --config {out_p}")
        return 0 if valid else 1

    do_run = a.run or a.auto
    if not do_run and not a.plan_only and not a.json and sys.stdin.isatty() and sys.stdout.isatty():
        print(probe_system_summary(probe))
        inst_fit = None if a.no_fit_prune else FitCache(engine_bin, str(Path(model_path).resolve()), probe)
        try:
            build_factor_space(
                probe, baseline, USE_CASES["single"],
                min_kv=a.min_kv,
                include_experimental=a.include_experimental,
                allow_lossy=a.allow_lossy,
                max_ctx_cap=a.max_ctx,
                parallel_override=a.parallel or None,
                factor_overrides=factor_overrides,
                pins=pins,
            )
            inst_cfg = recommend_instant_config(probe, baseline, USE_CASES["single"], fit_cache=inst_fit)
            inst_cfg = _apply_pins(inst_cfg, pins, probe)
            inst_cfg = _apply_vision(inst_cfg, probe, a)
            if inst_fit is not None:
                fv = inst_fit.check(inst_cfg)
                if not fv.ok:
                    raise RuntimeError(f"no fitting config found: {fv.why or 'fit pruner rejected pinned config'}")
        except (ValueError, RuntimeError) as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 2 if isinstance(exc, ValueError) else 1
        print(f"\nInstant recommended serve:\n  {engine_bin} serve {Path(model_path).resolve()} {' '.join(config_to_server_flags(inst_cfg, probe))}")
        print("\nChoose optimization goal:")
        print("  [1] Auto: fastest single-stream + max-context ceiling (default)")
        print("  [2] Max context")
        print("  [3] Multiple agents (concurrent server)")
        print("  [4] All three")
        print("  [5] Save instant config only and exit")
        g = input("Goal [1-5] (Enter = 1): ").strip() or "1"
        if g == "5":
            out_p = _publish_config(engine_bin, a.config_out or "basalt_config.json", inst_cfg, str(Path(model_path).resolve()), probe, a.serve_port)
            if not out_p:
                return 1
            print(f"Saved {out_p}. Start with:\n  {engine_bin} serve --config {out_p}")
            return 0
        a.use_case = {"1": "auto", "2": "max-context", "3": "agents", "4": "all"}.get(g, "auto")
        d = input("Depth: [1] Quick (default)  [2] Full (Enter = 1): ").strip() or "1"
        if d == "2":
            a.full = True
        else:
            a.quick = True
        do_run = True

    if a.use_case == "auto":
        uc_names = ["single"]
        if a.probe_ceiling is None and not a.no_probe_ceiling:
            a.probe_ceiling = True
    elif a.use_case == "all":
        uc_names = ["single", "max-context", "agents"]
    else:
        uc_names = [a.use_case]

    reps = a.reps if a.reps > 0 else (1 if a.quick else (3 if a.full else 1))
    max_levels = a.levels if a.levels > 0 else (3 if a.quick else None)

    has_targets = any([a.target_tps > 0, a.target_pp_tps > 0, a.target_ctx > 0, a.min_stream_tps > 0])
    quick_pair = a.quick and not any((
        a.full, a.exhaustive, a.screen, a.confirm, a.iterate > 1,
        a.levels, a.reps and not (a.compare_config or a.isolate), factor_overrides, has_targets,
    ))

    if (quick_pair and not a.reps and uc_names == ["single"] and probe.pack.has_ple
            and 0 < probe.hardware.ram_available_mib * 1024**2 < probe.pack.total_bytes):
        reps = 2

    if a.compare_config and not quick_pair:
        ap.error("Compare requires Quick without advanced sweep options or targets.")
    if a.isolate and not quick_pair:
        ap.error("Controlled comparisons require Quick without advanced sweep options or targets.")
    if not a.reps and (a.isolate or a.workload == "coding" or a.use_case in ("agents", "multi-user")):
        reps = 3

    legacy_agents = False

    def workload(name):
        spec = USE_CASES[name]
        if name == "agents" and legacy_agents:
            spec = replace(spec, gen_tokens=256)
        if a.workload == "coding":
            return replace(spec, driver="server", fixtures="coding")
        if a.workload != "auto":
            return replace(spec, fixtures=a.workload)
        if spec.driver == "server":
            return replace(spec, fixtures="conversation")
        # Use the same conversation and prefill tests on both candidates.
        # Wider searches keep structured and prose generation as well.
        if quick_pair and name == "single":
            return replace(spec, fixtures="conv")
        return spec

    if not do_run:
        uc = workload(uc_names[0])
        try:
            factors = build_factor_space(
                probe, baseline, uc,
                min_kv=a.min_kv,
                include_experimental=a.include_experimental,
                allow_lossy=a.allow_lossy,
                max_ctx_cap=a.max_ctx,
                parallel_override=a.parallel or None,
                factor_overrides=factor_overrides,
                pins=pins,
            )
            inst_plan = recommend_instant_config(
                probe, baseline, uc, max_ctx_cap=a.max_ctx, parallel_override=a.parallel or None, min_kv=a.min_kv
            )
            anchor = _build_anchor(factors, pins, baseline, inst_plan, probe, uc, a.max_ctx)
            anchor = _size_context(anchor, probe, uc, a, anchor=True)
            oa_name, cfgs = select_orthogonal_array(factors, max_levels=max_levels, defaults=anchor)
        except (ValueError, RuntimeError) as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 2 if isinstance(exc, ValueError) else 1
        planned = len(cfgs)
        preview_candidates = []
        if quick_pair:
            try:
                anchor, choices, reference = _quick_plan(anchor, cfgs, probe, uc, baseline, a)
            except ValueError as exc:
                ap.error(str(exc))
            planned = min(a.max_runs if a.max_runs > 0 else 2, 2, 1 + len(choices))
            oa_name = "Forge vs saved profile · matched context and RAM reserve" if a.compare_config else "Quick comparison"
            if reference:
                oa_name = "Auto · native context first, second profile if below community target"
            preview_candidates = [anchor, *choices[:max(0, planned - 1)]]
            preview_candidates = [_apply_vision(c, probe, a) for c in preview_candidates]
            anchor = preview_candidates[0]
        else:
            anchor = _apply_vision(anchor, probe, a)
        # Show which levels the initial design actually uses. Extra columns
        # beyond the array's capacity stay fixed until a later refinement.
        design = preview_candidates or [_size_context(c, probe, uc, a) for c in cfgs]
        factor_plan = []
        for factor in factors:
            sampled = []
            for cfg in design:
                if factor.name in cfg and cfg[factor.name] not in sampled:
                    sampled.append(cfg[factor.name])
            factor_plan.append(dict(name=factor.name, levels=factor.levels, sampled=sampled,
                                    description=factor.description))
        plan_doc = {
            "mode": "plan-only",
            "model": probe.pack.model or probe.pack.arch,
            "quant": probe.pack.quant,
            "valid_modes": probe.valid_modes,
            "baseline_matches": len(baseline.top_matches),
            "reference": comparable_reference(baseline, probe, anchor, uc.fixtures) if uc.driver == "bench" else None,
            "use_case": uc.name,
            "orthogonal_array": oa_name,
            "planned_configs": planned,
            "repetitions": reps,
            "fixtures": uc.fixtures,
            "anchor": anchor,
            "candidates": preview_candidates,
            "factors": factor_plan,
        }
        diagnostics.event("plan", anchor=diagnostics.settings(anchor), trials=planned, reps=reps)
        if a.json:
            print(json.dumps(plan_doc, indent=2))
        else:
            print(f"basalt-optimize (plan only, pass --run to execute)")
            src_lbl = f" ({probe.pack.context_source})" if probe.pack.context_source else ""
            prof = probe.profile
            print(f"Hardware profile: vram={prof.vram_tier} ({prof.total_vram_gib:.0f} GiB total, main=GPU{prof.main_gpu}) | ram={prof.ram_tier} ({probe.hardware.ram_total_mib // 1024} GiB) | os={probe.hardware.os_name}")
            print(f"Model: {plan_doc['model']} ({plan_doc['quant']}) | Max context: {resolve_model_max_context(probe, a.max_ctx)}{src_lbl} | Valid modes: {', '.join(probe.valid_modes) or 'single'}")
            if plan_doc["reference"]:
                print(f"Matched {uc.fixtures} reference {plan_doc['reference']['decode_tps']:.1f} t/s")
            print(f"Use case: {uc.name} | Array: {oa_name} ({planned} configs)")
            for f in factors:
                print(f"  {f.name:<20s} {f.levels}")
        return 0

    if a.resume or a.out:
        out_dir = Path(a.resume or a.out)
    else:
        slug = re.sub(r"[^a-zA-Z0-9._-]+", "-", Path(model_path).stem).strip("-")
        out_dir = Path.cwd() / "basalt-optimize-runs" / f"{slug}-{time.strftime('%Y%m%d-%H%M%S')}"
    if a.compare_config:
        source = Path(a.compare_config).resolve()
        outputs = [out_dir / name for name in ("probe.json", "baseline.json", "summary.json",
                                                "trials.jsonl", "basalt_config.json", "report.html")]
        if a.html:
            outputs.append(Path(a.html))
        if any(source == target.resolve() for target in outputs):
            ap.error("Choose a new run folder to preserve the comparison profile.")
        if not _validate_config(engine_bin, source):
            ap.error("The comparison profile failed Basalt's config check.")
    ledger = TrialLedger(out_dir)
    ledger.save_json("probe.json", probe.to_dict())
    ledger.save_json("baseline.json", baseline.to_dict())

    resolved_model = str(Path(model_path).resolve())
    fit_cache = None if a.no_fit_prune else FitCache(engine_bin, resolved_model, probe)
    cache = MeasurementCache(out_dir.resolve().parent / ".forge-cache", repo_root,
                             engine_bin, bench_bin, resolved_model, probe,
                             enabled=a.reuse_measurements and fit_cache is not None)
    if a.reuse_measurements and not cache.enabled:
        print("Measurement reuse unavailable: missing identity or fit checks disabled.", file=sys.stderr)
    # Without a complete machine and model identity only deduplicate this invocation.
    fingerprint = cache.fingerprint or str(time.time_ns())
    previous = ledger.all_results()
    # Keep retries comparable with already scored trials in pre-change ledgers.
    legacy_agents = any(t.get("use_case") == "agents" and t.get("status") == "OK"
                        and t.get("gen_tokens", 256) == 256 for t in previous)
    offset = max((int(t["trial_id"][1:]) for t in previous
                  if re.fullmatch(r"t[0-9]+", str(t.get("trial_id", "")))), default=0)
    all_trials: list[dict[str, Any]] = []
    trials_by_uc: dict[str, list[dict[str, Any]]] = {}
    effects_by_uc: dict[str, list[Any]] = {}
    morris_by_uc: dict[str, list[Any]] = {}
    factors_by_uc: dict[str, list[Factor]] = {}
    ceiling_info = None
    trial_counter = 0

    def context_for(uc: Any) -> dict[str, Any]:
        return {
            "measurement_version": 3 if uc.name == "agents" and not legacy_agents else 2,
            "fingerprint": fingerprint,
            "workload": asdict(uc),
            "model": resolved_model,
            "use_case": uc.name,
            "driver": uc.driver,
            "fixtures": uc.fixtures,
            "reps": reps,
            "parallel": a.parallel or None,
            "min_tgs": a.min_tgs,
            "timeout": a.timeout,
            "engine_bin": engine_bin,
            "bench_bin": bench_bin,
            "community_dir": community_dir,
            "min_kv": a.min_kv,
            "include_experimental": a.include_experimental,
            "allow_lossy": a.allow_lossy,
            "max_ctx": a.max_ctx,
            "max_levels": max_levels,
            "no_fit_prune": a.no_fit_prune,
            "factor_overrides": factor_overrides,
            "pins": pins,
        }

    def refresh_picks(uc: Any) -> None:
        current = [row for row in ledger.all_results() if row.get("use_case") == uc.name]
        view = build_result_view(current, uc.objective, use_case=uc.name, probe=probe)
        ledger.record_picks(uc.name, uc.objective, view["picks"])

    def execute_cfg(cfg: dict[str, Any], uc: Any, context: dict[str, Any], *,
                    confirm=False, retry_key="") -> dict[str, Any]:
        nonlocal trial_counter
        if not (a.compare_config or a.isolate):
            cfg = _size_context(cfg, probe, uc, a)
        cfg = _apply_vision(cfg, probe, a)
        ckey = retry_key or config_key({"config": cfg, "context": context})
        existing = ledger.get(ckey)
        if (not a.compare_config and not a.isolate and not confirm and existing is not None and existing.get("status") == "OK"
                and not existing.get("anomalies")):
            refresh_picks(uc)
            return existing

        trial_counter += 1
        tid = f"t{offset + trial_counter:03d}"
        retrying = bool(confirm and (a.retry_flagged or a.retry_trial))
        res = None if confirm or a.compare_config or a.isolate else cache.get(ckey, uc)
        retry_reason = ""
        # Record the link and the stopped row before the fit check, so a
        # fit-skipped retry still points back to the interrupted trial.
        if res is None and existing and existing.get("status") == "CRASHED_PREV" and not confirm:
            old_id = str(existing.get("trial_id") or "")
            old_cfg = existing.get("config") or cfg
            retry_reason = f"Re-run of {old_id} as {tid}. The earlier trial stopped before it finished."
            ledger.record_result({
                "trial_id": old_id,
                "config_key": ckey,
                "config": old_cfg,
                "use_case": uc.name,
                "status": "STOPPED",
                "tg_tps": 0.0,
                "pp_tps": 0.0,
                "context": int(old_cfg.get("max_context") or 8192),
                "error": "Stopped before the trial finished.",
            })
            print(retry_reason, file=sys.stderr, flush=True)
        elif (res is None and existing and existing.get("anomalies")
                and (not confirm or retrying)):
            note = existing.get("anomalies")
            first_note = str(note[0]) if isinstance(note, list) and note else str(note)
            retry_reason = f"Re-measuring {existing['trial_id']} as {tid}. {first_note}"
            print(retry_reason, file=sys.stderr, flush=True)

        fit_verdict = None
        if fit_cache is not None and not retrying:
            fv = fit_cache.check(cfg)
            fit_verdict = fv.verdict
            diagnostics.event("fit", trial=tid, config=diagnostics.settings(cfg), ok=fv.ok,
                              verdict=fv.verdict, free_vram_min_mib=fv.free_vram_min_mib,
                              experts_on_gpu_share=fv.experts_on_gpu_share, host_ram_mib=fv.host_ram_mib)
            if not fv.ok:
                rec = {
                    "trial_id": tid,
                    "config_key": ckey,
                    "config": cfg,
                    "use_case": uc.name,
                    "status": "SKIP_PRED",
                    "tg_tps": 0.0,
                    "pp_tps": 0.0,
                    "context": int(cfg.get("max_context") or 8192),
                    "error": fv.why or "fit_pruner rejected",
                }
                if retry_reason:
                    rec["retry_reason"] = retry_reason
                ledger.record_result(rec)
                refresh_picks(uc)
                print(f"[{tid}] SKIP_PRED tg=0 pp=0 ctx={rec['context']} (0s) · {rec['error']}",
                      file=sys.stderr if a.json else sys.stdout, flush=True)
                return rec

        retry_field = f" retry={quote(retry_reason, safe='')}" if retry_reason else ""
        ledger.record_pending(tid, ckey, cfg, retry_reason)
        diagnostics.event("trial_start", trial=tid, goal=uc.name, reps=reps, retry=bool(retry_reason),
                          config=diagnostics.settings(cfg))
        if res is not None:
            print(f"Reusing a matching measurement for {tid}.", file=sys.stderr)
        elif uc.driver == "server":
            print(f"[{tid}] RUNNING tg=0 pp=0 ctx={cfg.get('max_context') or 0} (0s){retry_field}", file=sys.stderr, flush=True)
            res = run_server_trial(
                engine_bin, resolved_model, cfg, probe, uc,
                parallel=a.parallel or None, reps=reps, timeout_s=a.timeout, min_tgs=a.min_tgs,
            )
        else:
            print(f"[{tid}] RUNNING tg=0 pp=0 ctx={cfg.get('max_context') or 0} (0s){retry_field}", file=sys.stderr, flush=True)
            res = run_bench_trial(
                bench_bin, resolved_model, cfg, probe, uc,
                contender_tps=max((float(t.get("tg_tps") or 0.0)
                                   for t in ledger.all_results()
                                   if t.get("use_case") == uc.name and t.get("status") == "OK"),
                                  default=0.0),
                reps=reps, timeout_s=a.timeout, min_tgs=a.min_tgs, trial_id=tid if a.json else "",
            )
        if uc.driver == "bench" and res.get("status") == "OK":
            res["reference"] = comparable_reference(baseline, probe, cfg, res.get("fixtures"))
        if not res.get("cached") and not res.get("anomalies") and not a.isolate:
            cache.put(ckey, uc, res)
        rec = {"trial_id": tid, "config_key": ckey, "config": cfg, "use_case": uc.name, **res}
        if fit_verdict:
            rec["fit_verdict"] = fit_verdict
        if retry_reason:
            rec["retry_reason"] = retry_reason
        ledger.record_result(rec)
        refresh_picks(uc)
        metrics = f" ttft={rec['ttft_ms']:.1f}ms" if rec.get("ttft_ms") is not None else ""
        if a.json and rec.get("agg_tps"):
            metrics += f" agg={rec['agg_tps']:.2f}"
        depths = " depths=" + json.dumps(rec["pp_by_depth"], separators=(",", ":")) if a.json and rec.get("pp_by_depth") else ""
        warnings = rec.get("anomalies") or []
        warn_field = f" warnings={len(warnings)}" if warnings else ""
        print(
            f"[{tid}] {rec['status']} tg={rec.get('tg_tps', 0.0):.1f} pp={rec.get('pp_tps', 0.0):.1f} ctx={rec.get('context', 0)} ({rec.get('elapsed_s', 0)}s){metrics}{depths}{retry_field}{warn_field}" + (f" · {rec['error']}" if rec.get("error") else ""),
            file=sys.stderr if a.json else sys.stdout,
        )
        for warning in warnings:
            print(f"[{tid}] Warning: {warning}", file=sys.stderr if a.json else sys.stdout)
        return rec

    def objective_for(name: str) -> str:
        return "agg_tps" if name in ("agents", "multi-user") else "tg_tps"

    def finalize(uc_final, final_trials, effects_last, morris_last, ceiling_info, oob_final):
        report_txt = format_terminal_report(
            probe, baseline, final_trials, effects_last, morris_last, oob_final,
            engine_bin=engine_bin, model_path=resolved_model,
            metric_key=uc_final.objective, ceiling_info=ceiling_info,
        )
        eligible, gpu_note = profile_candidates(final_trials, probe, uc_final.objective)
        picks = select_picks(eligible, metric_key=uc_final.objective)
        best = picks.get("balanced") or picks.get("fastest")
        reason = "Highest measured throughput among eligible profiles."
        mc_pick = picks.get("max_context")
        if mc_pick and uc_final.name == "max-context":
            best = mc_pick
            reason = "Largest successful measured context, using throughput to break ties."
        elif best and mc_pick and float(mc_pick.get(uc_final.objective, 0) or 0) >= float(best.get(uc_final.objective, 0) or 0) * 0.97:
            if mc_pick is not best:
                reason = (f"At {mc_pick['context']:,} tokens the longest tested profile was within 3% "
                          f"of the balanced profile at {best['context']:,} tokens.")
            best = mc_pick
        elif best and mc_pick and mc_pick["context"] > best["context"]:
            reason = (f"Forge kept {best['context']:,} tokens because the profile at "
                      f"{mc_pick['context']:,} tokens was more than 3% slower.")
        if a.compare_config and best:
            other = next((t for t in final_trials if t is not best and t["status"] == "OK"), None)
            name = "Saved profile" if best["config"].get("source") == "saved" else "Forge"
            reason = (f"{name} selected at {best['tg_tps']:.2f} vs {other['tg_tps']:.2f} t/s "
                      f"at {best['context']} tokens. Requested repetitions per profile: {reps}."
                      if other else f"{name} was the only successful trial. No speed comparison is available.")
            if other and min(best["tg_tps"], other["tg_tps"]) >= 0.97 * max(best["tg_tps"], other["tg_tps"]):
                reason += " The two speeds are within 3%. Repeat the comparison before relying on this small difference."
        cfg_path: Path | None = None
        recommendation = None
        publish_errors = []
        if a.isolate and best and not gpu_note:
            pair = [t for t in final_trials if t["status"] == "OK"]
            if len(pair) == 2:
                first, second = pair
                left, right = (("One GPU", "Peer GPUs") if a.isolate == "gpu"
                               else (f"Spec {first['config']['spec']}", "Spec off"))
                rate_a, rate_b = first[uc_final.objective], second[uc_final.objective]
                reason += (f" {left} {rate_a:.1f} t/s vs {right} {rate_b:.1f} t/s."
                           f" {right} changed throughput by {(rate_b / rate_a - 1) * 100:+.1f}%."
                           if rate_a > 0 else " No measurable comparison.")
                if any(t.get("anomalies") for t in pair):
                    reason += " Measurements varied. Retest before relying on this difference."
            else:
                reason += " Only one configuration passed. No speed comparison is available."
        if best:
            if gpu_note:
                reason += " " + gpu_note
            cfg_path = _publish_config(engine_bin, a.config_out or (out_dir / "basalt_config.json"),
                                       best["config"], resolved_model, probe, a.serve_port, publish_errors)
            if cfg_path:
                recommendation = describe_selection(best, probe, baseline, reason)
                ceiling = (ceiling_info or {}).get("ceiling_ctx") or 0
                if ceiling > best["context"] and ceiling_info.get("measured"):
                    recommendation["reason"] += (
                        f" The separate fit probe reached {ceiling:,} tokens. Only benchmark trials "
                        f"can set the saved limit of {best['context']:,} tokens.")
                longest = select_picks(final_trials, uc_final.objective)["max_context"]
                recommendation["pick"] = "max_context" if best is longest else "balanced"
        if recommendation:
            diagnostics.event("selection", **recommendation)
        views = {
            name: build_result_view(rows, objective_for(name), use_case=name, probe=probe)
            for name, rows in trials_by_uc.items()
        }
        views[uc_final.name] = build_result_view(
            final_trials, uc_final.objective, recommendation, probe=probe,
            use_case="auto" if a.use_case == "auto" else uc_final.name,
        )
        html_path = Path(a.html) if a.html else (out_dir / "report.html")
        write_html_report(html_path, probe, baseline, final_trials, effects_last,
                          metric_key=uc_final.objective, recommendation=recommendation,
                          view=views[uc_final.name], oob=oob_final)
        outcome = {"trials": all_trials, "ceiling": ceiling_info, "recommendation": recommendation,
                   "valid": bool(cfg_path), "config_path": str(cfg_path) if cfg_path else None,
                   "html_path": str(html_path)}
        if not cfg_path:
            if best:
                outcome["error"] = publish_errors[0] if publish_errors else "Profile validation failed."
            else:
                failures = [t for t in reversed(final_trials) if t.get("error")]
                cause = next((t for t in failures if t["status"] != "SKIP_PRED"), None)
                cause = cause or next(iter(failures), None)
                outcome["error"] = "No successful benchmark trials."
                if cause:
                    outcome["error"] += f" [{cause['trial_id']}] {cause['error']}"
            print(outcome["error"], file=sys.stderr)
        ledger.save_json("summary.json", {
            **outcome, "use_cases": trials_by_uc, "views": views,
            "analysis_use_case": uc_final.name,
            "effects": [asdict(e) for e in effects_last],
            "morris": [asdict(m) for m in morris_last],
            "out_of_bounds": oob_final,
        })

        if a.json:
            print(json.dumps(outcome, indent=2))
        else:
            print(report_txt)
            if cfg_path:
                print(recommendation["reason"], "Confidence:", recommendation["confidence"])
                print(f"Saved config: {cfg_path}")
                print(f"Saved report: {html_path}")
                print(f"Start serving with:\n  {engine_bin} serve --config {cfg_path}")
        return 0 if cfg_path else 1

    if a.retry_flagged or a.retry_trial:
        target_names = set(uc_names)
        targets = select_retry_targets(
            [row for row in previous if row.get("use_case") in target_names],
            only_ids=a.retry_trial or None,
        )
        if not targets:
            print("No flagged trials need a new measurement.", file=sys.stderr if a.json else sys.stdout)
            if a.json:
                summary_path = out_dir / "summary.json"
                if summary_path.is_file():
                    print(summary_path.read_text(encoding="utf-8"))
            return 0
        for row in targets:
            uc = workload(str(row.get("use_case")))
            execute_cfg(dict(row["config"]), uc, context_for(uc), confirm=True,
                        retry_key=str(row.get("config_key") or ""))
        current = ledger.all_results()
        for name in uc_names:
            rows = [t for t in current if t.get("use_case") == name]
            if rows:
                trials_by_uc[name] = rows
        uc_final = workload(uc_names[-1])
        if not trials_by_uc.get(uc_final.name):
            for name in reversed(uc_names):
                if trials_by_uc.get(name):
                    uc_final = workload(name)
                    break
        final_trials = trials_by_uc.get(uc_final.name, [])
        all_trials = [t for name in uc_names for t in trials_by_uc.get(name, [])]
        ceiling_info = None
        previous_summary: dict[str, Any] = {}
        summary_path = out_dir / "summary.json"
        if summary_path.is_file():
            try:
                loaded = json.loads(summary_path.read_text(encoding="utf-8"))
                if isinstance(loaded, dict):
                    previous_summary = loaded
            except (OSError, ValueError):
                pass
        if isinstance(previous_summary.get("ceiling"), dict):
            ceiling_info = previous_summary["ceiling"]
        same_case = previous_summary.get("analysis_use_case") in (None, uc_final.name)
        saved_effects = _load_effects(previous_summary.get("effects")) if same_case else []
        saved_morris = _load_morris(previous_summary.get("morris")) if same_case else []
        raw_oob = previous_summary.get("out_of_bounds") if same_case else {}
        saved_oob = raw_oob if isinstance(raw_oob, dict) else {}
        return finalize(uc_final, final_trials, saved_effects, saved_morris, ceiling_info,
                        saved_oob)

    for uc_name in uc_names:
        uc = workload(uc_name)
        metric_key = uc.objective
        try:
            factors = build_factor_space(
                probe, baseline, uc,
                min_kv=a.min_kv,
                include_experimental=a.include_experimental,
                allow_lossy=a.allow_lossy,
                max_ctx_cap=a.max_ctx,
                parallel_override=a.parallel or None,
                factor_overrides=factor_overrides,
                pins=pins,
            )
        except ValueError as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 2

        # Anchor baseline trial first (pins > baseline > instant hardware config > flags.toml default > levels[0])
        inst_seed = recommend_instant_config(
            probe, baseline, uc, max_ctx_cap=a.max_ctx, parallel_override=a.parallel or None, min_kv=a.min_kv
        )
        anchor = _build_anchor(factors, pins, baseline, inst_seed, probe, uc, a.max_ctx)
        anchor = _size_context(anchor, probe, uc, a, anchor=True)
        context = context_for(uc)
        uc_trials: list[dict[str, Any]] = []
        uc_effects: list[Any] = []
        uc_morris: list[Any] = []
        quick_choices = None
        reference = None
        first = anchor
        if quick_pair:
            _, design = select_orthogonal_array(factors, max_levels=max_levels, defaults=anchor)
            try:
                first, quick_choices, reference = _quick_plan(anchor, design, probe, uc, baseline, a)
            except ValueError as exc:
                ap.error(str(exc))
        anchor_res = execute_cfg(first, uc, context)
        uc_trials.append(anchor_res)
        all_trials.append(anchor_res)

        if has_targets and not a.exhaustive and meets_targets(
            anchor_res, target_tps=a.target_tps, target_pp_tps=a.target_pp_tps,
            target_ctx=a.target_ctx, min_stream_tps=a.min_stream_tps,
        ):
            print("Target met by baseline anchor config; stopping early.", file=sys.stderr if a.json else sys.stdout)
            trials_by_uc[uc.name] = uc_trials
            effects_by_uc[uc.name] = uc_effects
            morris_by_uc[uc.name] = uc_morris
            factors_by_uc[uc.name] = factors
            continue

        # Optional Morris screening
        if a.screen and len(factors) > 2:
            trajs, m_cfgs = generate_morris_design(factors, trajectories=3)
            by_sig: dict[str, dict[str, Any]] = {}
            for mc in m_cfgs:
                if a.max_runs > 0 and trial_counter >= a.max_runs:
                    break
                r = execute_cfg(mc, uc, context)
                uc_trials.append(r)
                all_trials.append(r)
                by_sig[str(sorted(mc.items()))] = r
            uc_morris = analyze_morris(factors, trajs, by_sig, metric_key=metric_key)
            if uc_morris:
                by_mu = {m.factor: m for m in uc_morris}
                inert = {m.factor for m in uc_morris if m.n_effects > 0 and m.mu_star == 0.0}
                if inert:
                    factors = [
                        Factor(
                            f.name,
                            [anchor.get(f.name, f.levels[0])] if f.name in inert else f.levels,
                            f.footprint_relevant,
                            f.description,
                            f.lossy,
                        )
                        for f in factors
                    ]
                factors.sort(key=lambda f: -(by_mu[f.name].mu_star if f.name in by_mu else 0.0))

        # Taguchi OA + iterative refinement
        cur_factors = factors
        for _ in range(max(1, a.iterate)):
            if quick_choices is None:
                _, cfgs = select_orthogonal_array(cur_factors, max_levels=max_levels, defaults=anchor)
            else:
                cfgs = quick_choices
                if reference and _meets_reference(anchor_res, reference):
                    anchor_res["community_target_met"] = True
                    print("Native context reached with conversation and prefill within the community target. "
                          "Skipping the shorter comparison.", file=sys.stderr if a.json else sys.stdout)
                    break
            for c in cfgs:
                if quick_pair and sum(t["status"] == "OK" for t in uc_trials) >= 2:
                    break
                if quick_pair and (len(uc_trials) >= 4 or _host_memory_failed(uc_trials)):
                    cause = "a host memory failure" if _host_memory_failed(uc_trials) else "four attempts"
                    print(f"Stopping Quick after {cause}.", file=sys.stderr)
                    break
                if a.max_runs > 0 and trial_counter >= a.max_runs:
                    break
                r = execute_cfg(c, uc, context)
                uc_trials.append(r)
                all_trials.append(r)
                if has_targets and not a.exhaustive and meets_targets(
                    r, target_tps=a.target_tps, target_pp_tps=a.target_pp_tps,
                    target_ctx=a.target_ctx, min_stream_tps=a.min_stream_tps,
                ):
                    break
            # A pair of profiles cannot support factor-level attribution.
            if quick_pair:
                break
            uc_effects, predicted = taguchi_main_effects(cur_factors, uc_trials, metric_key=metric_key)
            oob = detect_out_of_bounds(cur_factors, uc_trials)
            remaining = a.max_runs - trial_counter if a.max_runs > 0 else 2
            if a.full and not a.confirm:
                checks = _refine_one_at_a_time(uc_trials, uc_effects, metric_key,
                                               lambda cfg: execute_cfg(cfg, uc, context, confirm=True),
                                               remaining)
                uc_trials.extend(checks)
                all_trials.extend(checks)
            elif a.confirm and remaining > 0:
                confirm_res = execute_cfg(predicted, uc, context, confirm=True)
                uc_trials.append(confirm_res)
                all_trials.append(confirm_res)
            cur_factors = narrow_factors(cur_factors, uc_effects, oob)

        do_ceil = a.probe_ceiling if a.probe_ceiling is not None else (uc.probe_ceiling and not a.no_probe_ceiling)
        if do_ceil and uc.driver == "bench" and not a.isolate and not _host_memory_failed(uc_trials):
            eligible, _ = profile_candidates(uc_trials, probe, metric_key)
            picks = select_picks(eligible, metric_key=metric_key)
            if picks.get("max_context"):
                ceiling_info = probe_context_ceiling(
                    bench_bin, resolved_model,
                    picks["max_context"]["config"], probe, uc, max_ctx_cap=a.max_ctx, timeout_s=a.timeout,
                )
                if ceiling_info and float(ceiling_info.get("tg_tps", 0) or 0) <= 0:
                    ceiling_info["tg_tps"] = float(picks["max_context"].get("tg_tps", 0) or 0)

        trials_by_uc[uc.name] = uc_trials
        effects_by_uc[uc.name] = uc_effects
        morris_by_uc[uc.name] = uc_morris
        factors_by_uc[uc.name] = cur_factors

    uc_final = workload(uc_names[-1])
    final_trials = trials_by_uc.get(uc_final.name, [])
    final_factors = factors_by_uc.get(uc_final.name, [])
    effects_last = effects_by_uc.get(uc_final.name, [])
    morris_last = morris_by_uc.get(uc_final.name, [])
    return finalize(uc_final, final_trials, effects_last, morris_last, ceiling_info,
                    detect_out_of_bounds(final_factors, final_trials))
