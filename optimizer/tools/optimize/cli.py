"""CLI orchestrator and --selftest for basalt-optimize."""
from __future__ import annotations

import argparse
import json
import math
import re
import socket
import statistics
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
    PREFERRED_KV,
    USE_CASES,
    Factor,
    FitCache,
    RESERVES,
    validate_reserves,
    FitVerdict,
    build_factor_space,
    capabilities,
    capacity_kv,
    config_key,
    config_to_basalt_config,
    config_to_engine_flags,
    config_to_server_flags,
    memory_context,
    normalize_trial,
    prefer_direct,
    prefer_resident_kv,
    recommend_instant_config,
    shared_context,
    resolve_model_max_context,
)
from .probe import context_limits, get_largest_context, mode_plan, probe_system, probe_system_summary
from .report import (
    GPU_GAIN,
    build_result_view,
    gpu_finalists,
    describe_selection,
    format_terminal_report,
    profile_candidates,
    workload_pick,
    selected_metric,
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
        if sep and name.strip() in ("gpu_share", "peer_devices"):
            pins[name.strip()] = value.strip()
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
        elif f.name == "kv" and inst_seed.get("kv") in f.levels:
            anchor[f.name] = inst_seed["kv"]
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
            best_kv = capacity_kv(largest, kv_f.levels, pins.get("max_context", model_max), anchor["kv"])
            anchor["kv"] = best_kv
            kv_lim = int((largest.get(str(best_kv)) or {}).get("starts", 0) or model_max)
        else:
            kv_lim = int((largest.get(str(anchor.get("kv", ""))) or {}).get("starts", 0) or model_max)
        if "max_context" not in pins:
            target = min(model_max, kv_lim)
            anchor["max_context"] = (target // 1024) * 1024 if target >= 1024 else target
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
            cfg.get("kv") in PREFERRED_KV,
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


CONTEXT_TOLERANCE_PCT = 3.0


def _fit_record(fit_verdict) -> dict[str, Any]:
    record: dict[str, Any] = {}
    placements = getattr(fit_verdict, "placements", None)
    if isinstance(placements, (list, tuple)):
        plans = [plan for plan in placements if isinstance(plan, dict)]
        if plans:
            record["fit_placements"] = plans
    share = getattr(fit_verdict, "experts_on_gpu_share", None)
    if isinstance(share, (int, float)) and not isinstance(share, bool):
        record["experts_on_gpu_share"] = share
    host = getattr(fit_verdict, "host_ram_mib", 0)
    if isinstance(host, int) and not isinstance(host, bool) and host:
        record["host_ram_mib"] = host
    return record


def _trial_spread_pct(trial):
    try:
        spread = float(trial.get("spread_pct") or 0)
    except (TypeError, ValueError):
        return 0.0
    return spread if math.isfinite(spread) and spread > 0 else 0.0


def _context_gap(short: dict[str, Any], longer: dict[str, Any], metric: str):
    short_rate = float(short.get(metric, 0) or 0)
    long_rate = float(longer.get(metric, 0) or 0)
    if short_rate <= 0 or long_rate <= 0:
        return None
    gap = (short_rate - long_rate) / short_rate * 100.0
    tolerance = max(CONTEXT_TOLERANCE_PCT, _trial_spread_pct(short), _trial_spread_pct(longer))
    return gap, tolerance, long_rate >= short_rate * (1 - tolerance / 100.0) - 1e-6


def _trial_warning_text(trial: dict[str, Any] | None) -> str:
    if not isinstance(trial, dict):
        return ""
    raw = trial.get("anomalies")
    if isinstance(raw, list):
        return "; ".join(str(item) for item in raw if str(item).strip())
    return str(raw).strip() if raw else ""


def _middle_context_level(levels, short_ctx: int, long_ctx: int):
    candidates = sorted({
        int(level) for level in levels
        if isinstance(level, (int, float)) and not isinstance(level, bool)
        and short_ctx < int(level) < long_ctx
    })
    if not candidates:
        return None
    midpoint = math.sqrt(short_ctx * long_ctx)
    return min(candidates, key=lambda value: (abs(math.log(value / midpoint)), -value))


def _auto_reference(candidate, baseline, probe):
    """Only compare a native-context trial with a close, like-for-like run."""
    if not baseline.top_matches or candidate.get("max_context") != resolve_model_max_context(probe):
        return None
    match = baseline.top_matches[0]
    limits = context_limits(probe, candidate)
    if "starts" in limits and candidate["max_context"] > limits["starts"]:
        return None
    if (match.early_stop_eligible and match.similarity >= 90 and match.kv == candidate.get("kv")
            and match.gpu_mode == candidate.get("gpu_topology", "single")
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
    ap.add_argument("--quick", action="store_true", help="Compare Basalt defaults and two tuned profiles. Retest close results when budget permits.")
    ap.add_argument("--full", action="store_true", help="Thorough sweep (3 reps + confirm)")
    ap.add_argument("--workload", choices=["auto", "conv", "struct", "prose", "coding", "chat",
                                          "service", "followup", "quality", "prefill", "memory", "throughput"],
                    default="auto")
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
    ap.add_argument("--min-kv", default="auto", choices=["auto", "near-lossless", "f32", "fp16", "int8", "fp8", "k8v4", "k8v5", "nvfp4", "any"])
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


def _card_ids(raw: Any) -> list[int] | None:
    if not isinstance(raw, str):
        return None
    parts = raw.split(",")
    if not parts or any(not part for part in parts):
        return None
    try:
        return [int(part) for part in parts]
    except ValueError:
        return None


def _auto_peer_group_changed(previous_probe: dict[str, Any], probe, pins: dict[str, Any],
                             factor_overrides: dict[str, list[Any]]) -> str | None:
    topology = pins.get("gpu_topology")
    if topology:
        automatic_peer = topology == "peer"
    elif "gpu_topology" in factor_overrides:
        automatic_peer = "peer" in (factor_overrides.get("gpu_topology") or [])
    else:
        prior_modes = previous_probe.get("valid_modes")
        automatic_peer = ("peer" in probe.valid_modes
                          or (isinstance(prior_modes, list) and "peer" in prior_modes))
    if not automatic_peer:
        return None
    prior_profile = previous_probe.get("profile")
    if not isinstance(prior_profile, dict):
        return None
    prior_group = prior_profile.get("peer_gpus")
    if not isinstance(prior_group, str) or not prior_group:
        return None
    prior_modes = previous_probe.get("valid_modes")
    prior_supported = "peer" in prior_modes if isinstance(prior_modes, list) else None
    supported = "peer" in probe.valid_modes
    if prior_group == probe.profile.peer_gpus and prior_supported in (None, supported):
        return None
    if prior_group != probe.profile.peer_gpus:
        return (f"Automatic peer placement changed from GPU {prior_group} to GPU {probe.profile.peer_gpus}. "
                "Start a new run to keep earlier trials with the card group that measured them.")
    return (f"Automatic peer placement changed (Peer support was {prior_supported}, now {supported}). "
            "Start a new run to keep earlier trials with the placement that measured them.")


def _used_peer_placement(trials: list[dict[str, Any]]) -> bool:
    return any(isinstance(row.get("config"), dict)
               and row["config"].get("gpu_topology") == "peer" for row in trials)


def _peer_probe_inconclusive(probe) -> bool:
    plan = probe.mode_plans.get("peer") if isinstance(probe.mode_plans, dict) else None
    return isinstance(plan, dict) and bool(plan.get("inconclusive"))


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
    if cfg["gpu_topology"] in ("peer", "split"):
        group = probe.profile.peer_gpus if cfg["gpu_topology"] == "peer" else probe.profile.split_gpus
        if "," in group and entry.get("gpu") == ",".join(reversed(group.split(","))):
            cfg["gpu_order"] = "reverse"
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
        if key == "peer_devices" and cfg["gpu_topology"] == "peer":
            cards = _card_ids(value)
            if cards is not None and _card_ids(entry.get("gpu")) == cards:
                continue
        if key == "gpu_device" and entry.get("gpu") == str(value) and cfg["gpu_topology"] == "single":
            continue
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
        if trial["status"] == "OK" and not trial.get("anomalies") and trial[metric] > best[metric]:
            best = trial
        if len(checks) >= min(remaining, 2) or _host_memory_failed(checks):
            break
    return checks


def _screen_levels(factors, trials, metric):
    """Only prune tuning knobs with two independent, matched losses. Keep the original measurements."""
    screened = []
    for factor in factors:
        if factor.name not in ("spec", "draft_experts", "pool_workers", "prefill_cpu_share") or len(factor.levels) < 2:
            screened.append(factor)
            continue
        groups = {}
        for trial in trials:
            cfg = trial.get("config", {})
            if (trial.get("status") != "OK" or trial.get("anomalies") or trial.get("cached")
                    or trial.get("valid_reps", 0) < 2 or trial.get("spread_pct", 100) > 5
                    or not trial.get(metric) or factor.name not in cfg):
                continue
            key = config_key({k: v for k, v in cfg.items() if k != factor.name})
            groups.setdefault(key, {})[cfg[factor.name]] = trial[metric]
        kept = []
        for level in factor.levels:
            ratios = [g[level] / max(g.values()) for g in groups.values() if level in g and len(g) > 1]
            if len(ratios) < 2 or max(ratios) >= .85:
                kept.append(level)
        if kept and kept != factor.levels:
            diagnostics.event("screen", factor=factor.name, kept=kept)
            screened.append(Factor(factor.name, kept, factor.footprint_relevant, factor.description, factor.lossy))
        else:
            screened.append(factor)
    return screened


def _size_context(cfg, probe, uc, args, *, anchor=False):
    if (uc.name != "multi-user" or "max_context" in _parse_pins(args.pin)
            or "max_context" in _parse_kv_pairs(args.factor)):
        return cfg
    limit = shared_context(probe, cfg, args.parallel or uc.parallel, args.max_ctx)
    return dict(cfg, max_context=limit if anchor else min(limit, cfg.get("max_context", limit)))


def _reserve_settings_match(row):
    """Older optimizers omitted explicit zero reserves from the engine command."""
    cfg = row.get("config") or {}
    flags = row.get("engine_flags") or []
    try:
        validate_reserves(cfg)
    except ValueError:
        return False
    for name in RESERVES:
        if cfg.get(name) == 0:
            flag = "--" + name.replace("_", "-")
            if flag not in flags or flags[flags.index(flag) + 1:flags.index(flag) + 2] != ["0"]:
                return False
    return True


def _trial_fit(fit, cfg):
    verdict = fit.check(cfg) if fit is not None else None
    if cfg.get("gpu_order") == "reverse" and (verdict is None or
            (verdict.ok and verdict.verdict not in ("fits", "ram"))):
        return FitVerdict(False, "unknown", "Reversed GPU order requires a confirmed placement plan.")
    return verdict


def _controlled_trials(anchor, factors, probe, pins, fixed_devices):
    """Vary one dimension at the measured context before screening combinations."""
    if anchor.get("status") != "OK" or anchor.get("anomalies"):
        return
    cfg = anchor["config"]
    levels = {f.name: f.levels for f in factors}
    window = cfg.get("spec", probe.gpu_plan.get("spec"))
    if window and "spec" in levels and "spec" not in pins and anchor.get("drafted"):
        yield dict(cfg, spec=0)
        # Low acceptance wastes verification work. High acceptance can amortize a longer window.
        direction = 1 if anchor["acceptance_pct"] >= 70 else -1
        choices = [v for v in levels["spec"] if v > 0 and (v - window) * direction > 0]
        if choices:
            yield dict(cfg, spec=min(choices, key=lambda v: abs(v - window)))
    if fixed_devices or "gpu_share" in pins or len(probe.hardware.gpus) < 2:
        return
    mode = cfg.get("gpu_topology", "single")
    modes = [mode] if "gpu_topology" in pins else levels.get("gpu_topology", [])
    for target in modes:
        if target not in ("single", "peer", "split"):
            continue
        candidate = dict(cfg, gpu_topology=target)
        candidate.pop("gpu_share", None)
        if target != mode:
            yield candidate
        if target == "single":
            continue
        cards = probe.profile.peer_gpus if target == "peer" else probe.profile.split_gpus
        group = [g for g in probe.hardware.gpus if str(g.index) in cards.split(",")]
        if len({(g.name, g.vram_mib) for g in group}) < 2:
            continue
        yield dict(candidate, gpu_order="reverse")
        for share in levels.get("gpu_share", []):
            if share != "auto" and len(share.split(",")) == len(group) and (target != mode or share != cfg.get("gpu_share")):
                yield dict(candidate, gpu_share=share)


def _memory_previews(probe, fit, anchor, candidates, factors):
    """Price exact variations with a bounded number of engine calls."""
    if fit is None:
        return []
    options = [("Basalt defaults" if c.get("source") == "stock" else f"Candidate {i}", c)
               for i, c in enumerate(candidates, 1)]
    if not options:
        options.append(("Starting profile", anchor))
        for name, title in (("max_context", "Context"), ("kv", "KV"), ("gpu_topology", "Placement")):
            levels = next((f.levels for f in factors if f.name == name), [])
            other = [v for v in levels if v != anchor.get(name, "single") and v != "pool"]
            if name == "max_context":
                other.sort(key=lambda v: abs(v - anchor.get(name, v)), reverse=True)
            for value in other[:3]:
                options.append((f"{title} {value}", normalize_trial({**anchor, name: value}, probe)))
    rows = []
    for title, cfg in options:
        mode = cfg.get("gpu_topology", "single")
        row = dict(title=title, mode=mode, context=cfg.get("max_context"), kv=cfg.get("kv"))
        rows.append(row)
        if mode == "pool" or cfg.get("source") == "saved":
            row["why"] = "No combined estimate for this profile."
            continue
        verdict = fit.check(cfg)
        mem = verdict.memory or {}
        row.update(verdict=verdict.verdict, why=verdict.why)
        if not mem:
            continue
        if any(row[k] and mem.get(k) and row[k] != mem[k] for k in ("context", "kv")):
            row.update(verdict="unknown", why="Basalt returned different settings.")
            continue
        row.update(context=mem.get("context") or row["context"], kv=mem.get("kv") or row["kv"],
                   cards=mem.get("cards") or [], host=mem.get("host") or {},
                   unified=probe.hardware.unified_memory, shared=mem.get("shared"))
    return rows


def _untested_placement(probe, uc):
    if {"peer", "split"}.intersection(probe.valid_modes):
        return " No second GPU was tested."
    if uc.driver == "server" and "pool" in probe.valid_modes:
        return " Pool mode can use the second card for this goal. It was not tested."
    return " Basalt found no supported multi-GPU placement for this pack and goal."


def _engine_default(anchor, pins, args, probe):
    """Omit tuning flags while retaining hard constraints and workload size."""
    if args.isolate or args.compare_config or (args.max_runs == 1 and not args.resume) or args.factor:
        return None
    cfg = dict(pins, source="stock")
    for key in ("max_context", "max_running", *RESERVES):
        if key in anchor:
            cfg[key] = anchor[key]
    if (args.min_kv != "auto" or probe.pack.arch == "glm5next") and "kv" in anchor:
        cfg["kv"] = anchor["kv"]
    return normalize_trial(_apply_vision(cfg, probe, args), probe)


def _kv_challenger(anchor, levels, probe, uc):
    if uc.name != "single" or anchor.get("kv") not in ("fp16", "int8"):
        return None
    other = "int8" if anchor["kv"] == "fp16" else "fp16"
    if other not in levels:
        return None
    candidate = normalize_trial(dict(anchor, kv=other), probe)
    if candidate.get("kv_resident") != anchor.get("kv_resident"):
        return None
    return candidate


def _workload_challenger(anchor, factors, levels, probe, uc, workload):
    # Vary just one supported, unpinned setting before the wider design.
    priorities = {"chat": ("prompt_cache", "kv_pool"), "followup": ("conversation_cache_mib", "prompt_cache"),
                  "coding": ("suffix_draft", "spec"), "service": ("kv_pool", "max_running"),
                  "prefill": ("prefill_cpu_share", "prefill")}
    for name in priorities.get(workload, ()):
        values = next((f.levels for f in factors if f.name == name), ())
        if name in anchor and len(values) > 1:
            other = next((v for v in reversed(values) if v != anchor[name]), None)
            if other is not None:
                return dict(anchor, **{name: other})
    return _kv_challenger(anchor, levels, probe, uc)


def _completed(row, workload):
    if row.get("status") != "OK":
        return False
    if workload in ("service", "followup"):
        service = row.get("service") or {}
        return service.get("failed") == 0 and service.get("unstarted") == 0
    return True


def _stock_gap(stock, candidate, uc, workload):
    """Positive means the challenger improves the actual workload objective."""
    if any(stock.get(k) != candidate.get(k) for k in ("context", "fixtures", "streams_total", "prompt_target")):
        return None
    pair = [stock, candidate]
    a, b = [selected_metric(row, uc.objective, workload, pair) for row in pair]
    key = a.get("metric_key")
    required = {"chat": "ttft_ms", "followup": "followup_ms", "prefill": "pp_tps",
                "service": "service_goodput_rps"}
    if not key or key != required.get(workload, key) or key != b.get("metric_key"):
        return None
    if a.get("metric_depth") != b.get("metric_depth"):
        return None
    left, right = a["metric_value"], b["metric_value"]
    if left <= 0 or right <= 0:
        return None
    def spread(row):
        if key == "pp_tps":
            return (row.get("prefill_spread_pct") or {}).get(str(a.get("metric_depth")), 0)
        if key == "ttft_ms":
            return row.get("ttft_spread_pct", 0)
        if key == "followup_ms":
            return row["service"].get("followup_spread_pct") or 0
        return row.get("spread_pct") or 0
    margin = max(3.0, *(spread(r) for r in pair))
    sign = -1 if key in ("ttft_ms", "followup_ms") else 1
    return sign * (right / left - 1) * 100, margin


def _stock_decision(stock, candidate, uc, workload, repeat):
    if not _completed(stock, workload):
        return candidate, "Basalt defaults did not complete the workload."
    if not _completed(candidate, workload):
        return stock, "The tuned profile did not complete the workload."
    gap = _stock_gap(stock, candidate, uc, workload)
    if gap is None or workload in ("memory", "quality"):
        return candidate, ""
    gain, margin = gap
    noisy = any(r.get("anomalies") for r in (stock, candidate))
    if abs(gain) <= margin or noisy:
        # Reverse load order. Do not promote a single lucky repeat.
        pair = repeat(candidate, stock)
        if pair:
            second, base = pair
            if not _completed(base, workload):
                if _completed(second, workload):
                    return second, "Basalt defaults failed the retest. Only the tuned profile completed it."
                return None, "Neither profile completed the retest."
            if not _completed(second, workload):
                return base, "Only Basalt defaults completed the retest."
            check = _stock_gap(base, second, uc, workload)
            if check and not any(r.get("anomalies") for r in pair):
                if check[0] > check[1] and gain > 0:
                    return second, "A reverse-order retest confirmed the tuned profile."
                return base, "Kept Basalt defaults after a close or noisy reverse-order comparison."
        if stock.get("anomalies") and not candidate.get("anomalies"):
            return candidate, "Basalt defaults were unstable. The comparison is inconclusive."
        return stock, "Kept Basalt defaults because the gain could not be confirmed."
    if gain < 0:
        return stock, "Basalt defaults won the matched workload comparison."
    return candidate, f"Tuned profile improved the workload score by {gain:.1f}% over Basalt defaults."


def _quick_plan(anchor, design, probe, uc, baseline, args, fit=None, levels=(), factors=()):
    """Preview and execution must prioritize the same first two candidates."""
    if args.isolate:
        pins = _parse_pins(args.pin)
        if args.isolate == "gpu":
            if "gpu_topology" in pins or "gpu_share" in pins:
                raise ValueError("Clear GPU mode and GPU share pins before comparing cards.")
            if "peer" not in probe.valid_modes or len(probe.hardware.gpus) < 2:
                raise ValueError("Basalt cannot use peer mode for this pack on the detected cards. "
                                 "Choose One card or turn off Quick comparison.")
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
    anchor = prefer_resident_kv(anchor, probe, levels, fit)
    configs = [_size_context(c, probe, uc, args) for c in design]
    # The sampled grid may never pair the long window with the original drafter.
    if anchor.get("spec", 0) > 1:
        draft = {k: anchor[k] for k in ("spec", "drafter", "suffix_draft") if k in anchor}
        configs = [dict(c, **draft) if c.get("max_context", 0) > anchor.get("max_context", 0)
                   else c for c in configs]
    choices = _quick_candidates(anchor, configs, probe, uc)
    if choices:
        preferred = prefer_resident_kv(choices[0], probe, levels, fit)
        if preferred != choices[0]:
            choices = _quick_candidates(anchor, [preferred, *choices], probe, uc)
            if preferred in choices:
                choices.remove(preferred)
                choices.insert(0, preferred)
    reference = None
    if (args.use_case == "auto" and args.workload == "auto" and uc.fixtures == "conv" and not args.max_runs and choices
            and choices[0].get("gpu_topology", "single") == anchor.get("gpu_topology", "single")
            and choices[0].get("spec") == anchor.get("spec")):
        reference = _auto_reference(choices[0], baseline, probe)
        if reference:
            anchor, choices[0] = choices[0], anchor
    challenger = _workload_challenger(anchor, factors, levels, probe, uc, args.workload)
    if challenger and not reference and not (choices and choices[0].get("max_context", 0) > anchor.get("max_context", 0)):
        choices = [challenger, *(c for c in choices if c != challenger)]
    return anchor, choices, reference


def _confirm_placement(base, other, uc, probe, measure, fit, reps, budget, reuse_pair):
    """Independent loads, outside the search ledger so repeats cannot become new winners."""
    key = uc.objective
    multi = dict(other["config"])
    mode = multi["gpu_topology"]
    single = dict(multi, gpu_topology="single")
    single.pop("gpu_order", None)
    single.pop("gpu_share", None)
    if mode == "split" and single.get("drafter") == "dmtp":
        single["drafter"] = "mtp"  # Same effective drafter as config_to_engine_flags.
    passes = max(3, reps)
    runs = []
    evidence = dict(baseline=base["trial_id"], candidate=other["trial_id"], metric=key,
                    passes=passes, runs=runs, confirmed=False, settings=diagnostics.settings(multi))

    def inconclusive(reason):
        evidence["reason"] = f"Kept one GPU. Placement comparison inconclusive because {reason}."
        return evidence

    flags = config_to_server_flags if uc.driver == "server" else config_to_engine_flags
    a_flags, b_flags = flags(single, probe), flags(multi, probe)
    def workload_flags(args):
        rest = list(args)
        for name in ("--gpu", "--gpu-mode", "--gpu-share"):
            if name in rest:
                i = rest.index(name)
                del rest[i:i+2]
        return rest

    if "--gpu-mode" not in b_flags or workload_flags(a_flags) != workload_flags(b_flags):
        return inconclusive("the engine settings could not be matched")
    reuse_pair = (reuse_pair and reps >= 3 and base["config"] == single
                  and not base.get("cached") and not other.get("cached"))
    if budget is not None and budget < (2 if reuse_pair else 4):
        return inconclusive("the run limit leaves too few loads for a repeat")
    if not fit and multi.get("gpu_order"):
        return inconclusive("reversed GPU order requires a placement plan")
    if fit:
        for cfg in (single, multi):
            verdict = _trial_fit(fit, cfg)
            if not verdict.ok or (cfg is single and verdict.verdict != "fits"):
                return inconclusive("the matched settings did not pass the fit check")

    first_workload = None
    for index, cfg in enumerate((single, multi, multi, single)):
        if reuse_pair and index < 2:
            row = (base, other)[index]
        else:
            print(f"GPU comparison {index + 1}/4 · {cfg['gpu_topology']} · {passes} passes",
                  file=sys.stderr, flush=True)
            diagnostics.event("gpu_load", position=index + 1, config=diagnostics.settings(cfg), reps=passes)
            row = measure(cfg, uc, passes)
        fresh = [w for w in row.get("waves", []) if w.get("phase") != "replay"][:passes]
        rate = float(row.get(key) or 0)
        # Adaptive passes still determine stability. Compare only the common
        # requested prefix so each load has the same mix of cold and warm work.
        if row.get("valid_reps", 0) > passes:
            rates = [w[key] for w in fresh] if fresh else row.get("decode_pass_tps", [])[:passes]
            rate = round(statistics.median(rates), 2) if len(rates) == passes else 0
        runs.append(dict(mode=cfg["gpu_topology"], status=row["status"], rate=rate if math.isfinite(rate) else None,
                         valid_reps=row.get("valid_reps", 0), flagged=bool(row.get("anomalies")),
                         context=row.get("context"), trial=row.get("trial_id")))
        if (row["status"] != "OK" or row.get("anomalies") or row.get("cached")
                or not math.isfinite(rate) or rate <= 0 or runs[-1]["valid_reps"] < passes):
            return inconclusive(f"load {index + 1} failed or lacked enough clean measurements")
        workload = (row.get("context"), row.get("fixtures"), row.get("streams_total"),
                    row.get("gen_tokens"), row.get("prompt_target"), row.get("prompt_calibrated"),
                    tuple((w["prompt_min"], w["prompt_max"], w["tokens"], w.get("cache_hit_pct"))
                          for w in fresh))
        if first_workload is None:
            first_workload = workload
        if workload != first_workload or row.get("context") != other.get("context"):
            return inconclusive("the measured workloads or cache reuse differed")

    a1, b1, b2, a2 = [r["rate"] for r in runs]
    gains = [(b1 / a1 - 1) * 100, (b2 / a2 - 1) * 100]
    evidence["gains_pct"] = gains
    evidence["confirmed"] = (b1 > a1 * GPU_GAIN and b2 > a2 * GPU_GAIN
                             and other[key] > base[key] * GPU_GAIN)
    if evidence["confirmed"] and not reuse_pair and min(b1, b2) <= base[key] * GPU_GAIN:
        evidence["confirmed"] = False
        return inconclusive("the repeat did not consistently beat the original one-GPU finalist by over 3%")
    evidence["reason"] = (f"Matched {mode} gains in opposite orders were {gains[0]:+.2f}% and {gains[1]:+.2f}%. "
                          + ("Both exceeded 3%." if evidence["confirmed"] else
                             "Kept one GPU because the gain did not exceed 3% consistently."))
    return evidence


def main(argv: list[str] | None = None) -> int:
    ap = _build_parser()
    a = ap.parse_args(argv)
    if a.timeout <= 0:
        ap.error("--timeout must be positive")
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
        if a.use_case in ("agents", "multi-user") and a.workload in ("conv", "struct", "prose", "prefill"):
            ap.error("Select a server workload for this goal.")
        if a.workload in ("coding", "chat", "service", "followup", "quality") and a.use_case == "max-context":
            ap.error("Choose Auto, Single stream or a server goal for this workload.")
        if a.workload == "memory" and a.no_fit_prune:
            ap.error("Memory optimization needs fit checks.")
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
    try:
        validate_reserves(pins, factor_overrides)
    except ValueError as exc:
        ap.error(str(exc))
    device = pins.pop("gpu_device", None)
    peer_selection = pins.pop("peer_devices", None)
    peer_devices = None
    if peer_selection is not None:
        if (pins.get("gpu_topology") != "peer" or "gpu_topology" in factor_overrides
                or a.isolate == "gpu" or not re.fullmatch(r"[0-9]+(,[0-9]+)+", peer_selection)):
            ap.error("Choose Peer and at least two visible GPUs in order, e.g. peer_devices=0,2.")
        peer_devices = [int(i) for i in peer_selection.split(",")]
    if device is not None:
        if type(device) is not int or device < 0 or len(_parse_kv_pairs(a.pin)["gpu_device"]) != 1:
            ap.error("Select a single visible GPU index.")
        if (pins.get("gpu_topology") != "single" or "gpu_share" in pins
                or "gpu_topology" in factor_overrides or a.isolate == "gpu"):
            ap.error("A GPU device pin requires One card without GPU comparisons or placement overrides.")
    try:
        probe = probe_system(model_path, engine_bin, bench_bin, device_bin, repo_root,
                             gpu_device=device, peer_devices=peer_devices)
    except ValueError as exc:
        ap.error(str(exc))
    diagnostics.hardware(probe)
    pack_identity = {key: getattr(probe.pack, key, "") for key in
                     ("model", "arch", "quant", "declared_quant", "base", "name", "tune")}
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
                pins=pins,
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
            print(json.dumps({"config_path": str(out_p) if valid else None, "config": inst_cfg, "valid": valid, "pack_identity": pack_identity,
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
            inst_cfg = recommend_instant_config(probe, baseline, USE_CASES["single"], fit_cache=inst_fit,
                                                pins=pins, min_kv=a.min_kv, max_ctx_cap=a.max_ctx)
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

    if (quick_pair and a.compare_config and not a.reps and uc_names == ["single"] and probe.pack.has_ple
            and 0 < probe.hardware.ram_available_mib * 1024**2 < probe.pack.total_bytes):
        reps = 2

    if a.compare_config and not quick_pair:
        ap.error("Compare requires Quick without advanced sweep options or targets.")
    if a.isolate and not quick_pair:
        ap.error("Controlled comparisons require Quick without advanced sweep options or targets.")
    if not a.reps and (a.isolate or (quick_pair and not a.compare_config)
                       or a.workload in ("coding", "chat", "service", "followup", "quality")
                       or a.use_case in ("agents", "multi-user")):
        reps = 3

    legacy_agents = False

    def workload(name):
        spec = USE_CASES[name]
        if name == "agents" and legacy_agents:
            spec = replace(spec, gen_tokens=256)
        if a.workload in ("coding", "chat", "service", "followup", "quality"):
            return replace(spec, driver="server", fixtures="coding" if a.workload == "coding" else "conversation")
        if a.workload in ("conv", "struct", "prose"):
            return replace(spec, fixtures=a.workload)
        if spec.driver == "server":
            return replace(spec, fixtures="conversation")
        # Use the same conversation and prefill tests on both candidates.
        # Wider searches keep structured and prose generation as well.
        if quick_pair and name == "single":
            return replace(spec, fixtures="conv")
        return spec

    if do_run and any(workload(name).driver == "server" for name in uc_names) and probe.hardware.python_error:
        ap.error(f"Basalt server Python check failed. {probe.hardware.python_error} "
                 "Run uv sync --frozen in the Basalt folder and select its .venv interpreter.")
    resolved_model = str(Path(model_path).resolve())
    fit_cache = None if a.no_fit_prune else FitCache(engine_bin, resolved_model, probe)
    if not do_run:
        uc = workload(uc_names[0])
        requested = "peer" if a.isolate == "gpu" else pins.get("gpu_topology")
        support = {mode: mode in probe.valid_modes for mode in ("peer", "split")
                   if not probe.mode_plans.get(mode, {}).get("inconclusive")}
        peer_plan = probe.mode_plans.get("peer", {})
        if peer_selection is not None:
            support = {f"peer:{peer_selection}": support["peer"]} if "peer" in support else {}
        elif "peer" in probe.valid_modes or peer_plan.get("rejected"):
            support["peer_devices"] = probe.profile.peer_gpus if "peer" in probe.valid_modes else str(probe.profile.main_gpu)
            support["rejected"] = peer_plan.get("rejected", {})
            support["group_error"] = peer_plan.get("group_error")
        if a.json and requested in ("peer", "split") and requested not in probe.valid_modes:
            if probe.mode_plans.get(requested, {}).get("inconclusive"):
                reason = f"Basalt could not check {requested} placement. Retry the preview."
            else:
                detail = probe.mode_plans.get(requested, {}).get("error")
                reason = f"Basalt cannot use {requested} with this pack on the detected GPUs."
                if isinstance(detail, str) and detail.strip():
                    reason = f"{requested.capitalize()} unavailable. " + detail.strip().rstrip(".") + "."
                if peer_selection is not None:
                    reason += " Choose different cards or select Peer again for automatic selection."
                else:
                    reason += " Choose No comparison." if a.isolate == "gpu" else " Set GPU mode to Auto."
            print(json.dumps(dict(mode="placement-blocked", valid=False, planned_configs=0,
                                  placement_support=support, blocked=reason, pack_identity=pack_identity,
                                  capabilities=capabilities(probe))))
            return 0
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
                probe, baseline, uc, max_ctx_cap=a.max_ctx, parallel_override=a.parallel or None, min_kv=a.min_kv, pins=pins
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
                levels = next((f.levels for f in factors if f.name == "kv"), ())
                anchor, choices, reference = _quick_plan(anchor, cfgs, probe, uc, baseline, a, fit_cache, levels, factors)
            except ValueError as exc:
                ap.error(str(exc))
            planned = min(a.max_runs if a.max_runs > 0 else 2, 2, 1 + len(choices))
            oa_name = "Forge vs saved profile · matched context and RAM reserve" if a.compare_config else "Quick comparison"
            if reference:
                oa_name = "Auto · native context first, second profile if below community target"
            preview_candidates = [anchor, *choices[:max(0, planned - 1)]]
            preview_candidates = [normalize_trial(_apply_vision(c, probe, a), probe)
                                  for c in preview_candidates]
            anchor = preview_candidates[0]
        else:
            anchor = normalize_trial(_apply_vision(anchor, probe, a), probe)
        tuned_anchor = anchor
        stock = _engine_default(anchor, pins, a, probe)
        if stock:
            planned = min(planned + 1, a.max_runs or planned + 1)
            if preview_candidates:
                preview_candidates = [stock, *preview_candidates][:planned]
                anchor = stock
            oa_name += " + Basalt defaults"
        # Show which levels the initial design actually uses. Extra columns
        # beyond the array's capacity stay fixed until a later refinement.
        design = preview_candidates or [
            normalize_trial(_size_context(c, probe, uc, a), probe) for c in cfgs]
        factor_plan = []
        for factor in factors:
            sampled = []
            for cfg in design:
                if factor.name in cfg and cfg[factor.name] not in sampled:
                    sampled.append(cfg[factor.name])
            factor_plan.append(dict(name=factor.name, levels=factor.levels, sampled=sampled,
                                    description=factor.description))
        plan_doc = {
            "pack_identity": pack_identity,
            "mode": "plan-only",
            "capabilities": capabilities(probe, factors),
            "memory_previews": _memory_previews(probe, fit_cache, anchor, preview_candidates, factors),
            "model": probe.pack.model or probe.pack.arch,
            "quant": probe.pack.quant,
            "valid_modes": probe.valid_modes,
            "single_gpu": probe.profile.main_gpu,
            "peer_devices": probe.profile.peer_gpus if "peer" in probe.valid_modes else None,
            "baseline_matches": len(baseline.top_matches),
            "reference": comparable_reference(baseline, probe, anchor, uc.fixtures) if uc.driver == "bench" else None,
            "use_case": uc.name,
            "orthogonal_array": oa_name,
            "planned_configs": planned,
            "workload": a.workload,
            "repetitions": reps,
            "fixtures": uc.fixtures,
            "anchor": anchor,
            "candidates": preview_candidates,
            "factors": factor_plan,
        }
        if uc.name == "max-context":
            plan_doc["memory_context"] = memory_context(probe, tuned_anchor, factors, pins, a.max_ctx, fit_cache)
        if device is None:
            plan_doc["placement_support"] = support
        if a.isolate == "gpu":
            loads = 4 if reps >= 3 else 6
            plan_doc["placement_check"] = (
                f"The {a.max_runs}-run limit prevents confirmation. Allow {loads} loads for both orders."
                if 0 < a.max_runs < loads else
                f"Up to {loads} loads if one GPU fits and both measurements are stable. Peer must beat one GPU by more than 3% in both orders.")
        elif "gpu_topology" not in pins and any(
                f.name == "gpu_topology" and "single" in f.levels and len(f.levels) > 1 for f in factors):
            plan_doc["placement_check"] = "A multi-GPU lead above 3% can trigger four extra loads within the run limit."
        diagnostics.event("plan", anchor=diagnostics.settings(anchor), trials=planned, reps=reps)
        if a.json:
            print(json.dumps(plan_doc, indent=2))
        else:
            print(f"basalt-optimize (plan only, pass --run to execute)")
            for row in plan_doc["memory_previews"]:
                print(f"{row['title']} · {row['mode']} · {row['context']} tokens · {row['kv']} KV "
                      f"· {row.get('verdict', 'unknown')} {row.get('why', '')}")
                for card in row.get("cards", []):
                    if type(card.get("used")) is int:
                        print(f"  GPU {card.get('visible', '?')} estimated {card['used'] / 2**30:.2f} GiB")
            if estimate := plan_doc.get("memory_context"):
                if "tokens" in estimate:
                    print(f"Estimated without SSD spill: {estimate['tokens']:,} tokens, "
                          f"{estimate['kv']} KV, {estimate['gpu_topology']} GPU mode.")
                else:
                    print("No SSD-free estimate. " + estimate["reason"])
            if plan_doc.get("placement_check"):
                print(plan_doc["placement_check"])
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
    previous = ledger.all_results()
    if any(not _reserve_settings_match(row) for row in previous):
        ap.error("Cannot verify the original memory reserves. Start a new run to apply the current settings.")
    grading = {t.get("quality_version", 1) for t in previous if t.get("answers")}
    if a.workload == "quality" and grading and grading not in ({1}, {2}):
        ap.error("This run contains incompatible answer scores. Start a new Quality run.")
    quality_version = 1 if grading == {1} else 2
    probe_path = out_dir / "probe.json"
    prior_probe: dict[str, Any] | None = None
    if previous and probe_path.is_file():
        try:
            loaded_probe = json.loads(probe_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            loaded_probe = None
        if isinstance(loaded_probe, dict):
            prior_probe = loaded_probe
    peer_inconclusive = _peer_probe_inconclusive(probe)
    if isinstance(prior_probe, dict) and peer_selection is None and peer_inconclusive:
        prior_profile = prior_probe.get("profile")
        prior_modes = prior_probe.get("valid_modes")
        prior_group = prior_profile.get("peer_gpus") if isinstance(prior_profile, dict) else None
        if (isinstance(prior_modes, list) and "peer" in prior_modes
                and isinstance(prior_group, str) and "," in prior_group):
            # Keep the last verified Peer placement when this probe could not confirm one.
            probe.profile.peer_gpus = prior_group
            if "peer" not in probe.valid_modes:
                probe.valid_modes.append("peer")
            prior_plans = prior_probe.get("mode_plans")
            if isinstance(prior_plans, dict) and isinstance(prior_plans.get("peer"), dict):
                probe.mode_plans["peer"] = prior_plans["peer"]
    if (isinstance(prior_probe, dict) and peer_selection is None
            and _used_peer_placement(previous)):
        changed = _auto_peer_group_changed(prior_probe, probe, pins, factor_overrides)
        if changed:
            print(json.dumps({"error": changed}) if a.json else f"error: {changed}",
                  file=sys.stdout if a.json else sys.stderr)
            return 2
    if not (isinstance(prior_probe, dict) and peer_inconclusive):
        ledger.save_json("probe.json", probe.to_dict())
        ledger.save_json("baseline.json", baseline.to_dict())

    cache = MeasurementCache(out_dir.resolve().parent / ".forge-cache", repo_root,
                             engine_bin, bench_bin, resolved_model, probe,
                             enabled=a.reuse_measurements and fit_cache is not None)
    if a.reuse_measurements and not cache.enabled:
        print("Measurement reuse unavailable: missing identity or fit checks disabled.", file=sys.stderr)
    # Without a complete machine and model identity only deduplicate this invocation.
    fingerprint = cache.fingerprint or str(time.time_ns())
    legacy_prompts = {t.get("use_case") for t in previous
                      if t.get("status") == "OK" and ("prompt_target" not in t or t.get("legacy_prompt"))}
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
            **({"server_python": sys.executable} if uc.driver == "server" else {}),
            "measurement_version": (4 if uc.driver == "server" and uc.name not in legacy_prompts
                                    else 3 if uc.name == "agents" and not legacy_agents else 2),
            **({"quality_version": quality_version} if a.workload == "quality" else {}),
            "fingerprint": fingerprint,
            "workload": asdict(uc),
            "priority": a.workload,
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

    def measure(cfg, uc, passes, tid="", contender=0.0):
        if uc.driver == "server":
            return run_server_trial(
                engine_bin, resolved_model, cfg, probe, uc,
                parallel=a.parallel or None, reps=passes, timeout_s=a.timeout, min_tgs=a.min_tgs,
                calibrate=uc.name not in legacy_prompts,
                priority=a.workload if tid else "",
                quality_version=quality_version,
            )
        return run_bench_trial(
            bench_bin, resolved_model, cfg, probe, uc, contender_tps=contender,
            reps=passes, timeout_s=a.timeout, min_tgs=a.min_tgs, trial_id=tid if a.json else "",
            repeat_close=bool(a.full and tid and uc.name == "single" and not a.exhaustive
                              and a.workload in ("auto", "conv", "struct", "prose", "coding", "throughput")),
        )

    def execute_cfg(cfg: dict[str, Any], uc: Any, context: dict[str, Any], *,
                    confirm=False, retry_key="", recheck=False, reuse_only=False, retest_pair=None) -> dict[str, Any] | None:
        nonlocal trial_counter
        if not (a.compare_config or a.isolate or retry_key or cfg.get("source") == "stock"):
            cfg = _size_context(cfg, probe, uc, a)
        if not retry_key or confirm:
            cfg = _apply_vision(cfg, probe, a)
        cfg = normalize_trial(cfg, probe)
        if any(cfg.get(name) == 0 for name in RESERVES):
            context = dict(context, explicit_zero_reserves=True)
        ckey = retry_key or config_key({"config": cfg, "context": context})
        existing = ledger.get(ckey)
        reusable = (not a.compare_config and not a.isolate and not confirm and existing is not None
                    and existing.get("status") == "OK" and not existing.get("anomalies"))
        if reuse_only:
            return existing if reusable else None
        tid = f"t{offset + trial_counter + 1:03d}"
        retrying = bool(confirm and (a.retry_flagged or a.retry_trial or recheck))
        res = None if reusable or confirm or a.compare_config or a.isolate else cache.get(ckey, uc)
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
        fit_fields: dict[str, Any] = {}
        fv = _trial_fit(fit_cache, cfg)
        if fv is not None:
            fit_verdict = fv.verdict
            fit_fields = _fit_record(fv)
            diagnostics.event("fit", trial=existing["trial_id"] if reusable and fv.ok else tid,
                              config=diagnostics.settings(cfg), ok=fv.ok,
                              verdict=fv.verdict, free_vram_min_mib=fv.free_vram_min_mib,
                              experts_on_gpu_share=fv.experts_on_gpu_share, host_ram_mib=fv.host_ram_mib,
                              placements=fv.placements)
            if not fv.ok:
                trial_counter += 1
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

        if reusable:
            if fit_verdict is not None:
                existing["fit_verdict"] = fit_verdict
                existing.update(fit_fields)
                if a.workload == "memory":
                    existing["headroom_mib"] = fv.free_vram_min_mib
            refresh_picks(uc)
            return existing

        trial_counter += 1
        retry_field = f" retry={quote(retry_reason, safe='')}" if retry_reason else ""
        ledger.record_pending(tid, ckey, cfg, retry_reason)
        diagnostics.event("trial_start", trial=tid, goal=uc.name, reps=reps, retry=bool(retry_reason),
                          config=diagnostics.settings(cfg))
        if res is not None:
            print(f"Reusing a matching measurement for {tid}.", file=sys.stderr)
        else:
            print(f"[{tid}] RUNNING tg=0 pp=0 ctx={cfg.get('max_context') or 0} (0s){retry_field}", file=sys.stderr, flush=True)
            contender = max((float(t.get("tg_tps") or 0.0) for t in ledger.all_results()
                             if t.get("use_case") == uc.name and t.get("status") == "OK"
                             and not t.get("anomalies") and t.get("context") == cfg.get("max_context")
                             and t.get("fixtures") == uc.fixtures), default=0.0)
            thermal_before = diagnostics.thermal_count(probe, cfg)
            started = time.monotonic()
            res = measure(cfg, uc, reps, tid, contender)
            if uc.driver == "bench":
                res.update(diagnostics.power_metrics(probe, cfg, started, res))
            if diagnostics.thermal_count(probe, cfg) > thermal_before:
                res.setdefault("anomalies", []).append("NVIDIA reported thermal throttling during this trial. "
                                                       "Let the system cool and rerun it.")
        if uc.driver == "bench" and res.get("status") == "OK":
            res["reference"] = comparable_reference(baseline, probe, cfg, res.get("fixtures"))
        if not res.get("cached") and not res.get("anomalies") and not a.isolate:
            cache.put(ckey, uc, res)
        rec = {"trial_id": tid, "config_key": ckey, "config": cfg, "use_case": uc.name, **res}
        if retest_pair is not None:
            rec["retest_pair"] = retest_pair
        if a.workload == "memory" and fit_cache is not None:
            rec["headroom_mib"] = fv.free_vram_min_mib
        if fit_verdict:
            rec["fit_verdict"] = fit_verdict
            rec.update(fit_fields)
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

    def confirm_finalists(uc, rows):
        pair = gpu_finalists(rows, probe, uc.objective)
        if not pair or "gpu_topology" in pins or _host_memory_failed(rows):
            return
        base, other = pair
        controlled = a.isolate == "gpu" and not (a.retry_flagged or a.retry_trial)
        if base.get("anomalies") or other.get("anomalies"):
            return
        if not controlled and other[uc.objective] <= base[uc.objective] * GPU_GAIN:
            return
        budget = a.max_runs - trial_counter if a.max_runs else None
        def placement_load(cfg, goal, passes):
            nonlocal trial_counter
            trial_counter += 1
            return measure(cfg, goal, passes)

        evidence = _confirm_placement(base, other, uc, probe, placement_load, fit_cache, reps, budget, controlled)
        other["gpu_confirmation"] = evidence
        diagnostics.event("gpu_confirmation", **evidence)
        view = build_result_view(rows, uc.objective, use_case=uc.name, probe=probe)
        ledger.record_picks(uc.name, uc.objective, view["picks"])

    def finalize(uc_final, final_trials, effects_last, morris_last, ceiling_info, oob_final):
        def candidates():
            complete = [t for t in final_trials if _completed(t, a.workload)]
            return profile_candidates(complete, probe, uc_final.objective)

        eligible, gpu_note = candidates()
        stock = next((t for t in reversed(eligible) if t["config"].get("source") == "stock"), None)
        if stock and uc_final.name != "max-context" and a.workload not in ("memory", "quality"):
            eligible = [t for t in eligible if t["config"].get("source") != "stock"] or [stock]
        picks = select_picks(eligible, metric_key=uc_final.objective)
        best = picks.get("balanced") or picks.get("fastest")
        reason = "Highest measured throughput among eligible profiles."
        mc_pick = picks.get("max_context")
        if mc_pick and uc_final.name == "max-context":
            best = mc_pick
            reason = "Largest successful measured context, using throughput to break ties."
        elif best and mc_pick:
            base = best
            longer = sorted(
                (t for t in eligible
                 if int(t.get("context") or 0) > int(base.get("context") or 0)),
                key=lambda t: (int(t.get("context") or 0), float(t.get(uc_final.objective, 0) or 0)),
                reverse=True,
            )
            longest = longer[0] if longer else None
            chosen = None
            chosen_gap = 0.0
            chosen_tolerance = CONTEXT_TOLERANCE_PCT
            for candidate in longer:
                gap_info = _context_gap(base, candidate, uc_final.objective)
                if gap_info and gap_info[2]:
                    chosen, chosen_gap, chosen_tolerance = candidate, gap_info[0], gap_info[1]
                    break
            if chosen is not None:
                warning = _trial_warning_text(chosen)
                if chosen_gap <= CONTEXT_TOLERANCE_PCT + 1e-6 and chosen is longest:
                    reason = (f"At {chosen['context']:,} tokens the longest tested profile was within 3% "
                              f"of the balanced profile at {base['context']:,} tokens.")
                elif chosen is longest:
                    reason = (f"At {chosen['context']:,} tokens the longest tested profile was "
                              f"{max(0.0, chosen_gap):.1f}% slower than the profile at {base['context']:,} tokens, "
                              f"within the measurement spread ({chosen_tolerance:.1f}%). Kept the longer context.")
                else:
                    limit = ("3" if chosen_tolerance <= CONTEXT_TOLERANCE_PCT + 1e-6
                             else f"{chosen_tolerance:.1f}")
                    reason = (f"At {chosen['context']:,} tokens the longer profile was within {limit}% "
                              f"of the balanced profile at {base['context']:,} tokens.")
                    if longest is not None:
                        long_gap = _context_gap(base, longest, uc_final.objective)
                        if long_gap and not long_gap[2]:
                            long_limit = ("3" if long_gap[1] <= CONTEXT_TOLERANCE_PCT + 1e-6
                                          else f"{long_gap[1]:.1f}")
                            reason += (f" The profile at {longest['context']:,} tokens was more than "
                                       f"{long_limit}% slower.")
                            long_warning = _trial_warning_text(longest)
                            if long_warning:
                                reason += f" The longer profile was flagged: {long_warning}."
                if warning:
                    reason += (f" Measurements at the selected longer profile were flagged: {warning}."
                               " Use Rerun unstable trials to recheck it.")
                best = chosen
            elif longest is not None:
                gap_info = _context_gap(base, longest, uc_final.objective)
                if gap_info:
                    _, tolerance, _ = gap_info
                    limit = "3" if tolerance <= CONTEXT_TOLERANCE_PCT + 1e-6 else f"{tolerance:.1f}"
                    reason = (f"Forge kept {base['context']:,} tokens because the profile at "
                              f"{longest['context']:,} tokens was more than {limit}% slower.")
                    if tolerance > CONTEXT_TOLERANCE_PCT + 1e-6:
                        reason += f" That is beyond the measurement spread ({tolerance:.1f}%)."
                    warnings = []
                    for trial in longer:
                        warning = _trial_warning_text(trial)
                        if warning and warning not in warnings:
                            warnings.append(warning)
                    if warnings:
                        reason += (f" Longer profiles were flagged: {'; '.join(warnings)}."
                                   " Use Rerun unstable trials before giving up this context.")
        if best and a.workload in ("chat", "followup", "service", "quality", "memory", "prefill", "throughput", "coding"):
            best, reason = workload_pick(eligible, uc_final.objective, a.workload, best)
        if stock and best and stock not in eligible:
            def repeat(tuned, default):
                if a.retry_flagged or a.retry_trial or (a.max_runs and trial_counter + 2 > a.max_runs):
                    return None
                pair = []
                pair_id = f"t{offset + trial_counter + 1:03d}"
                # Preserve the original measurements if a paired reload is interrupted.
                for prior in (tuned, default):
                    context = dict(context_for(uc_final), repeat_of=prior["trial_id"])
                    row = execute_cfg(dict(prior["config"]), uc_final, context, confirm=True,
                                      recheck=True, retest_pair=pair_id)
                    pair.append(row)
                    all_trials.append(row)
                    final_trials.append(row)
                    if len(pair) == 1 and _host_memory_failed([row]):
                        return None
                return pair

            best, note = _stock_decision(stock, best, uc_final, a.workload, repeat)
            eligible, gpu_note = candidates()
            if best and best not in eligible:
                best = next((t for t in reversed(eligible) if t["config"].get("source") == "stock"), None)
                note = "Kept Basalt defaults because the repeat did not confirm GPU placement."
            if note:
                reason = note
        if a.compare_config and best:
            other = next((t for t in final_trials if t is not best and t["status"] == "OK"), None)
            name = "Saved profile" if best["config"].get("source") == "saved" else "Forge"
            reason += (f" {name} selected at {best['tg_tps']:.2f} vs {other['tg_tps']:.2f} t/s "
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
            if len(probe.hardware.gpus) > 1:
                attempted = [t for t in final_trials if (t.get("config") or {}).get("gpu_topology", "single") != "single"]
                if not attempted:
                    reason += _untested_placement(probe, uc_final)
                elif not any(t["status"] == "OK" for t in attempted):
                    reason += " No multi-GPU trial completed successfully."
                elif a.isolate == "gpu" and not gpu_note:
                    if any(t["status"] == "OK" and t["config"].get("gpu_topology") == "single" for t in final_trials):
                        reason += " Only one order ran because Forge could not confirm the model fits on one card."
                    else:
                        reason += " One GPU did not complete the workload, so the reverse order was skipped."
                elif not gpu_note:
                    reason += " Forge measured multi-GPU placement."
            if gpu_note:
                reason += " " + gpu_note
            cfg_path = _publish_config(engine_bin, a.config_out or (out_dir / "basalt_config.json"),
                                       best["config"], resolved_model, probe, a.serve_port, publish_errors)
            if cfg_path:
                recommendation = describe_selection(
                    best, probe, baseline, reason,
                    candidates=eligible, objective=uc_final.objective, workload=a.workload, measured=final_trials,
                )
                ceiling = (ceiling_info or {}).get("ceiling_ctx") or 0
                if ceiling > best["context"] and ceiling_info.get("measured"):
                    recommendation["reason"] += (
                        f" The separate fit probe reached {ceiling:,} tokens. Only benchmark trials "
                        f"can set the saved limit of {best['context']:,} tokens.")
                longest = select_picks(final_trials, uc_final.objective)["max_context"]
                recommendation["pick"] = "max_context" if best is longest else "balanced"
                if a.workload in ("chat", "followup", "service", "quality", "memory", "prefill", "throughput", "coding"):
                    recommendation["priority"] = a.workload
                    recommendation["pick"] = "balanced"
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
        outcome = {"trials": all_trials, "workload": a.workload, "ceiling": ceiling_info, "recommendation": recommendation,
                   "pack_identity": pack_identity,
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
            print(format_terminal_report(
                probe, baseline, final_trials, effects_last, morris_last, oob_final,
                engine_bin=engine_bin, model_path=resolved_model,
                metric_key=uc_final.objective, ceiling_info=ceiling_info,
            ))
            if cfg_path:
                print(recommendation["reason"], "Confidence:", recommendation["confidence"])
                if recommendation.get("memory_note"):
                    print(recommendation["memory_note"])
                if recommendation.get("close_note"):
                    print(recommendation["close_note"])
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
                try:
                    prior = json.loads(summary_path.read_text(encoding="utf-8"))
                except (OSError, ValueError):
                    prior = None
                print(json.dumps({**(prior if isinstance(prior, dict) else {}), "retry_unchanged": True}))
            return 0
        # Check the whole selection before writing any replacement trial.
        for row in targets:
            saved = row["config"]
            if normalize_trial(_apply_vision(dict(saved), probe, a), probe) != saved:
                print(f"Cannot retry {row['trial_id']} with its original settings. Start a new run.",
                      file=sys.stderr)
                return 2
        # Targeted retries also republish clean results from the original run.
        for row in previous:
            if (row.get("use_case") in target_names and row.get("status") == "OK"
                    and not row.get("anomalies") and row.get("config_key") and row.get("config")):
                uc = workload(row["use_case"])
                execute_cfg(dict(row["config"]), uc, context_for(uc), retry_key=row["config_key"])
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
        confirm_finalists(uc_final, final_trials)
        return finalize(uc_final, final_trials, saved_effects, saved_morris, ceiling_info,
                        saved_oob)

    for uc_name in uc_names:
        if a.max_runs > 0 and trial_counter >= a.max_runs:
            break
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
            probe, baseline, uc, max_ctx_cap=a.max_ctx, parallel_override=a.parallel or None, min_kv=a.min_kv, pins=pins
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
                levels = next((f.levels for f in factors if f.name == "kv"), ())
                first, quick_choices, reference = _quick_plan(anchor, design, probe, uc, baseline, a, fit_cache, levels, factors)
            except ValueError as exc:
                ap.error(str(exc))
        # Reserve the last available trial for the goal's anchor.
        stock_cfg = _engine_default(first, pins, a, probe)
        if previous and not any((t.get("config") or {}).get("source") == "stock" for t in previous):
            stock_cfg = None  # Preserve interrupted runs started with an older design.
        stock_row = execute_cfg(stock_cfg, uc, context, reuse_only=a.max_runs == trial_counter + 1) if stock_cfg else None
        if stock_row:
            all_trials.append(stock_row)
            if _host_memory_failed([stock_row]):
                trials_by_uc[uc.name] = [stock_row]
                return finalize(uc, [stock_row], [], [], None, {})
        anchor_res = execute_cfg(first, uc, context)
        uc_trials.append(anchor_res)
        all_trials.append(anchor_res)

        if has_targets and not a.exhaustive and meets_targets(
            anchor_res, target_tps=a.target_tps, target_pp_tps=a.target_pp_tps,
            target_ctx=a.target_ctx, min_stream_tps=a.min_stream_tps,
        ):
            print("Target met by baseline anchor config; stopping early.", file=sys.stderr if a.json else sys.stdout)
            if stock_row:
                uc_trials.insert(0, stock_row)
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
        adaptive = (a.full and not a.exhaustive and not has_targets and not factor_overrides
                    and not a.confirm and uc.name == "single" and a.workload in ("auto", "throughput"))
        if quick_choices is None and not factor_overrides:
            levels = next((f.levels for f in factors if f.name == "kv"), ())
            candidate = _workload_challenger(anchor, factors, levels, probe, uc, a.workload)
            if candidate and (not a.max_runs or trial_counter < a.max_runs):
                trial = execute_cfg(candidate, uc, context)
                uc_trials.append(trial)
                all_trials.append(trial)
        if adaptive:
            for candidate in _controlled_trials(anchor_res, factors, probe, pins, peer_devices or device is not None):
                if a.max_runs > 0 and trial_counter >= a.max_runs:
                    break
                if candidate.get("gpu_order") and not _trial_fit(fit_cache, candidate).ok:
                    continue
                trial = execute_cfg(candidate, uc, context)
                uc_trials.append(trial)
                all_trials.append(trial)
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
                if adaptive and len(uc_trials) >= 4:
                    cur_factors = _screen_levels(cur_factors, uc_trials, metric_key)
                    if any(c.get(f.name) not in f.levels for f in cur_factors if f.name in c):
                        continue
                if quick_pair and sum(t["status"] == "OK" for t in uc_trials) >= 2:
                    break
                if quick_pair and (len(uc_trials) + int(stock_row is not None) >= 4 or _host_memory_failed(uc_trials)):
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
                if not a.isolate and not a.compare_config and uc.name != "max-context":
                    def context_loss():
                        picks_now = select_picks(uc_trials, metric_key=metric_key)
                        longer = picks_now.get("max_context")
                        shorter = picks_now.get("balanced") or picks_now.get("fastest")
                        if not longer or not shorter or longer is shorter:
                            return None
                        if int(longer.get("context") or 0) <= int(shorter.get("context") or 0):
                            return None
                        gap_info = _context_gap(shorter, longer, metric_key)
                        if not gap_info or gap_info[0] <= 0:
                            return None
                        return shorter, longer, gap_info

                    initial_loss = context_loss()
                    if initial_loss:
                        shorter, longer, _ = initial_loss
                        unstable = []
                        for trial in (longer, shorter):
                            if _trial_warning_text(trial) and all(trial is not old for old in unstable):
                                unstable.append(trial)
                        for trial in unstable:
                            if a.max_runs > 0 and trial_counter >= a.max_runs:
                                break
                            print(f"Re-measuring unstable {int(trial.get('context') or 0):,}-token "
                                  f"trial {trial.get('trial_id')} before choosing a shorter context.",
                                  file=sys.stderr, flush=True)
                            fresh = execute_cfg(trial["config"], uc, context, confirm=True, recheck=True)
                            uc_trials.append(fresh)
                            all_trials.append(fresh)
                    after_retry = context_loss()
                    if after_retry:
                        shorter, longer, (_, _, keep_longer) = after_retry
                        if not keep_longer and len(uc_trials) < 4 and (a.max_runs <= 0 or trial_counter < a.max_runs):
                            levels = next((f.levels for f in factors if f.name == "max_context"), ())
                            middle = _middle_context_level(levels, int(shorter["context"]), int(longer["context"]))
                            if middle is not None:
                                cfg_mid = dict(shorter["config"])
                                cfg_mid["max_context"] = middle
                                existing_sigs = {
                                    str(sorted((t.get("config") or {}).items())) for t in uc_trials
                                }
                                if str(sorted(cfg_mid.items())) not in existing_sigs:
                                    print(f"Trying middle context {middle:,} tokens after the longer profile lost.",
                                          file=sys.stderr, flush=True)
                                    mid_trial = execute_cfg(cfg_mid, uc, context)
                                    uc_trials.append(mid_trial)
                                    all_trials.append(mid_trial)
                break
            stable = [t for t in uc_trials if t["status"] == "OK" and not t.get("anomalies")]
            evidence = stable if adaptive and len(stable) >= 3 else uc_trials
            uc_effects, predicted = taguchi_main_effects(cur_factors, evidence, metric_key=metric_key)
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
            if adaptive:
                cur_factors = _screen_levels(cur_factors, uc_trials, metric_key)

        if stock_row:
            uc_trials.insert(0, stock_row)
        if uc_name == uc_names[-1]:
            confirm_finalists(uc, uc_trials)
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

    uc_final = workload(next(reversed(trials_by_uc)))
    final_trials = trials_by_uc[uc_final.name]
    final_factors = factors_by_uc.get(uc_final.name, [])
    effects_last = effects_by_uc.get(uc_final.name, [])
    morris_last = morris_by_uc.get(uc_final.name, [])
    return finalize(uc_final, final_trials, effects_last, morris_last, ceiling_info,
                    detect_out_of_bounds(final_factors, final_trials))
