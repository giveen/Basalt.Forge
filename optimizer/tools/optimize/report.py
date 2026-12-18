"""Terminal, JSON, basalt_config.json, and self-contained HTML reporting for basalt-optimize."""
from __future__ import annotations

import html
import json
from dataclasses import replace
from pathlib import Path
from typing import Any

from .baselines import BaselineSummary, compare_to_baseline
from .doe import MainEffect, MorrisEffect, pareto_frontier
from .factors import config_to_basalt_config, config_to_server_flags
from .probe import ProbeResult, context_limits


def _serve_cmd(engine_bin: str, model_path: str, cfg: dict[str, Any], probe: ProbeResult) -> str:
    flags = config_to_server_flags(cfg, probe)
    return " ".join([engine_bin, "serve", model_path, *flags])


def select_picks(
    trials: list[dict[str, Any]],
    metric_key: str = "tg_tps",
    balanced_ctx_floor: int = 8192,
) -> dict[str, dict[str, Any] | None]:
    ok = [t for t in trials if t.get("status") == "OK" and float(t.get(metric_key, 0) or 0) > 0]
    if not ok:
        return {"fastest": None, "balanced": None, "max_context": None}

    fastest = max(ok, key=lambda t: float(t.get(metric_key, 0) or 0))
    bal_pool = [t for t in ok if int(t.get("context", 0) or 0) >= balanced_ctx_floor]
    balanced = max(bal_pool, key=lambda t: float(t.get(metric_key, 0) or 0)) if bal_pool else fastest
    max_ctx = max(ok, key=lambda t: (int(t.get("context", 0) or 0), float(t.get(metric_key, 0) or 0)))
    return {"fastest": fastest, "balanced": balanced, "max_context": max_ctx}


def describe_selection(best, probe, baseline, reason):
    cfg = best["config"]
    limits = context_limits(probe, cfg)
    selected = best["context"]
    resident, startup = limits.get("fits"), limits.get("starts")
    issues = list(best.get("anomalies", []))
    if best.get("spill_bytes"):
        issues.append("Experts already use disk at startup. Disk speed and file caching can change the result.")
    elif resident is not None and selected > resident:
        issues.append("The selected context may move experts into system RAM as it fills.")
    if startup is not None and selected > startup:
        issues.append("The measured configuration exceeds the default topology's startup estimate.")
    if best.get("community_target_met"):
        reason = "Native context reached at least 85% of matching community conversation and 16K prefill speeds."
    confidence = "Medium"
    if issues:
        confidence = "Low"
    elif best.get("valid_reps", 0) >= 3 or (best.get("community_target_met") and baseline.top_matches
                                          and baseline.top_matches[0].confidence == "high"):
        confidence = "High"
    if best.get("cached"):
        reason += " Reused a recent matching measurement."
    if best.get("repeat_tg_tps"):
        reason += (f" First pass {best['first_tg_tps']:.2f} t/s, "
                   f"repeat median {best['repeat_tg_tps']:.2f} t/s.")
    if best.get("spill_bytes"):
        reason += f" Basalt placed {best['spill_bytes'] / 1024**3:.1f} GiB of experts on disk. Disk reads may limit speed."
    topology = cfg.get("gpu_topology", "single")
    spec = f" · spec={cfg['spec']}" if "spec" in cfg else ""
    return dict(reason=f"{best['trial_id']} · {topology} GPU · {cfg.get('kv', 'default')} KV{spec}. {reason}",
                confidence=confidence, anomalies=issues, cached=bool(best.get("cached")),
                resident_context=resident, startup_context=startup, selected_context=selected)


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
    gpu_str = ", ".join(f"GPU{g.index} {g.name} ({g.vram_mib // 1024} GiB)" for g in hw.gpus)
    lines.append(f"=== basalt-optimize: {probe.pack.model or probe.pack.arch} ({probe.pack.quant or 'unknown'}) ===")
    max_ctx_lbl = f"{probe.pack.context_length} ({probe.pack.context_source})" if probe.pack.context_length else "unknown"
    prof = probe.profile
    lines.append(
        f"Hardware: {hw.cpu_name} ({hw.cpu_cores} cores) | RAM {hw.ram_total_mib // 1024} GiB ({hw.ram_gbps:.1f} GB/s, {prof.ram_tier}) | "
        f"{gpu_str} (vram={prof.vram_tier}, main=GPU{prof.main_gpu}) | max_ctx={max_ctx_lbl}"
    )

    if baseline.top_matches:
        b0 = baseline.top_matches[0]
        lines.append(
            f"Community baseline ({baseline.total_rows_for_model} rows, nearest {b0.similarity:.0f}%): "
            f"{b0.submitter} on {b0.gpu_summary} ({b0.quant}, {b0.kv}) -> "
            f"decode {b0.decode_tps:.1f} t/s, pp16k {b0.prefill_16k_tps:.1f} t/s"
        )
    else:
        lines.append("Community baseline: no matching rows found for this model.")

    ok_count = sum(1 for t in trials if t.get("status") == "OK")
    lines.append(f"\nRESULTS: {ok_count}/{len(trials)} configs succeeded")

    picks = select_picks(trials, metric_key=metric_key)
    for label, key in (("FASTEST", "fastest"), ("BALANCED", "balanced"), ("MAX CONTEXT", "max_context")):
        t = picks.get(key)
        if not t:
            continue
        cfg = t.get("config") or {}
        tg = float(t.get("tg_tps", 0) or 0)
        pp = float(t.get("pp_tps", 0) or 0)
        ctx = int(t.get("context", 0) or 0)
        if t.get("fixtures") == "conv" and baseline.top_matches:
            match = baseline.top_matches[0]
            cmp_b = compare_to_baseline(tg, t.get("pp_by_depth", {}).get("16384", 0),
                                        replace(baseline, expected_decode_tps=match.decode_conv_tps,
                                                expected_prefill_16k_tps=match.prefill_16k_tps))
        else:
            cmp_b = compare_to_baseline(tg, pp, baseline) if metric_key != "agg_tps" else {"tg_pct": None, "pp_pct": None, "warnings": []}
        pct_str = f"  ({cmp_b['tg_pct']:.0f}% of baseline)" if cmp_b["tg_pct"] is not None else ""
        if metric_key == "agg_tps" and baseline.expected_decode_tps > 0:
            pct_str = f"  (single-stream ref: {baseline.expected_decode_tps:.1f} t/s)"
        extra = f"  agg={t['agg_tps']:.1f} t/s  min_stream={t['min_stream_tps']:.1f} t/s" if "agg_tps" in t else ""
        if t.get("ttft_ms") is not None:
            extra += f"  ttft={float(t['ttft_ms']):.1f} ms"
        lines.append(f"\n### {label}")
        lines.append(f"  tg={tg:.1f} t/s  pp={pp:.1f} t/s  ctx={ctx}{extra}{pct_str}")
        lines.append(f"  config: {json.dumps(cfg, sort_keys=True)}")
        lines.append(f"  serve:  {_serve_cmd(engine_bin, model_path, cfg, probe)}")
        for w in cmp_b["warnings"]:
            lines.append(f"  warning: {w}")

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
    if frontier:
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


def write_html_report(
    out_path: str | Path,
    probe: ProbeResult,
    baseline: BaselineSummary,
    trials: list[dict[str, Any]],
    effects: list[MainEffect],
    *,
    metric_key: str = "tg_tps",
    recommendation: dict[str, Any] | None = None,
) -> Path:
    p = Path(out_path)
    p.parent.mkdir(parents=True, exist_ok=True)

    frontier = pareto_frontier(trials, x_key="context", y_key=metric_key)
    max_delta = max((e.delta for e in effects), default=1.0) or 1.0

    effect_bars = []
    for i, e in enumerate(effects[:12]):
        w = max(2, int(280 * (e.delta / max_delta)))
        y = 10 + i * 24
        effect_bars.append(
            f'<text x="4" y="{y + 14}" fill="#e2e8f0" font-size="12">{html.escape(e.factor)}</text>'
            f'<rect x="150" y="{y + 2}" width="{w}" height="16" rx="3" fill="#38bdf8"/>'
            f'<text x="{156 + w}" y="{y + 14}" fill="#94a3b8" font-size="11">{e.delta:.2f} (best: {html.escape(str(e.best_level))})</text>'
        )
    svg_h = max(40, 20 + len(effect_bars) * 24)
    effects_svg = f'<svg width="560" height="{svg_h}" xmlns="http://www.w3.org/2000/svg">{"".join(effect_bars)}</svg>'

    # A missing measurement is not a measured zero, and rejected trials have no rates.
    def measurement(trial, key):
        value = trial.get(key)
        if trial.get("status") != "OK" or value is None or float(value) <= 0:
            return "—"
        return f"{float(value):.1f}"

    show_aggregate = metric_key == "agg_tps" or any(t.get("agg_tps") for t in trials)
    aggregate_heading = "<th>Total t/s</th>" if show_aggregate else ""
    rows_html = []
    for t in trials:
        cfg = html.escape(json.dumps(t.get("config") or {}, sort_keys=True))
        spill = f"{t['spill_bytes'] / 1024**3:.1f}" if "spill_bytes" in t else "—"
        notes = [*t.get("anomalies", [])]
        if t.get("pp_by_depth"):
            notes.append("Prefill " + ", ".join(f"pp{depth} {speed:.2f} t/s"
                                               for depth, speed in t["pp_by_depth"].items()))
        if t.get("repeat_tg_tps"):
            notes.append(f"First pass {t['first_tg_tps']:.2f} t/s, repeat median {t['repeat_tg_tps']:.2f} t/s.")
        if t.get("error"):
            notes.append(str(t["error"]))
        source = "Cached" if t.get("cached") else "Skipped" if t.get("status") == "SKIP_PRED" else "Local"
        if (t.get("config") or {}).get("source") == "saved":
            source = "Saved settings"
        aggregate_cell = f"<td>{measurement(t, 'agg_tps')}</td>" if show_aggregate else ""
        brief = " · ".join(f"{key}={t['config'][key]}" for key in
                           ("gpu_topology", "kv", "max_context", "max_running", "spec")
                           if key in (t.get("config") or {}))
        rows_html.append(
            f"<tr><td>{html.escape(str(t.get('trial_id', '')))}</td>"
            f"<td>{html.escape(str(t.get('status', '')))}</td>"
            f"<td>{source}</td><td>{html.escape(' '.join(notes))}</td>"
            f"<td>{html.escape(str(t.get('fixtures', '—')))}</td>"
            f"<td>{measurement(t, 'tg_tps')}</td>"
            f"{aggregate_cell}"
            f"<td>{measurement(t, 'pp_tps')}</td>"
            f"<td>{measurement(t, 'ttft_ms')}</td>"
            f"<td>{int(t.get('context', 0) or 0)}</td>"
            f"<td>{spill}</td><td>{html.escape(brief)}<details><summary>Full settings</summary><code>{cfg}</code></details></td></tr>"
        )

    pareto_rows = "".join(
        f"<li>ctx={int(t.get('context', 0))} | {metric_key}={float(t.get(metric_key, 0)):.1f} t/s | kv={html.escape(str((t.get('config') or {}).get('kv', '-')))}</li>"
        for t in frontier
    )

    # Quick comparisons do not estimate main effects; a lone point is not a trade-off.
    analysis_html = ""
    if len(frontier) > 1:
        analysis_html += f"<h2>Context / throughput trade-offs</h2><ul>{pareto_rows}</ul>"
    if effects:
        analysis_html += f"<h2>Estimated setting effects</h2>{effects_svg}"

    selection = "<p>No validated profile was saved.</p>"
    if recommendation:
        r = recommendation
        selection = f"<p>{html.escape(r['reason'])} Confidence: {r['confidence']}.</p>"
        selection += "<p>" + " · ".join(
            f"{label}: {r[key]:,}" if r[key] is not None else f"{label}: unknown"
            for label, key in [("Selected", "selected_context"), ("GPU resident estimate", "resident_context"),
                               ("Startup estimate", "startup_context")]) + "</p>"
        selection += "".join(f"<p>{html.escape(note)}</p>" for note in r["anomalies"])
    doc = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<title>basalt-optimize report: {html.escape(probe.pack.model or probe.pack.arch)}</title>
<style>
body {{ font-family: system-ui, -apple-system, sans-serif; background: #0f172a; color: #e2e8f0; margin: 24px; }}
h1, h2 {{ color: #38bdf8; }}
table {{ border-collapse: collapse; width: 100%; margin-top: 12px; font-size: 13px; }}
th, td {{ border: 1px solid #334155; padding: 6px 8px; text-align: left; }}
th {{ background: #1e293b; }}
code {{ color: #a5f3fc; }}
</style>
</head>
<body>
<h1>basalt-optimize: {html.escape(probe.pack.model or probe.pack.arch)} ({html.escape(probe.pack.quant)})</h1>
<p>CPU: {html.escape(probe.hardware.cpu_name)} | RAM: {probe.hardware.ram_total_mib / 1024:.0f} GiB ({probe.hardware.ram_gbps:.1f} GB/s) | Baseline rows: {baseline.total_rows_for_model}</p>
{selection}
<p>Decode is per stream; total throughput, when measured, sums concurrent streams.
Context is the configured limit, not the prompt depth used for the decode measurement.
A dash means not measured or not applicable. Single-stream trials do not measure TTFT; Verify profile measures it separately.</p>
<p>Community speeds use different prompts and may differ in quantization and KV settings;
a hardware match is not a speed guarantee.</p>
{analysis_html}
<h2>All Trials ({len(trials)})</h2>
<table>
<thead><tr><th>Trial</th><th>Status</th><th>Source</th><th>Warnings</th><th>Fixtures</th><th>Decode / stream t/s</th>{aggregate_heading}<th>Prefill t/s</th><th>TTFT ms</th><th>Context</th><th>Experts on disk (GiB)</th><th>Config</th></tr></thead>
<tbody>{"".join(rows_html)}</tbody>
</table>
</body>
</html>
"""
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
