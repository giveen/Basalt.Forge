"""Terminal, JSON, basalt_config.json, and self-contained HTML reporting for basalt-optimize."""
from __future__ import annotations

import html
import json
import math
from pathlib import Path
from typing import Any

from .baselines import BaselineSummary
from .doe import MainEffect, MorrisEffect, pareto_frontier
from .factors import config_to_basalt_config, config_to_server_flags
from .probe import ProbeResult, context_limits, mode_plan


def _serve_cmd(engine_bin: str, model_path: str, cfg: dict[str, Any], probe: ProbeResult) -> str:
    flags = config_to_server_flags(cfg, probe)
    return " ".join([engine_bin, "serve", model_path, *flags])


def _config_signature(trial: dict[str, Any]) -> str | None:
    cfg = trial.get("config")
    return json.dumps(cfg, sort_keys=True, separators=(",", ":")) if isinstance(cfg, dict) else None


def _successful_trials(trials, metric_key):
    ok = [(t, _config_signature(t)) for t in trials
          if t.get("status") == "OK" and float(t.get(metric_key, 0) or 0) > 0]
    clean = {sig for t, sig in ok if not t.get("anomalies") and sig is not None}
    return [t for t, sig in ok if not t.get("anomalies") or sig is None or sig not in clean]


GPU_GAIN = 1.03


def _number(value: Any) -> float:
    try:
        number = float(value)
    except (TypeError, ValueError):
        return 0.0
    return number if math.isfinite(number) else 0.0


def _prefill_value(trial: dict[str, Any], depth: int) -> float:
    depths = trial.get("pp_by_depth")
    if not isinstance(depths, dict):
        return 0.0
    for key in (str(depth), depth):
        if key in depths:
            return _number(depths[key])
    return 0.0


def _prefill_depth(rows: list[dict[str, Any]]) -> int | None:
    depth_sets = []
    for row in rows:
        depths = row.get("pp_by_depth")
        if isinstance(depths, dict):
            parsed = set()
            for key in depths:
                try:
                    parsed.add(int(key))
                except (TypeError, ValueError):
                    pass
            if parsed:
                depth_sets.append(parsed)
    if not depth_sets:
        return None
    common = set.intersection(*depth_sets)
    return max(common) if common else None


def _matching_prefill(trial: dict[str, Any]) -> tuple[int, float] | None:
    """The prefill reading represented by pp_tps, preferring the 16K depth."""
    depths = trial.get("pp_by_depth")
    if not isinstance(depths, dict):
        return None
    rows = []
    for key, raw_rate in depths.items():
        try:
            depth = int(key)
        except (TypeError, ValueError):
            continue
        rate = _number(raw_rate)
        if depth > 0 and rate > 0:
            rows.append((depth, rate))
    if not rows:
        return None
    pp = _number(trial.get("pp_tps"))
    matches = [row for row in rows if pp > 0 and row[1] == pp]
    if matches:
        return min(matches, key=lambda row: (row[0] != 16384, row[0]))
    return max(rows)


def selected_metric(
    trial: dict[str, Any],
    objective: str = "tg_tps",
    workload: str = "",
    candidates: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """The measurement that selected this profile, formatted for result cards."""
    def entry(key: str, label: str, text: str, value: float = 0.0,
              depth: int | None = None) -> dict[str, Any]:
        result: dict[str, Any] = {
            "metric_key": key,
            "metric_label": label,
            "metric_text": text,
            "metric_value": round(_number(value), 3),
        }
        if depth is not None:
            result["metric_depth"] = int(depth)
        return result

    if workload == "prefill":
        rows = candidates or [trial]
        clean = [row for row in rows if isinstance(row, dict) and not row.get("anomalies")]
        depth = _prefill_depth(clean or rows)
        value = _prefill_value(trial, depth) if depth is not None else 0.0
        if depth is None or value <= 0:
            match = _matching_prefill(trial)
            if match:
                depth, value = match
        if depth is not None and value > 0:
            return entry("pp_tps", f"Prefill @ {int(depth):,} tokens", f"{value:,.1f} t/s", value, depth)
    elif workload == "chat":
        ttft = _number(trial.get("ttft_ms"))
        if ttft > 0:
            return entry("ttft_ms", "First token latency", f"{ttft:,.1f} ms", ttft)
    elif workload == "followup":
        service = trial.get("service")
        followup = _number(service.get("followup_ms")) if isinstance(service, dict) else 0.0
        if followup > 0:
            return entry("followup_ms", "Median follow-up", f"{followup:,.1f} ms", followup)
    elif workload == "service":
        service = trial.get("service")
        rate = _number(service.get("goodput_rps")) if isinstance(service, dict) else 0.0
        if isinstance(service, dict) and service.get("goodput_rps") is not None and rate >= 0:
            return entry("service_goodput_rps", "Qualifying requests/s", f"{rate:.3f} req/s", rate)
    elif workload == "quality":
        answers = trial.get("answers")
        if isinstance(answers, list) and answers:
            scores = completed_checks(trial)
            common = shared_checks([r for r in candidates or [] if not r.get("anomalies")] or candidates or [trial])
            passed = sum(scores.get(name) == "passed" for name in common)
            return entry("quality_passed", "Answer checks", f"{passed} of {len(common)} shared checks passed", passed)
    elif workload == "memory":
        headroom = trial.get("headroom_mib")
        if headroom is not None and _number(headroom) >= 0:
            return entry("headroom_mib", "GPU headroom", f"{int(_number(headroom)):,} MiB", headroom)
    if objective == "agg_tps":
        rate = _number(trial.get("agg_tps"))
        if rate > 0:
            return entry("agg_tps", "Total throughput", f"{rate:,.1f} t/s", rate)
    rate = _number(trial.get("tg_tps"))
    if rate > 0:
        return entry("tg_tps", "Decode", f"{rate:,.1f} t/s", rate)
    return {}


def close_finish_note(best, candidates, metric_key):
    """Explain a close finish when pass variation is larger than the winner's lead."""
    if not candidates or best.get("anomalies"):
        return ""
    best_rate = _number(best.get(metric_key))
    if best_rate <= 0:
        return ""
    signature = _config_signature(best)
    pair = best.get("retest_pair")
    peers = []
    for trial in candidates:
        if trial is best or not isinstance(trial, dict):
            continue
        if pair and trial.get("retest_pair") != pair:
            continue
        if signature is not None and _config_signature(trial) == signature:
            continue
        if trial.get("status") != "OK" or trial.get("anomalies"):
            continue
        if _number(trial.get(metric_key)) <= 0:
            continue
        if int(trial.get("context") or 0) != int(best.get("context") or 0):
            continue
        if trial.get("use_case") != best.get("use_case") or trial.get("fixtures") != best.get("fixtures"):
            continue
        peers.append(trial)
    if not peers:
        return ""
    other = max(peers, key=lambda trial: _number(trial.get(metric_key)))
    other_rate = _number(other.get(metric_key))
    gap_pct = abs(best_rate - other_rate) / max(best_rate, other_rate) * 100
    spread_pct = max(_number(best.get("spread_pct")), _number(other.get("spread_pct")))
    if spread_pct <= 0 or gap_pct > spread_pct + 1e-9:
        return ""
    note = (f"Close finish: {best.get('trial_id', 'saved')} measured {best_rate:,.2f} and "
            f"{other.get('trial_id', 'runner-up')} measured {other_rate:,.2f} "
            f"({gap_pct:.2f}% gap). Both profiles measured consistently; the gap is smaller than the "
            f"variation between passes ({spread_pct:.1f}%).")
    best_repeat = _number(best.get("repeat_tg_tps"))
    other_repeat = _number(other.get("repeat_tg_tps"))
    if best_repeat > 0 and other_repeat > 0 and ((best_rate > other_rate) != (best_repeat > other_repeat)):
        note += " The repeat medians reverse that order."
    return note


def _fit_placement(best):
    plans = best.get("fit_placements")
    if not isinstance(plans, list):
        return None
    for plan in plans:
        if not isinstance(plan, dict):
            continue
        total = plan.get("total_experts")
        host = plan.get("host_experts")
        if type(total) is int and total > 0 and type(host) is int and 0 <= host <= total:
            return total, host
    return None


def completed_checks(row):
    return {q.get("name", i): q["status"] for i, q in enumerate(row.get("answers") or [])
            if q.get("status") in ("passed", "failed")}


def shared_checks(rows):
    return set.intersection(*(set(completed_checks(row)) for row in rows)) if rows else set()


def workload_pick(eligible, metric, workload, fallback):
    """Rank eligible profiles after GPU placement and fit checks."""
    rows = [r for r in eligible if not r.get("anomalies")] or eligible
    if workload == "prefill" and rows:
        depth = _prefill_depth(rows)
        if depth is not None:
            best = max(rows, key=lambda r: (_prefill_value(r, depth), _number(r.get(metric))))
            return best, f"Fastest prefill at the largest shared depth of {depth:,} tokens."
    common = shared_checks(rows) if workload == "quality" else set()
    choices = []
    for row in rows:
        service = row.get("service", {})
        speed = row[metric]
        if workload == "chat" and row.get("ttft_ms") is not None:
            choices.append(((-row["ttft_ms"], row.get("min_stream_tps", speed)), row,
                            f"Lowest median first-token latency at {row['ttft_ms']:.1f} ms."))
        elif workload in ("followup", "service") and service and not (service["failed"] or service["unstarted"]):
            if workload == "followup" and service["followup_ms"] is not None:
                choices.append(((-service["followup_ms"], service["followup_cache_pct"] or 0), row,
                                f"Fastest median follow-up at {service['followup_ms']:.1f} ms."))
            elif workload == "service":
                choices.append(((service["goodput_rps"], -service["median_latency_ms"]), row,
                                f"Best service rate at {service['goodput_rps']:.3f} qualifying requests/s."))
        elif workload == "quality" and common:
            scores = completed_checks(row)
            passed = sum(scores[name] == "passed" for name in common)
            choices.append(((passed, speed), row, f"Passed {passed} of {len(common)} shared fixed checks. "
                            "Throughput breaks ties."))
        elif workload == "memory" and row.get("headroom_mib") is not None:
            choices.append(((row["headroom_mib"], speed), row,
                            f"Most estimated GPU headroom on the tightest card at {row['headroom_mib']:,} MiB."))
        elif workload in ("throughput", "coding"):
            choices.append(((speed, row.get("acceptance_pct", 0)), row, "Highest measured workload throughput."))
    if not choices:
        return fallback, "Workload measurements were unavailable. Used the default profile selection."
    _, winner, reason = max(choices, key=lambda item: item[0])
    return winner, reason


def gpu_finalists(trials, probe, metric_key):
    """Only challenge a fitting single GPU. Keep capacity and pinned runs independent."""
    ok = _successful_trials(trials, metric_key)
    single = [t for t in ok if (t.get("config") or {}).get("gpu_topology", "single") == "single"]
    multi = [t for t in ok if (t.get("config") or {}).get("gpu_topology", "single") != "single"]
    if not single or not multi:
        return None
    base = max(single, key=lambda t: float(t[metric_key]))
    verdict = base.get("fit_verdict")
    if not verdict or verdict == "unknown":
        memory = mode_plan(probe, "single").get("memory") or {}
        resident = context_limits(probe, base.get("config") or {}).get("fits") or 0
        verdict = "fits" if 0 < (base.get("context") or 0) <= resident else memory.get("verdict")
    if verdict != "fits":
        return None
    other = max(multi, key=lambda t: (not t.get("anomalies"), float(t[metric_key])))
    return base, other


def _gpu_preference(ok, probe, metric_key):
    pair = gpu_finalists(ok, probe, metric_key)
    if not pair:
        return ok, ""
    base, other = pair
    single = [t for t in ok if (t.get("config") or {}).get("gpu_topology", "single") == "single"]
    a, b = float(base[metric_key]), float(other[metric_key])
    unit = "total t/s" if metric_key == "agg_tps" else "decode t/s"
    note = (f"One GPU measured {a:,.2f} {unit}. "
            f"{other['config']['gpu_topology'].capitalize()} measured {b:,.2f} {unit} ({(b/a-1)*100:+.2f}%). ")
    evidence = other.get("gpu_confirmation") or {}
    if base.get("anomalies") or other.get("anomalies"):
        note += "Kept one GPU because the measurements were flagged."
    elif (evidence.get("baseline") == base.get("trial_id") and evidence.get("candidate") == other.get("trial_id")
          and evidence.get("metric") == metric_key and evidence.get("reason")):
        note += evidence["reason"]
        if evidence.get("confirmed") and b > a * GPU_GAIN:
            return single + [other], note
    elif b > a * GPU_GAIN:
        note += "Kept one GPU pending a matched comparison in both orders."
    else:
        note += "Kept one GPU because the gain did not exceed 3%."
    return single, note


def profile_candidates(trials, probe, metric_key):
    return _gpu_preference(_successful_trials(trials, metric_key), probe, metric_key)


def select_picks(
    trials: list[dict[str, Any]],
    metric_key: str = "tg_tps",
    balanced_ctx_floor: int = 8192,
    *, probe: ProbeResult | None = None,
) -> dict[str, dict[str, Any] | None]:
    ok = _successful_trials(trials, metric_key)
    if not ok:
        return {"fastest": None, "balanced": None, "max_context": None}

    fastest = max(ok, key=lambda t: float(t.get(metric_key, 0) or 0))
    # Fastest and longest are observations. Balanced follows the profile policy.
    eligible = _gpu_preference(ok, probe, metric_key)[0] if probe else ok
    bal_pool = [t for t in eligible if int(t.get("context", 0) or 0) >= balanced_ctx_floor]
    balanced = max(bal_pool or eligible, key=lambda t: float(t[metric_key]))
    max_ctx = max(ok, key=lambda t: (int(t.get("context", 0) or 0), float(t.get(metric_key, 0) or 0)))
    return {"fastest": fastest, "balanced": balanced, "max_context": max_ctx}


GOAL_LABELS = {"auto": "Auto", "single": "Single stream", "max-context": "Max context",
               "agents": "Multiple agents", "multi-user": "Multi-user", "all": "All three"}
FIXTURE_LABELS = {"conv": "Conversation", "conversation": "Conversation", "struct": "Structured output",
                  "prose": "Prose", "coding": "Coding"}
PICK_LABELS = {"fastest": "Fastest", "balanced": "Balanced", "max_context": "Longest tested"}


def _retry_link(reason: Any) -> tuple[str, str] | None:
    """Read the old and new trial ids from a retry note."""
    if not isinstance(reason, str):
        return None
    for prefix in ("Re-measuring ", "Re-run of "):
        rest = reason.removeprefix(prefix)
        if rest == reason:
            continue
        old, sep, after = rest.partition(" as ")
        if not sep:
            continue
        new = ""
        for char in after:
            if not char.isalnum():
                break
            new += char
        old = old.strip()
        if old.startswith("t") and new.startswith("t") and len(old) > 1 and len(new) > 1:
            return old, new
    return None


def select_retry_targets(
    trials: list[dict[str, Any]],
    only_ids: list[str] | None = None,
) -> list[dict[str, Any]]:
    replaced = set()
    for trial in trials:
        link = _retry_link(trial.get("retry_reason"))
        if link:
            replaced.add(link[0])
    flagged = [t for t in trials if t.get("anomalies") and isinstance(t.get("config"), dict)
               and t.get("trial_id") not in replaced]
    if only_ids:
        wanted = set(only_ids)
        flagged = [t for t in flagged if t.get("trial_id") in wanted]
    return flagged


def _anomaly_list(trial: dict[str, Any]) -> list[str]:
    raw = trial.get("anomalies")
    if isinstance(raw, list):
        return [str(item) for item in raw if str(item)]
    return [str(raw)] if raw else []


def _trial_warnings(trial: dict[str, Any]) -> list[str]:
    return _anomaly_list(trial)


def _retry_note(reason: Any) -> str:
    """Short neutral link line for a trial run again or re-measured."""
    link = _retry_link(reason)
    if not link:
        return str(reason)
    old, _ = link
    if str(reason).startswith("Re-measuring "):
        return f"Re-measure of {old}."
    return f"Re-run of {old}. The earlier trial stopped before it finished."


def _prefill_passes(trial):
    for depth, rate in trial.get("repeat_pp_by_depth", {}).items():
        first = trial["first_pp_by_depth"][depth]
        yield f"Prefill at {int(depth):,} tokens averaged {first:,.1f} t/s on the first pass. Later median {rate:,.1f} t/s."


def trial_notes(trial: dict[str, Any]) -> list[dict[str, Any]]:
    """One ordered list of trial notes for both HTML and Forge."""
    notes: list[dict[str, Any]] = []
    def add(text: str, warning: bool = False) -> None:
        notes.append({"text": text, "warning": warning})

    for warning in _trial_warnings(trial):
        add(warning, True)
    config = trial.get("config") or {}
    if answers := trial.get("answers"):
        add("Answer checks · " + " · ".join(f"{q['name']} {q['status']}" for q in answers),
            any(q["status"] != "passed" for q in answers))
    if service := trial.get("service"):
        add(f"{service['within_targets']}/{service['attempted']} met both latency targets · "
            f"{service['goodput_rps']:.3f} qualifying requests/s · "
            f"{service['failed']} failed · {service['unstarted']} unstarted.")
        if stages := service.get("stages"):
            rates = ", ".join(str(stage["goodput_rps"]) for stage in stages)
            spread = service.get("goodput_spread_pct")
            consistency = f"{spread}% variation" if spread is not None else "consistency unconfirmed"
            add(f"Stages {rates} req/s · {consistency} · {service['elapsed_s']:.1f}s total. "
                f"Missed first-token target {service['missed_ttft']} times and total latency {service['missed_latency']} times.")
        if service.get("followup_ms") is not None:
            reuse = service.get("followup_cache_pct")
            add(f"Median follow-up {service['followup_ms']:,.1f} ms." +
                (f" Reused {reuse:.1f}% of follow-up prompt tokens." if reuse is not None else ""))
    if "headroom_mib" in trial:
        add(f"Estimated headroom on the tightest GPU · {trial['headroom_mib']:,} MiB.")
    if trial.get("waves") and "acceptance_pct" in trial:
        add(f"Basalt accepted {trial['acceptance_pct']:.1f}% of proposed draft tokens across fresh batches.")
    if config.get("route_tail_skip") or config.get("relaxed_drafting") or config.get("route_prior"):
        add("Lossy settings enabled. Forge has no matched Basalt reference score for this configuration. "
            "The extended answer checks cover only fixed examples.", True)
    if trial.get("retry_reason"):
        add(_retry_note(trial["retry_reason"]))
    if trial.get("refinement"):
        add(f"Changed {trial['refinement']['factor']} from trial {trial['refinement']['from']}.")
    if trial.get("reference"):
        ref = trial["reference"]
        add(f"Matched {ref['fixtures']} reference {ref['decode_tps']:.1f} t/s on {ref['gpu']}.")
        if gap := _reference_gap(trial):
            add(gap)
    if trial.get("extra_reps"):
        add(f"Added {trial['extra_reps']} passes due to variation.")
    if comparison := trial.get("gpu_confirmation"):
        unit = "total t/s" if comparison["metric"] == "agg_tps" else "decode t/s"
        loads = " → ".join(
            f"{run['mode']} {run['rate']:,.2f}" if run["status"] == "OK" and run.get("rate") is not None
            else f"{run['mode']} {run['status']}"
            for run in comparison["runs"])
        if loads:
            add(f"Placement check in load order ({unit}, first {comparison['passes']} passes) · {loads}.")
        add(comparison["reason"])
    if trial.get("prompt_target") and trial.get("waves"):
        low = min(w["prompt_min"] for w in trial["waves"])
        high = max(w["prompt_max"] for w in trial["waves"])
        observed = f"{low:,}" if low == high else f"{low:,}–{high:,}"
        source = "calibrated" if trial.get("prompt_calibrated") else "estimated"
        add(f"Prompt per stream ({source}): target {trial['prompt_target']:,}, measured {observed} tokens.")
        if "completion_min" in trial["waves"][0]:
            low = min(w["completion_min"] for w in trial["waves"])
            high = max(w["completion_max"] for w in trial["waves"])
            observed = f"{low:,}" if low == high else f"{low:,}–{high:,}"
            add(f"Output per stream: limit {trial['gen_tokens']:,}, measured {observed} tokens.")
    for wave in trial.get("waves", []):
        phase = {"cold": "First batch", "warm": "Warm, fresh input", "replay": "Replay (unscored)"}[wave["phase"]]
        hit = f"{wave['cache_hit_pct']}%" if wave["cache_hit_pct"] is not None else "unknown"
        detail = ""
        if "finish_gap_ms" in wave:
            detail = (f" {wave['tokens']:,} tokens in {wave['wall_s']:.2f} s. "
                      f"First and last streams finished {wave['finish_gap_ms']:,.1f} ms apart.")
        if "decode_overlap_ms" in wave:
            detail += f" First tokens arrived {wave['first_token_gap_ms']:,.1f} ms apart."
            if wave["decode_overlap_ms"] > 0:
                detail += f" All streams overlapped for {wave['decode_overlap_ms']:,.1f} ms after first tokens."
            else:
                detail += " One stream finished before all streams received their first token."
        if "queue_mean_ms" in wave:
            detail += (f" Basalt queue wait averaged {wave['queue_mean_ms']:,.1f} ms "
                       f"across {wave['queue_samples']} requests.")
        if wave.get("preemptions"):
            count = wave["preemptions"]
            detail += f" Basalt recorded {count} preemption{'s' if count != 1 else ''}."
        if wave.get("preempted_s"):
            detail += f" Requests spent {wave['preempted_s']:,.3f} s preempted in total."
        add(f"{phase} · {wave['agg_tps']:.1f} total t/s, {wave['tg_tps']:.1f} t/s per stream, "
            f"{wave['ttft_ms']:.1f} ms to first token, cache hit {hit}.{detail}")
    if trial.get("warmup_note"):
        add(trial["warmup_note"])
    if trial.get("pp_by_depth"):
        add("Prefill " + ", ".join(f"at {int(depth):,} tokens {speed:,.2f} t/s"
                                    for depth, speed in trial["pp_by_depth"].items()))
    for note in _prefill_passes(trial):
        add(note)
    if trial.get("repeat_tg_tps"):
        add(f"First pass {trial['first_tg_tps']:.2f} t/s, repeat median {trial['repeat_tg_tps']:.2f} t/s.")
    if trial.get("error"):
        add(str(trial["error"]), True)
    return notes


def build_result_view(
    trials: list[dict[str, Any]],
    metric_key: str = "tg_tps",
    recommendation: dict[str, Any] | None = None,
    *,
    use_case: str = "",
    single_context: bool | None = None,
    probe: ProbeResult | None = None,
) -> dict[str, Any]:
    """Build the picks, labels, warnings and notes shared by HTML and Forge."""
    picks = select_picks(trials, metric_key=metric_key, probe=probe)
    if single_context is None:
        contexts = {int(t.get("context") or 0) for t in trials
                    if t.get("status") == "OK" and float(t.get(metric_key, 0) or 0) > 0}
        single_context = len(contexts) <= 1
    if not use_case:
        use_case = next((str(t.get("use_case")) for t in trials if t.get("use_case")), "")
    replaced: dict[str, str] = {}
    for trial in trials:
        link = _retry_link(trial.get("retry_reason"))
        if link:
            replaced[link[0]] = link[1]
    notes_view: dict[str, list[dict[str, Any]]] = {}
    for trial in trials:
        tid = str(trial.get("trial_id"))
        notes = trial_notes(trial)
        if tid in replaced:
            notes.insert(0, {"text": f"Replaced by {replaced[tid]}.", "warning": False})
        notes_view[tid] = notes
    pick_view: dict[str, dict[str, Any] | None] = {}
    if recommendation and recommendation.get("priority"):
        picks["balanced"] = next((t for t in trials if t.get("trial_id") == recommendation["trial_id"]),
                                 picks["balanced"])
    for key in ("fastest", "balanced", "max_context"):
        picked = picks.get(key)
        if not picked:
            pick_view[key] = None
            continue
        pick_view[key] = {
            "trial_id": picked.get("trial_id"),
            "title": ("Workload pick" if key == "balanced" and (recommendation or {}).get("priority")
                      else PICK_LABELS[key]),
            "warnings": _trial_warnings(picked),
        }
    return {
        "metric": metric_key,
        "labels": {"goal": GOAL_LABELS.get(use_case, use_case), "goals": GOAL_LABELS,
                   "fixtures": FIXTURE_LABELS, "picks": PICK_LABELS},
        "picks": pick_view,
        "trial_notes": notes_view,
        "single_context": bool(single_context),
        "selected_trial": (recommendation or {}).get("trial_id"),
    }


def _reference_gap(trial):
    reference = trial.get("reference") or {}
    rate = reference.get("decode_tps") or 0
    local = trial.get("tg_tps") or 0
    if (trial.get("status") != "OK" or trial.get("waves") or rate <= 0 or local <= 0
            or not trial.get("fixtures") or trial["fixtures"] != reference.get("fixtures")):
        return ""
    gap = (local / rate - 1) * 100
    comparison = "within 0.1% of" if abs(gap) < .1 else f"{abs(gap):.1f}% {'above' if gap > 0 else 'below'}"
    note = f"Decode measured {local:,.1f} t/s, {comparison} the matched community result of {rate:,.1f} t/s."
    if abs(gap) >= 15:
        note += " Compare context, drafting and engine versions, then repeat with the GPU idle."
    return note


def _spec_comparison(best, trials):
    cfg = best["config"]
    if ("spec" not in cfg or not best.get("fixtures") or not best.get("context") or best.get("cached")
            or best.get("anomalies") or not _number(best.get("tg_tps"))):
        return ""
    matches = [t for t in trials if t.get("status") == "OK" and not t.get("anomalies")
               and not t.get("cached") and _number(t.get("tg_tps")) > 0
               and all(t.get(k) == best.get(k) for k in ("use_case", "context", "fixtures"))
               and "spec" in t["config"] and bool(t["config"]["spec"]) != bool(cfg["spec"])
               and dict(t["config"], spec=cfg["spec"]) == cfg]
    if not matches:
        return ""
    other = max(matches, key=lambda t: t["tg_tps"])
    on, off = (best, other) if cfg["spec"] else (other, best)
    delta = 100 * (on["tg_tps"] / off["tg_tps"] - 1)
    return (f"Draft window {on['config']['spec']} measured {delta:+.1f}% decode versus speculation off"
            f" at {best['context']:,} tokens ({on['trial_id']} vs {off['trial_id']}).")


def _placement_comparison(best, trials):
    """Compare measured profiles without attributing unrelated setting changes to a GPU."""
    def settings(t):
        return {k: v for k, v in t["config"].items()
                if k not in ("gpu_topology", "gpu_share", "gpu_order", "peer_exclusive", "no_prompt_split", "peer_reserve_mib")}

    def layout(t):
        cfg = t["config"]
        label = cfg.get("gpu_topology", "single")
        if cfg.get("gpu_order") == "reverse":
            label += " (reversed)"
        if cfg.get("gpu_share", "auto") != "auto":
            label += " share " + str(cfg["gpu_share"])
        return label

    def usable(t):
        return (t.get("status") == "OK" and not t.get("anomalies") and not t.get("cached")
                and t.get("fixtures") and _number(t.get("tg_tps")) > 0 and t.get("context"))

    if not usable(best) or best.get("use_case") in ("multi-user", "agents"):
        return ""
    mode = layout(best)
    others = [t for t in trials if usable(t) and t.get("use_case") == best.get("use_case")
              and t.get("fixtures") == best["fixtures"] and t.get("context") == best["context"]
              and layout(t) != mode and settings(t) == settings(best)]
    if not others:
        return ""
    other = max(others, key=lambda t: _number(t["tg_tps"]))
    reference = layout(other)
    delta = 100 * (_number(best["tg_tps"]) / _number(other["tg_tps"]) - 1)
    note = f"At {best['context']:,} tokens, {mode} versus {reference} ({other['trial_id']}) measured {delta:+.1f}% decode"
    depth = _prefill_depth([best, other])
    if depth and min(_prefill_value(t, depth) for t in (best, other)) > 0:
        change = 100 * (_prefill_value(best, depth) / _prefill_value(other, depth) - 1)
        note += f" and {change:+.1f}% prefill at {depth:,} tokens"
    note += "."
    before, after = _fit_placement(other), _fit_placement(best)
    if before and after and before[0] == after[0]:
        note += (f" Estimated GPU expert residency went from {1 - before[1] / before[0]:.0%}"
                 f" to {1 - after[1] / after[0]:.0%}.")
    if abs(delta) <= max(3, _number(best.get("spread_pct")), _number(other.get("spread_pct"))):
        note += " The decode difference is too small to call a clear winner."
    return note


def describe_selection(best, probe, baseline, reason, *, candidates=None, objective=None, workload="", measured=None):
    cfg = best["config"]
    limits = context_limits(probe, cfg)
    selected = best["context"]
    resident, startup = limits.get("fits"), limits.get("starts")
    objective = objective or ("agg_tps" if best.get("use_case") in ("agents", "multi-user") else "tg_tps")
    plan = mode_plan(probe, cfg.get("gpu_topology", "single"))
    cards = (plan.get("memory") or {}).get("cards") or []
    readings = []
    for card in cards:
        device = card.get("visible", card.get("smi", card.get("device")))
        if isinstance(device, int) and isinstance(card.get("free"), int):
            readings.append(f"GPU {device} had {card['free'] / (1 << 30):.2f} GiB free")
    memory_note = None
    if readings:
        memory_note = (", ".join(readings) + " when Basalt estimated capacity. "
                       "Other GPU activity can change these estimates between runs.")
        if probe.pack.has_vision:
            memory_note += " Forge requests this estimate before applying Vision. Off, Dynamic and saved profiles use the same plan for the same GPU layout and KV format."
    issues = list(best.get("anomalies", []))
    placement = []
    fit_placement = _fit_placement(best)
    ram_gib = _number(best.get("ram_experts_mib")) / 1024
    if best.get("spill_bytes"):
        placement.append("Experts already use disk at startup. Disk speed and file caching can change the result.")
    elif fit_placement:
        total, host = fit_placement
        note = f"Estimated GPU capacity: {total - host:,} of {total:,} experts."
        if ram_gib:
            note += f" Expert RAM allocation: {ram_gib:.1f} GiB."
        if host:
            note += (f" {host:,} experts use system RAM at startup. "
                     "Memory bandwidth and longer conversations can affect speed.")
        elif resident is not None and selected > resident:
            note += " The selected context may move experts into system RAM as it fills."
        placement.append(note)
    elif ram_gib:
        placement.append(f"Basalt reported {ram_gib:.1f} GiB of expert RAM at startup.")
    elif resident == 0 and (plan.get("memory") or {}).get("verdict") == "ram":
        placement.append("Basalt expects experts to stream from system RAM even at short contexts. "
                      "Memory bandwidth and other workloads can affect speed.")
    elif resident is not None and selected > resident:
        placement.append("The selected context may move experts into system RAM as it fills.")
    if startup is not None and selected > startup:
        placement.append("The measured configuration exceeds the default topology's startup estimate.")
    if best.get("community_target_met"):
        reason = "Native context reached at least 85% of matching community conversation and 16K prefill speeds. " + reason
    confidence = "Medium"
    if best.get("warmup_note") and not best.get("waves"):
        reason += " " + best["warmup_note"]
    if placement:
        memory_note = " ".join(filter(None, [memory_note, *placement]))
    if issues:
        confidence = "Low"
    elif not best.get("warmup_note") and (best.get("valid_reps", 0) >= 3 or (
            best.get("community_target_met") and baseline.top_matches
            and baseline.top_matches[0].confidence == "high")):
        confidence = "High"
    if workload == "service":
        service = best.get("service") or {}
        variation = service.get("goodput_spread_pct")
        if variation is None or len(service.get("stages", [])) < 3:
            reason += " Service consistency unconfirmed."
            confidence = "Low" if issues else "Medium"
        else:
            confidence = "Low" if issues or variation > 3 else "High"
            reason += f" Three service stages varied by {variation}% over {service.get('elapsed_s', 0):.1f} s."
    if workload in ("chat", "followup", "prefill"):
        depth = selected_metric(best, objective, workload, candidates).get("metric_depth")
        variation = {"chat": best.get("ttft_spread_pct"),
                     "followup": (best.get("service") or {}).get("followup_spread_pct"),
                     "prefill": (best.get("prefill_spread_pct") or {}).get(str(depth))}[workload]
        if variation is None and confidence == "High":
            confidence = "Medium"
        elif variation is not None and variation > 15:
            confidence = "Low"
    if workload == "quality":
        scores = completed_checks(best)
        passed = list(scores.values()).count("passed")
        missing = len(best.get("answers", [])) - len(scores)
        reason += f" {passed} passed, {len(scores)-passed} failed, {missing} unavailable."
        if missing or not scores or len(shared_checks(candidates or [best])) < len(scores):
            confidence = "Low"
    if best.get("cached"):
        reason += " Reused a recent matching measurement."
    if best.get("repeat_reason") and best.get("extra_reps"):
        reason += f" {best['repeat_reason']} prompted {best['extra_reps']} additional passes."
    if comparison := _spec_comparison(best, measured or candidates or []):
        reason += " " + comparison
    if comparison := _placement_comparison(best, measured or candidates or []):
        reason += " " + comparison
    if gap := _reference_gap(best):
        reason += " " + gap
    if best.get("repeat_tg_tps"):
        reason += (f" First pass {best['first_tg_tps']:.2f} t/s, "
                   f"repeat median {best['repeat_tg_tps']:.2f} t/s.")
    for note in _prefill_passes(best):
        reason += " " + note
    topology = cfg.get("gpu_topology", "single")
    if topology in ("peer", "split"):
        single = context_limits(probe, dict(cfg, gpu_topology="single")).get("fits")
        if single is not None and resident is not None and single < selected <= resident:
            if single == 0:
                reason = (f"Basalt estimates that this model’s experts don’t fit on one card "
                          f"but fit across cards at {selected:,} tokens. " + reason)
            else:
                reason = (f"At {selected:,} tokens Basalt estimates that experts fit across cards "
                          f"but exceed one card’s resident limit of {single:,} tokens. " + reason)
    if best.get("use_case") == "multi-user":
        reason += f" Context is per conversation ({selected:,} tokens). Concurrent requests share memory."
    spec = f" · spec={cfg['spec']}" if "spec" in cfg else ""
    vision = f" · Vision {cfg.get('vision', 'off')}" if probe.pack.has_vision or cfg.get("vision") else ""
    metric = selected_metric(best, objective, workload, candidates)
    close_note = (close_finish_note(best, candidates, objective)
                  if candidates and workload not in ("prefill", "followup", "chat", "service", "quality", "memory")
                  else "")
    result = dict(reason=f"{best['trial_id']} · {topology} GPU · {cfg.get('kv', 'default')} KV{spec}{vision}. {reason}",
                  reference=best.get("reference"), trial_id=best["trial_id"],
                  confidence=confidence, anomalies=issues, cached=bool(best.get("cached")), memory_note=memory_note,
                  resident_context=resident, startup_context=startup, selected_context=selected,
                  **metric)
    if close_note:
        result["close_note"] = close_note
    return result


def format_terminal_report(
    probe: ProbeResult,
    baseline: BaselineSummary,
    trials: list[dict[str, Any]],
    effects: list[MainEffect],
    morris: list[MorrisEffect],
    oob: dict[str, list[Any]],
    *,
    engine_bin: str,
    model_path: str,
    metric_key: str = "tg_tps",
    ceiling_info: dict[str, Any] | None = None,
) -> str:
    lines: list[str] = []
    hw = probe.hardware
    gpu_str = ", ".join(f"GPU{g.index} {g.name} ({g.vram_mib / 1024:.0f} GiB)" for g in hw.gpus)
    lines.append(f"=== basalt-optimize: {probe.pack.model or probe.pack.arch} ({probe.pack.quant or 'unknown'}) ===")
    max_ctx_lbl = f"{probe.pack.context_length} ({probe.pack.context_source})" if probe.pack.context_length else "unknown"
    prof = probe.profile
    lines.append(
        f"Hardware: {hw.cpu_name} ({hw.cpu_cores} cores) | RAM {hw.ram_total_mib / 1024:.0f} GiB ({hw.ram_gbps:.1f} GB/s, {prof.ram_tier}) | "
        f"{gpu_str} (vram={prof.vram_tier}, main=GPU{prof.main_gpu}) | max_ctx={max_ctx_lbl}"
    )


    ok_count = sum(1 for t in trials if t.get("status") == "OK")
    lines.append(f"\nRESULTS: {ok_count}/{len(trials)} configs succeeded")

    picks = select_picks(trials, metric_key=metric_key, probe=probe)
    for label, key in (("FASTEST", "fastest"), ("BALANCED", "balanced"), ("MAX CONTEXT", "max_context")):
        t = picks.get(key)
        if not t:
            continue
        cfg = t.get("config") or {}
        tg = float(t.get("tg_tps", 0) or 0)
        pp = float(t.get("pp_tps", 0) or 0)
        ctx = int(t.get("context", 0) or 0)
        ref = t.get("reference")
        pct_str = f"  ({tg / ref['decode_tps']:.0%} of matching {ref['fixtures']} reference)" if ref else ""
        extra = f"  agg={t['agg_tps']:.1f} t/s  min_stream={t['min_stream_tps']:.1f} t/s" if t.get("agg_tps") else ""
        if t.get("ttft_ms") is not None:
            extra += f"  ttft={float(t['ttft_ms']):.1f} ms"
        lines.append(f"\n### {label}")
        lines.append(f"  tg={tg:.1f} t/s  pp={pp:.1f} t/s  ctx={ctx}{extra}{pct_str}")
        lines.append(f"  config: {json.dumps(cfg, sort_keys=True)}")
        lines.append(f"  serve:  {_serve_cmd(engine_bin, model_path, cfg, probe)}")
        for wave in t.get("waves", []):
            lines.append(f"  {wave['phase']} {wave['agg_tps']:.1f} total t/s, cache hit {wave['cache_hit_pct']}%")

    if ceiling_info and ceiling_info.get("ceiling_ctx"):
        tag = " (model max)" if ceiling_info.get("at_model_max") else ""
        lines.append("\n### PROBED CONTEXT CEILING")
        lines.append(
            f"  ceiling={ceiling_info['ceiling_ctx']} tokens{tag}  "
            f"recommended={ceiling_info['recommended_ctx']} tokens  "
            f"spot_tg={ceiling_info.get('tg_tps', 0.0):.1f} t/s"
        )
        if ceiling_info.get("config"):
            lines.append(f"  serve:  {_serve_cmd(engine_bin, model_path, ceiling_info['config'], probe)}")

    frontier = pareto_frontier(trials, x_key="context", y_key=metric_key)
    # A lone measured context is not a trade-off.
    if len(frontier) > 1:
        lines.append("\n### Pareto frontier (context vs throughput)")
        for t in frontier:
            lines.append(f"  ctx={int(t.get('context', 0)):>7d}  {metric_key}={float(t.get(metric_key, 0)):>6.1f} t/s  kv={t.get('config', {}).get('kv', '-')}")

    if morris:
        lines.append("\n### Morris screening (mu* / sigma)")
        for m in morris:
            lines.append(f"  {m.factor:<20s} mu*={m.mu_star:>7.2f}  mu={m.mu:>7.2f}  sigma={m.sigma:>7.2f}")

    if effects:
        lines.append("\n### Taguchi main effects (delta)")
        for e in effects:
            lines.append(f"  {e.factor:<20s} delta={e.delta:>7.2f}  best={e.best_level}")

    if oob:
        lines.append("\n### OUT OF BOUNDS levels")
        for fname, lvls in oob.items():
            lines.append(f"  {fname}: {', '.join(str(x) for x in lvls)}")

    return "\n".join(lines) + "\n"


def _speed_charts(trials, selected_id, metric_key, labels=None):
    """Keep each comparison on one workload, goal and rate unit."""
    labels = labels or {}
    goal_labels = labels.get("goals") or GOAL_LABELS
    fixture_labels = labels.get("fixtures") or FIXTURE_LABELS
    groups = {}
    for trial in trials:
        goal = trial.get("use_case", "")
        metric = {"agents": "agg_tps", "multi-user": "agg_tps",
                  "single": "tg_tps", "max-context": "tg_tps"}.get(goal, metric_key)
        rate = trial.get(metric) or 0
        if trial.get("status") == "OK" and rate > 0 and math.isfinite(rate):
            groups.setdefault((goal, trial.get("fixtures", ""), metric), []).append((rate, trial))
    charts = []
    for (goal, workload, metric), rows in groups.items():
        if len(rows) < 2:
            continue
        rows.sort(key=lambda pair: pair[0], reverse=True)
        peak, fastest = rows[0]
        unit = "Total throughput" if metric == "agg_tps" else "Decode speed"
        goal_label = goal_labels.get(goal, goal)
        if goal == "single" and labels.get("goal") == GOAL_LABELS["auto"]:
            goal_label = labels["goal"]
        workload_label = fixture_labels.get(workload, workload)
        heading = " · ".join(filter(None, [unit, goal_label, workload_label]))
        bars = []
        for rate, trial in rows:
            tid = html.escape(str(trial.get("trial_id", "")))
            saved = bool(selected_id and trial.get("trial_id") == selected_id)
            tag = " · Saved" if saved else ""
            ctx = int(trial.get("context") or 0)
            bars.append(f'<div class="bar"><span>{tid}{tag}<small>{ctx:,} tokens</small></span>'
                        f'<div class="track" aria-hidden="true"><i style="width:{100*rate/peak:.3f}%;'
                        f'background:{"#85e1bc" if saved else "#ff925e"}"></i></div>'
                        f'<span>{rate:,.1f} t/s</span></div>')
        summary = ""
        saved_rate = next((v for v, t in rows if selected_id and t.get("trial_id") == selected_id), None)
        if saved_rate and sum(t.get("trial_id") == selected_id for _, t in rows) == 1:
            other = max(v for v, t in rows if t.get("trial_id") != selected_id)
            if saved_rate == other:
                summary = "<p>The saved profile tied for the highest measured speed.</p>"
            elif saved_rate == peak:
                summary = f"<p>The saved profile was {(peak / other - 1) * 100:.1f}% faster than the next fastest profile.</p>"
            else:
                winner = html.escape(str(fastest.get("trial_id", "—")))
                summary = f"<p>The saved profile was {(1 - saved_rate / peak) * 100:.1f}% slower than {winner}, the fastest trial.</p>"
        charts.append(f'<h2>{html.escape(heading)}</h2>{summary}<div class="bars">{"".join(bars)}</div>')
    return "".join(charts)


def write_html_report(
    out_path: str | Path,
    probe: ProbeResult,
    baseline: BaselineSummary,
    trials: list[dict[str, Any]],
    effects: list[MainEffect],
    *,
    metric_key: str = "tg_tps",
    recommendation: dict[str, Any] | None = None,
    view: dict[str, Any] | None = None,
    oob: dict[str, list[Any]] | None = None,
    fallback=None,
) -> Path:
    p = Path(out_path)
    p.parent.mkdir(parents=True, exist_ok=True)
    view = view or build_result_view(trials, metric_key, recommendation, probe=probe)
    labels = view.get("labels") or {}
    fixture_labels = labels.get("fixtures") or FIXTURE_LABELS
    goal_labels = labels.get("goals") or GOAL_LABELS

    frontier = pareto_frontier(trials, x_key="context", y_key=metric_key)
    max_delta = max((e.delta for e in effects), default=1.0) or 1.0

    effect_bars = []
    for i, e in enumerate(effects[:12]):
        w = max(2, int(280 * (e.delta / max_delta)))
        y = 10 + i * 24
        effect_bars.append(
            f'<text x="4" y="{y + 14}" fill="#e2e8f0" font-size="12">{html.escape(e.factor)}</text>'
            f'<rect x="150" y="{y + 2}" width="{w}" height="16" rx="3" fill="#ff925e"/>'
            f'<text x="{156 + w}" y="{y + 14}" fill="#94a3b8" font-size="11">{e.delta:.2f} (best: {html.escape(str(e.best_level))})</text>'
        )
    svg_h = max(40, 20 + len(effect_bars) * 24)
    effects_svg = f'<svg width="560" height="{svg_h}" xmlns="http://www.w3.org/2000/svg">{"".join(effect_bars)}</svg>'

    # A missing measurement is not a measured zero, and rejected trials have no rates.
    def measurement(trial, key):
        value = trial.get(key)
        if trial.get("status") != "OK" or value is None or float(value) <= 0:
            return "—"
        return f"{float(value):,.1f}"

    show_aggregate = metric_key == "agg_tps" or any(t.get("agg_tps") for t in trials)
    aggregate_heading = "<th>Total t/s</th>" if show_aggregate else ""
    optional_metrics = [(key, title) for key, title in (("pp_tps", "Prefill t/s"), ("ttft_ms", "TTFT ms"))
                        if any(measurement(t, key) != "—" for t in trials)]
    metric_headings = "".join(f"<th>{title}</th>" for _, title in optional_metrics)
    rows_html = []
    selected_id = (recommendation or {}).get("trial_id")
    selected = None
    details = []
    show_spill = any(t.get("spill_bytes", 0) for t in trials)
    spill_heading = "<th>Experts on disk (GiB)</th>" if show_spill else ""
    for t in trials:
        cfg = html.escape(json.dumps(t.get("config") or {}, sort_keys=True, indent=2))
        tid = html.escape(str(t.get("trial_id", "")))
        saved = bool(selected_id and t.get("trial_id") == selected_id)
        if saved:
            selected = t
        spill = f"{t['spill_bytes'] / 1024**3:.1f}" if t.get("spill_bytes") else "—"
        disk_cell = f"<td>{spill}</td>" if show_spill else ""
        raw_fixtures = str(t.get("fixtures") or "").strip()
        fixtures = (" · ".join(fixture_labels.get(f, f) for f in raw_fixtures.split(","))
                    if raw_fixtures else "—")
        if t.get("use_case") in ("agents", "multi-user"):
            goal_label = goal_labels.get(t["use_case"], t["use_case"])
            fixtures = f"{goal_label} · {fixtures} prompts" if raw_fixtures else goal_label
        note_items = view.get("trial_notes", {}).get(str(t.get("trial_id", ""))) or trial_notes(t)
        notes = [item["text"] for item in note_items]
        warnings = [item["text"] for item in note_items if item.get("warning")]
        source = "Cached" if t.get("cached") else "Skipped" if t.get("status") == "SKIP_PRED" else "Local"
        if (t.get("config") or {}).get("source") == "saved":
            source = "Saved settings"
        aggregate_cell = f"<td>{measurement(t, 'agg_tps')}</td>" if show_aggregate else ""
        settings = t.get("config") or {}
        brief = " · ".join(f"{label}={settings[key]}" for key, label in
                           [("gpu_topology", "GPU"), ("spec", "draft"), ("max_running", "streams"), ("kv", "kv")]
                           if key in settings)
        status = {"OK": "Passed", "SKIP_PRED": "Skipped", "ERROR": "Failed", "OOM": "Out of memory",
                  "TIMEOUT": "Timed out", "STOPPED": "Stopped"}.get(t.get("status"), str(t.get("status","")))
        if notes:
            items = "".join(
                f'<li class="warn">{html.escape(str(note["text"]))}</li>' if note.get("warning")
                else f'<li>{html.escape(str(note["text"]))}</li>'
                for note in note_items
            )
            details.append(f"<details><summary>{tid} · Measurements and notes</summary><ul>{items}</ul></details>")
        warn_html = "".join(f'<div class="warn">{html.escape(str(text))}</div>' for text in warnings)
        marker = ' class="saved"' if saved else ''
        metrics = "".join(f"<td>{measurement(t, key)}</td>" for key, _ in optional_metrics)
        rows_html.append(
            f"<tr{marker}><td>{tid}{' · Saved' if saved else ''}{warn_html}</td>"
            f"<td>{html.escape(status)}</td><td>{source}</td>"
            f"<td>{html.escape(fixtures)}</td>"
            f"<td>{measurement(t, 'tg_tps')}</td>"
            f"{aggregate_cell}{metrics}"
            f"<td>{int(t.get('context', 0) or 0):,}</td>"
            f"{disk_cell}<td>{html.escape(brief)}<details><summary>Full settings</summary><pre>{cfg}</pre></details></td></tr>"
        )

    pareto_rows = "".join(
        f"<li>{int(t.get('context', 0)):,} tokens · {float(t.get(metric_key, 0)):,.1f} t/s · {html.escape(str((t.get('config') or {}).get('kv', '-')))} KV</li>"
        for t in frontier
    )

    # Quick comparisons do not estimate main effects; a lone point is not a trade-off.
    analysis_html = ""
    if len(frontier) > 1:
        analysis_html += f"<h2>Context / throughput trade-offs</h2><ul>{pareto_rows}</ul>"
    if effects:
        analysis_html += f"<h2>Estimated setting effects</h2>{effects_svg}"
    if oob:
        oob_items = "".join(
            f"<li>{html.escape(str(factor))}: "
            f"{html.escape(', '.join(str(level) for level in levels))}</li>"
            for factor, levels in oob.items() if isinstance(levels, list) and levels
        )
        if oob_items:
            analysis_html += f"<h2>Out-of-bounds levels</h2><ul>{oob_items}</ul>"

    selection = "<p>No validated profile was saved.</p>"
    if recommendation:
        r = recommendation
        selection = f"<h2>Saved profile · {html.escape(r['confidence'])} confidence</h2>"
        if selected:
            stats = []
            metric_key = r.get("metric_key")
            if r.get("metric_label") and r.get("metric_text"):
                stats.append((r["metric_label"], r["metric_text"]))
            if show_aggregate:
                if metric_key != "agg_tps":
                    stats.append(("Total t/s", measurement(selected, "agg_tps")))
                if metric_key != "tg_tps":
                    stats.append(("Per stream t/s", measurement(selected, "tg_tps")))
            else:
                if metric_key != "tg_tps":
                    stats.append(("Decode t/s", measurement(selected, "tg_tps")))
                if selected.get("ttft_ms") and metric_key != "ttft_ms":
                    stats.append(("First token (ms)", measurement(selected, "ttft_ms")))
                elif metric_key != "pp_tps":
                    prefill = _matching_prefill(selected)
                    if prefill:
                        depth, rate = prefill
                        stats.append((f"Prefill @ {depth:,} tokens", f"{rate:,.1f}"))
                    elif measurement(selected, "pp_tps") != "—":
                        stats.append(("Prefill t/s", measurement(selected, "pp_tps")))
            if not stats:
                rates = [("Total t/s", "agg_tps"), ("Per stream t/s", "tg_tps")] if show_aggregate else [("Decode t/s","tg_tps")]
                rates += [("First token (ms)", "ttft_ms")] if selected.get("ttft_ms") else [("Prefill t/s", "pp_tps")]
                stats = [(name, measurement(selected, key)) for name, key in rates]
            stats.append(("Context (tokens)", f"{r['selected_context']:,}"))
            selection += '<div class="stats">' + "".join(f"<div>{name}<strong>{value}</strong></div>" for name,value in stats) + "</div>"
        selection += f"<p>{html.escape(r['reason'])}</p>"
        if r.get("close_note"):
            selection += f"<p>{html.escape(r['close_note'])}</p>"
        resident = r.get("resident_context")
        if resident == 0:
            selection += "<p>Experts stream from system memory or disk at every context length.</p>"
        elif resident:
            selection += f"<p>Estimated context with experts in GPU memory · {resident:,} tokens</p>"
        if r.get("startup_context"):
            selection += f"<p>Estimated startup limit · {r['startup_context']:,} tokens</p>"
        if r.get("memory_note"):
            selection += f"<p>{html.escape(r['memory_note'])}</p>"
        selection += "".join(f'<p class="warn">{html.escape(note)}</p>' for note in r["anomalies"])
    pick_parts = []
    pick_labels = labels.get("picks") or PICK_LABELS
    for key in ("fastest", "balanced", "max_context"):
        entry = (view.get("picks") or {}).get(key)
        if not entry or not entry.get("trial_id"):
            continue
        title = pick_labels.get(key, key)
        warns = "".join(f'<p class="warn">{html.escape(str(warning))}</p>'
                        for warning in entry.get("warnings") or [])
        pick_parts.append(
            f'<p><strong style="display:inline;font-size:15px">{html.escape(str(title))} · '
            f'{html.escape(str(entry["trial_id"]))}</strong></p>{warns}'
        )
    picks_html = f'<h2>Trial picks</h2>{"".join(pick_parts)}' if pick_parts else ""
    doc = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1"/>
<title>{html.escape(probe.pack.model or probe.pack.arch)} · {html.escape(p.parent.name)} · Basalt Forge</title>
<style>
body {{ color-scheme:dark; margin:auto; max-width:1260px; padding:clamp(14px,4vw,54px); background:#111418; color:#eff1f4; font:15px/1.55 system-ui,sans-serif; font-variant-numeric:tabular-nums }}
header {{ color:#ff925e; font-size:12px; font-weight:700; letter-spacing:.13em }}
h1 {{ font-size:clamp(23px,4vw,38px); line-height:1.2; margin:10px 0; overflow-wrap:anywhere }}
h2 {{ font-size:19px; margin:28px 0 12px }}
p,li {{ color:#bec6d1; margin:8px 0; overflow-wrap:anywhere }}
section,.scroll {{ border:1px solid #353c46; border-radius:12px; background:#1b1f25; overflow:auto }}
section {{ padding:20px; margin-top:22px; border-top:3px solid #ff8549 }}
section h2 {{ margin:0 0 14px }}
.stats {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(160px,1fr)); gap:10px; margin-bottom:18px }}
.stats div {{ padding:12px 16px; border-radius:8px; font-size:13px; color:#bfc7d2; background:#111418 }}
strong {{ display:block; font-size:26px; color:#fff }}
table {{ border-collapse:collapse; width:100%; font-size:13px }}
th,td {{ padding:12px; text-align:left; vertical-align:top; border-bottom:1px solid #363d48 }}
th {{ background:#252b34; color:#cad1db; white-space:nowrap }}
td:last-child {{ min-width:164px; overflow-wrap:anywhere }}
.saved {{ background:#19322c }}
.saved td:first-child {{ color:#85e1bc; font-weight:700; white-space:nowrap }}
summary {{ color:#ff9b69; cursor:pointer; padding:6px 0 }}
body>details {{ border-bottom:1px solid #353c46; padding:7px 0 }}
pre {{ white-space:pre-wrap; word-break:break-word; max-width:320px }}
.warn {{ color:#ffd296 }}
.bars {{ max-height:360px; overflow:auto }}
.bar {{ display:grid; grid-template-columns:minmax(86px,1fr) 3fr auto; align-items:center; gap:12px; padding:8px 0; font-size:14px }}
.bar small {{ display:block; color:#bfc7d2 }}
.track,.track i {{ display:block; height:11px; border-radius:6px; background:#303842 }}
svg {{ max-width:100%; height:auto }}
</style>
</head>
<body>
<header>BASALT FORGE &nbsp; / &nbsp; BENCHMARK REPORT</header>
<h1>{html.escape(probe.pack.model or probe.pack.arch)} · {html.escape(probe.pack.quant)}</h1>
{('<p>Goal: ' + html.escape(labels['goal']) + '</p>') if labels.get('goal') else ''}
<p>{html.escape(" + ".join(g.name for g in probe.hardware.gpus))} · {html.escape(probe.hardware.cpu_name)} · RAM: {probe.hardware.ram_total_mib / 1024:.0f} GiB</p>
<section>{selection}</section>
{picks_html}
{_speed_charts(trials, selected_id, metric_key, labels)}
<h2>Trial comparison ({len(trials)})</h2>
<div class="scroll" tabindex="0" aria-label="Trial comparison"><table>
<thead><tr><th>Trial</th><th>Status</th><th>Source</th><th>Workload</th><th>Decode / stream t/s</th>{aggregate_heading}{metric_headings}<th>Context</th>{spill_heading}<th>Settings</th></tr></thead>
<tbody>{"".join(rows_html)}</tbody>
</table></div>
{"".join(details)}
<details><summary>How to read the measurements</summary>
<p>Per-stream speed is the median decode rate. Total throughput counts tokens from all streams over wall time. Replay results are excluded from the score.</p>
<p>Context is the configured token limit, not the prompt depth used for the decode measurement.
A dash means the measurement is unavailable. TTFT is time to first token. For a decode-only benchmark, Verify profile measures it separately.</p>
</details>
{analysis_html}
</body>
</html>
"""
    if fallback:
        choice = "Saved for speed" if fallback["accepted"] else "No profile saved. Speed candidate"
        notice = html.escape(f"{fallback['reason']} {choice} {fallback['trial_id']} at {fallback['speed']:.2f} t/s.")
        doc = doc.replace("<body>", f"<body><p>{notice}</p>", 1)
    p.write_text(doc, encoding="utf-8")
    return p


def write_basalt_config(
    out_path: str | Path,
    cfg: dict[str, Any],
    model_path: str,
    probe: ProbeResult,
) -> Path:
    p = Path(out_path)
    p.parent.mkdir(parents=True, exist_ok=True)
    doc = config_to_basalt_config(cfg, model_path, probe)
    p.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
    return p
