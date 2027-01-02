"""Community benchmark baseline matching for basalt-optimize."""
from __future__ import annotations

import json
import math
import re
from dataclasses import asdict, dataclass, field
from datetime import date
from pathlib import Path
from statistics import median
from typing import Any

from refresh_community import supported_version
from .probe import ProbeResult


@dataclass
class BaselineMatch:
    similarity: float
    submitter: str
    model: str
    quant: str
    kv: str
    gpu_summary: str
    gpu_mode: str
    decode_tps: float
    prefill_16k_tps: float
    engine_args: str
    ram_gbps: float = 0.0
    ram_gib: float = 0.0
    file_path: str = ""
    decode_conv_tps: float = 0.0
    decode_struct_tps: float = 0.0
    decode_prose_tps: float = 0.0
    run_date: str = ""
    engine_version: str = ""
    confidence: str = "low"
    early_stop_eligible: bool = False
    eligibility_reasons: list[str] = field(default_factory=list)
    independent_sources: int = 0


@dataclass
class BaselineSummary:
    model: str
    total_rows_for_model: int
    top_matches: list[BaselineMatch] = field(default_factory=list)
    expected_decode_tps: float = 0.0
    expected_prefill_16k_tps: float = 0.0
    recommended_kv: str = ""
    recommended_gpu_mode: str = "single"
    anchor_config: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


def _norm_slug(s: str) -> str:
    return re.sub(r"[^a-z0-9]+", "", s.lower())


def _quant_key(label):
    label = label.strip().casefold()
    stq = re.fullmatch(r"stq[ _-]*([0-9](?:\.[0-9]+)?)\s*(?:bpw)?", label)
    if stq:
        return f"stq {float(stq[1]):g}"
    return re.sub(r"\s*[-+/]\s*", "/", label)


def _quant_tier(q: str) -> str:
    ql = q.lower()
    if "nvfp4" in ql or "fp4" in ql:
        return "fp4"
    if "mxfp8" in ql or "fp8" in ql or "q8" in ql:
        return "8bit"
    if "stq" in ql or "iq" in ql:
        return "stq"
    if "q4" in ql:
        return "q4"
    if "exl3" in ql:
        return "exl3"
    if "q5" in ql or "q6" in ql:
        return "q56"
    return ql


def _parse_engine_args(args_str: str) -> dict[str, str]:
    toks = args_str.split()
    out: dict[str, str] = {}
    i = 0
    while i < len(toks):
        if toks[i].startswith("--") and i + 1 < len(toks) and not toks[i + 1].startswith("--"):
            out[toks[i]] = toks[i + 1]
            i += 2
        else:
            i += 1
    return out


SNAPSHOT = Path(__file__).with_name("community.jsonl")
UPDATED = SNAPSHOT.parents[2] / "community.cache"


def community_source(root: Path, override: str | None) -> str:
    local = root / "docs" / "community"
    return override or str(local if (local / "runs").is_dir() else UPDATED if UPDATED.is_file() else SNAPSHOT)


def load_community_runs(community_dir: str | Path) -> list[dict[str, Any]]:
    if Path(community_dir) == UPDATED:
        try:
            with UPDATED.open(encoding="utf-8") as source:
                count = int(source.readline().split(" ")[0])
                rows = [dict(json.loads(line), _file_path=str(UPDATED)) for line in source]
                if rows and len(rows) == count and all(
                        isinstance(row.get("model"), str) and isinstance(row.get("gpus"), list)
                        and all(isinstance(g, dict) for g in row["gpus"]) for row in rows):
                    # Validate the original count before filtering caches from older Forge versions.
                    eligible = [row for row in rows if supported_version(row.get("engine_version"))]
                    if eligible:
                        return eligible
        except (OSError, TypeError, ValueError):
            pass
        community_dir = SNAPSHOT
    if Path(community_dir) == SNAPSHOT:
        with SNAPSHOT.open(encoding="utf-8") as source:
            return [dict(json.loads(line), _file_path=str(SNAPSHOT)) for line in source]
    runs_dir = Path(community_dir) / "runs"
    if not runs_dir.is_dir():
        return []
    rows: list[dict[str, Any]] = []
    for p in sorted(runs_dir.rglob("*.json")):
        try:
            d = json.loads(p.read_text(encoding="utf-8"))
            if isinstance(d, dict) and isinstance(d.get("gpus", []), list) and all(
                isinstance(gpu, dict) for gpu in d.get("gpus", [])
            ):
                d["_file_path"] = str(p)
                rows.append(d)
        except (OSError, ValueError):
            continue
    return rows


def _number(value: Any) -> float:
    try:
        number = float(value)
    except (ValueError, TypeError, OverflowError):
        return 0.0
    return number if not isinstance(value, bool) and math.isfinite(number) and number > 0 else 0.0


def _version(value: str) -> tuple[int, int] | None:
    match = re.fullmatch(r"v?(\d{1,4})\.(\d{1,4})(?:\.\d+)?(?:[-+].*)?", (value or "").strip())
    return (int(match[1]), int(match[2])) if match else None


def _assess(match: BaselineMatch, row: dict[str, Any], probe: ProbeResult, today: date) -> None:
    """Keep approximate matches as hints, but require comparable data to skip a trial."""
    reasons = match.eligibility_reasons
    hw = probe.hardware
    if match.similarity < 90:
        reasons.append("similarity below 90")
    if row.get("preset") != "community-1" or not match.submitter:
        reasons.append("unverified benchmark source")
    if not match.quant or _quant_key(match.quant) != _quant_key(probe.pack.quant):
        reasons.append("different or unknown quantization")
    if not match.kv or not (match.decode_tps and match.decode_conv_tps and match.prefill_16k_tps):
        reasons.append("missing or invalid workload measurements")
    parsed = _parse_engine_args(match.engine_args)
    if _quant_key(match.quant) in {"stq", "mixed"}:
        reasons.append("pack bitrate or mixed formats unknown")
    if probe.pack.drafter_label and "--drafter" in parsed:
        if parsed["--drafter"].casefold() not in probe.pack.drafter_label.casefold().split(" + "):
            reasons.append("different drafter")
    supported = (probe.gpu_plan.get("kv") or {}).get("supported")
    if supported and match.kv not in supported:
        reasons.append("KV format unsupported by this installation")
    if parsed.get("--kv", match.kv) != match.kv:
        reasons.append("KV format disagrees with engine arguments")
    if not hw.os_name or str(row.get("os", "")).casefold() != hw.os_name.casefold():
        reasons.append("different or unknown operating system")
    try:
        age = (today - date.fromisoformat(match.run_date)).days
    except ValueError:
        age = -1
    if not 0 <= age <= 90:
        reasons.append("run date missing or outside the last 90 days")
    local = _version(hw.engine_version)
    remote = _version(match.engine_version)
    if not local or not remote or local[0] != remote[0] or abs(local[1] - remote[1]) > 1:
        reasons.append("unknown or incompatible engine version")

    # Only compare the cards that would actually execute the workload.
    if match.gpu_mode == "single":
        indices = [probe.profile.main_gpu]
    elif match.gpu_mode in {"peer", "split"}:
        indices = [int(i) for i in getattr(probe.profile, match.gpu_mode + "_gpus").split(",") if i.isdecimal()]
    else:
        indices = []
    cards = {gpu.index: gpu for gpu in hw.gpus}
    gpus = row.get("gpus") or []
    if not indices or len(gpus) != len(indices) or (
        "--gpu" in parsed and len(parsed["--gpu"].split(",")) != len(gpus)
    ):
        reasons.append("different or unknown GPU layout")
    for index, card in zip(indices, gpus):
        gpu = cards.get(index)
        capacity = _number(card.get("vram_gib"))
        power = _number(card.get("power_w"))
        if (not gpu or not gpu.name or _norm_slug(gpu.name) != _norm_slug(str(card.get("name", "")))
                or not capacity or not math.isclose(gpu.vram_mib / 1024, capacity, rel_tol=0.1)):
            reasons.append("different GPU model or memory size")
            break
        if power and gpu.power_limit_w and not math.isclose(power, gpu.power_limit_w, rel_tol=0.2):
            reasons.append("different GPU power limits")
            break
    match.early_stop_eligible = not reasons


def _score_row(row: dict[str, Any], probe: ProbeResult) -> tuple[float, BaselineMatch]:
    hw = probe.hardware
    gpus = row.get("gpus") or []
    r_gpu0 = gpus[0] if gpus else {}
    r_gpu_name = str(r_gpu0.get("name", ""))
    r_vram = _number(r_gpu0.get("vram_gib"))
    r_ngpu = len(gpus)

    parsed = _parse_engine_args(str(row.get("engine_args", "")))
    kv = str(row.get("kv") or "")
    # DeepSeek reports both storage types for the single --kv fp8 setting.
    if probe.pack.arch == "deepseek41" and kv == "fp8+fp4" and parsed.get("--kv") == "fp8":
        kv = "fp8"
    r_mode = parsed.get("--gpu-mode", "single" if r_ngpu <= 1 else "peer")

    score = 0.0
    if hw.gpus:
        main_gpu = next((gpu for gpu in hw.gpus if gpu.index == probe.profile.main_gpu), hw.gpus[0])
        my_name = main_gpu.name.lower()
        rn_low = r_gpu_name.lower()
        if my_name and _norm_slug(my_name) == _norm_slug(rn_low):
            score += 35.0
        elif my_name and any(tok in rn_low for tok in ("5050", "5060 ti", "5060", "5070 ti", "5070", "5080", "5090", "1000", "2000", "4000", "4500", "5000", "6000", "gb10") if tok in my_name):
            score += 18.0
        my_vram_gib = main_gpu.vram_mib / 1024.0
        if r_vram > 0 and my_vram_gib > 0:
            score += 12.0 * (min(my_vram_gib, r_vram) / max(my_vram_gib, r_vram))

    # An idle second card must not lower a single-card reference's score.
    r_total_vram = sum(_number(g.get("vram_gib")) for g in gpus)
    local_cards = [main_gpu] if hw.gpus and r_mode == "single" else hw.gpus
    if r_mode in ("peer", "split"):
        selected = getattr(probe.profile, r_mode + "_gpus").split(",")
        local_cards = [gpu for gpu in hw.gpus if str(gpu.index) in selected]
    my_total_vram = sum(g.vram_mib for g in local_cards) / 1024.0
    if r_total_vram > 0 and my_total_vram > 0:
        score += 15.0 * (min(my_total_vram, r_total_vram) / max(my_total_vram, r_total_vram))
    if r_ngpu == len(local_cards):
        score += 10.0
    elif r_ngpu == 1 and len(local_cards) > 1:
        score += 4.0

    # Quant match
    r_quant = str(row.get("quant", ""))
    if probe.pack.quant and _quant_key(r_quant) == _quant_key(probe.pack.quant):
        score += 15.0
    elif probe.pack.quant and _quant_tier(r_quant) == _quant_tier(probe.pack.quant):
        score += 7.0

    # RAM capacity & bandwidth
    r_ram_gib = _number(row.get("ram_gib"))
    my_ram_gib = hw.ram_total_mib / 1024.0
    if my_ram_gib > 0 and r_ram_gib > 0:
        score += 8.0 * (min(my_ram_gib, r_ram_gib) / max(my_ram_gib, r_ram_gib))
    r_ram_gbps = _number(row.get("ram_gbps"))
    if hw.ram_gbps > 0 and r_ram_gbps > 0:
        score += 8.0 * (min(hw.ram_gbps, r_ram_gbps) / max(hw.ram_gbps, r_ram_gbps))

    # OS match
    if str(row.get("os", "")).lower() == hw.os_name.lower():
        score += 4.0

    score = min(100.0, score)
    gpu_summary = f"{r_ngpu}x {r_gpu_name}".strip()
    match = BaselineMatch(
        similarity=round(score, 1),
        submitter=str(row.get("submitter") or "").strip(),
        model=str(row.get("model", "")),
        quant=r_quant,
        kv=kv,
        gpu_summary=gpu_summary,
        gpu_mode=r_mode,
        decode_tps=_number(row.get("decode_tps")),
        decode_conv_tps=_number(row.get("decode_conv_tps")),
        decode_struct_tps=_number(row.get("decode_struct_tps")),
        decode_prose_tps=_number(row.get("decode_prose_tps")),
        prefill_16k_tps=_number(row.get("prefill_16k_tps")),
        engine_args=str(row.get("engine_args", "")),
        ram_gbps=r_ram_gbps,
        ram_gib=r_ram_gib,
        file_path=str(row.get("_file_path", "")),
        run_date=str(row.get("date") or ""),
        engine_version=str(row.get("engine_version") or ""),
    )
    return score, match


def comparable_reference(baseline, probe, cfg, fixtures):
    field_name = {"conv": "decode_conv_tps", "struct": "decode_struct_tps",
                  "prose": "decode_prose_tps", "conv,struct,prose": "decode_tps"}.get(fixtures)
    if not field_name or not probe.pack.quant or cfg.get("gpu_order") == "reverse":
        return None
    for match in baseline.top_matches:
        flags = _parse_engine_args(match.engine_args)
        if any(cfg.get(key) and cfg[key] != "auto" and cfg[key] != flags.get("--" + key.replace("_", "-"))
               for key in ("drafter", "gpu_share")):
            continue
        if (match.early_stop_eligible and _quant_key(match.quant) == _quant_key(probe.pack.quant)
                and match.kv == cfg.get("kv") and match.gpu_mode == cfg.get("gpu_topology", "single")
                and getattr(match, field_name) > 0):
            return {"decode_tps": getattr(match, field_name), "fixtures": fixtures,
                    "gpu": match.gpu_summary, "submitter": match.submitter,
                    "kv": match.kv, "quant": match.quant}
    return None


def _rank_matches(matches: list[BaselineMatch]) -> list[BaselineMatch]:
    # One vote per submitter for a given workload. Prefer close, recent runs
    # instead of choosing whichever repeated submission happened to run fastest.
    matches.sort(key=lambda m: (m.early_stop_eligible, m.similarity, m.run_date), reverse=True)
    unique: dict[tuple[str, ...], BaselineMatch] = {}
    cohorts: dict[tuple[str, ...], list[BaselineMatch]] = {}
    for match in matches:
        workload = (match.gpu_mode, match.kv, _quant_key(match.quant))
        key = (*workload, match.submitter.casefold() or match.file_path)
        if key in unique:
            continue
        unique[key] = match
        if match.early_stop_eligible:
            cohorts.setdefault(workload, []).append(match)
    for cohort in cohorts.values():
        # A single unusually slow or fast result must not set the target.
        # Require a majority within 25% of both medians. With just two
        # submitters require them to agree directly.
        conv = median(m.decode_conv_tps for m in cohort)
        pp = median(m.prefill_16k_tps for m in cohort)
        consistent = [
            m for m in cohort if abs(m.decode_conv_tps - conv) <= conv * 0.25
            and abs(m.prefill_16k_tps - pp) <= pp * 0.25
        ]
        if len(cohort) == 2:
            a, b = cohort
            if not (math.isclose(a.decode_conv_tps, b.decode_conv_tps, rel_tol=0.25)
                    and math.isclose(a.prefill_16k_tps, b.prefill_16k_tps, rel_tol=0.25)):
                consistent = []
        for match in cohort:
            match.independent_sources = len(cohort)
            if len(consistent) <= len(cohort) / 2 or match not in consistent:
                match.early_stop_eligible = False
                match.eligibility_reasons.append("independent measurements disagree")
            else:
                match.confidence = "high" if len(cohort) > 1 else "medium"
    return sorted(unique.values(), key=lambda m: (
        m.early_stop_eligible, m.confidence == "high", m.similarity, m.run_date
    ), reverse=True)


def match_baseline(probe: ProbeResult, community_dir: str | Path, *, gpu_mode_filter: str = "",
                   today: date | None = None) -> BaselineSummary:
    rows = load_community_runs(community_dir)
    target_slug = _norm_slug(probe.pack.model or probe.gpu_plan.get("model", ""))
    # Compatibility checks read every local record. Only current runs may influence tuning.
    matched_rows = [r for r in rows if _norm_slug(str(r.get("model", ""))) == target_slug
                    and supported_version(r.get("engine_version"))] if target_slug else []

    scored = []
    today = today or date.today()
    for row in matched_rows:
        _, match = _score_row(row, probe)
        _assess(match, row, probe, today)
        scored.append(match)
    if gpu_mode_filter:
        scored = [m for m in scored if m.gpu_mode == gpu_mode_filter]
    else:
        verdict = str((probe.gpu_plan.get("memory") or {}).get("verdict", "fits"))
        if verdict == "fits":
            scored = [m for m in scored if m.gpu_mode == "single"]
        elif probe.valid_modes:
            allowed = set(probe.valid_modes)
            scored = [m for m in scored if m.gpu_mode in allowed]
    top = _rank_matches(scored)[:5]

    summary = BaselineSummary(
        model=probe.pack.model or str(probe.gpu_plan.get("model", "unknown")),
        total_rows_for_model=len(matched_rows),
        top_matches=top,
    )

    kv_info = probe.gpu_plan.get("kv") or {}
    supported_kv = list(kv_info.get("supported") or [])
    default_kv = str(kv_info.get("default") or (supported_kv[0] if supported_kv else "fp16"))

    if top:
        best = top[0]
        summary.expected_decode_tps = best.decode_tps
        summary.expected_prefill_16k_tps = best.prefill_16k_tps
        kv_cand = best.kv.split("+")[0] if "+" in best.kv else best.kv
        summary.recommended_kv = kv_cand if kv_cand in supported_kv else default_kv
        summary.recommended_gpu_mode = best.gpu_mode if best.gpu_mode in probe.valid_modes else "single"
    else:
        summary.recommended_kv = str(probe.gpu_plan.get("community_kv") or default_kv)
        summary.recommended_gpu_mode = "single"

    summary.anchor_config = {
        "gpu_topology": summary.recommended_gpu_mode,
        "kv": summary.recommended_kv,
        "max_context": int(probe.gpu_plan.get("max_context") or 16384),
        "spec": int(probe.gpu_plan.get("spec") or 0),
    }
    return summary


def compare_to_baseline(
    measured_tg: float,
    measured_pp: float,
    baseline: BaselineSummary,
) -> dict[str, Any]:
    out: dict[str, Any] = {"tg_pct": None, "pp_pct": None, "warnings": []}
    best_similarity = baseline.top_matches[0].similarity if baseline.top_matches else 0.0
    if baseline.expected_decode_tps > 0 and measured_tg > 0:
        pct = 100.0 * measured_tg / baseline.expected_decode_tps
        out["tg_pct"] = round(pct, 1)
        if pct < 75.0 and best_similarity >= 80.0:
            out["warnings"].append(
                f"Decode {measured_tg:.1f} t/s is {pct:.0f}% of nearest community baseline "
                f"({baseline.expected_decode_tps:.1f} t/s); check GPU power limit, PCIe link, or thermals."
            )
    if baseline.expected_prefill_16k_tps > 0 and measured_pp > 0:
        pct_pp = 100.0 * measured_pp / baseline.expected_prefill_16k_tps
        out["pp_pct"] = round(pct_pp, 1)
    return out
