"""Trial scheduling and pruning rules."""
from . import diagnostics
from .drivers import HOST_MEMORY_ERROR
from .factors import Factor, config_key
from .report import select_picks


def _host_memory_failed(trials):
    return any(HOST_MEMORY_ERROR.search(str(t.get("error", ""))) for t in trials)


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
