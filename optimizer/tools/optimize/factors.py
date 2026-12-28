"""Basalt knob registry, use-case runbooks, flag emitters, and --gpu-plan fit pruner."""
from __future__ import annotations

import hashlib
import json
import math
import subprocess
from dataclasses import dataclass
from typing import Any

from .baselines import BaselineSummary
from .probe import ProbeResult, context_limits, get_largest_context, mode_plan


@dataclass(frozen=True)
class UseCaseSpec:
    name: str
    driver: str
    fixtures: str
    prefill_depths: tuple[int, ...]
    parallel: int
    ctx_floor: int
    prompt_tokens: int
    gen_tokens: int
    reuse: float
    objective: str
    probe_ceiling: bool = False


USE_CASES: dict[str, UseCaseSpec] = {
    "single": UseCaseSpec(
        name="single",
        driver="bench",
        fixtures="conv,struct,prose",
        prefill_depths=(16384,),
        parallel=1,
        ctx_floor=16384,
        prompt_tokens=512,
        gen_tokens=256,
        reuse=0.0,
        objective="tg_tps",
        probe_ceiling=False,
    ),
    "max-context": UseCaseSpec(
        name="max-context",
        driver="bench",
        fixtures="conv,struct",
        prefill_depths=(16384, 32768, 65536),
        parallel=1,
        ctx_floor=65536,
        prompt_tokens=1024,
        gen_tokens=256,
        reuse=0.0,
        objective="tg_tps",
        probe_ceiling=True,
    ),
    "agents": UseCaseSpec(
        name="agents",
        driver="server",
        fixtures="conv,struct",
        prefill_depths=(16384,),
        parallel=4,
        ctx_floor=65536,
        prompt_tokens=4096,
        gen_tokens=128,
        reuse=0.75,
        objective="agg_tps",
        probe_ceiling=False,
    ),
    "multi-user": UseCaseSpec(
        name="multi-user",
        driver="server",
        fixtures="conv,struct",
        prefill_depths=(16384,),
        parallel=8,
        ctx_floor=16384,
        prompt_tokens=1024,
        gen_tokens=256,
        reuse=0.25,
        objective="agg_tps",
        probe_ceiling=False,
    ),
}

KV_QUALITY_ORDER = ("f32", "fp16", "int8", "fp8", "k8v5", "k8v4", "nvfp4", "q4_0")
LOSSY_KV = {"nvfp4", "k8v4", "q4_0"}
PREFERRED_KV = ("int8", "nvfp4")


@dataclass
class Factor:
    name: str
    levels: list[Any]
    footprint_relevant: bool = False
    description: str = ""
    lossy: bool = False


KNOWN_FACTORS = frozenset({
    "gpu_topology", "gpu_share", "kv", "max_context", "kv_resident", "spec", "drafter",
    "draft_experts", "suffix_draft", "vram_reserve_mib", "ram_reserve_mib", "peer_exclusive", "no_prompt_split",
    "ple_io", "ple_row_cache", "resident_budget_gib", "prefill_cpu_share", "prefill",
    "pool_affinity", "pool_workers", "adapt_every", "adapt_swaps", "max_running", "kv_pool",
    "prompt_cache", "conversation_cache_mib", "relaxed_drafting", "route_tail_skip",
})


@dataclass
class FitVerdict:
    ok: bool
    verdict: str
    why: str = ""
    free_vram_min_mib: int = 0
    experts_on_gpu_share: float | None = None
    host_ram_mib: int = 0
    placements: tuple = ()
    memory: dict | None = None


def _flag_supported_for_arch(flag_name: str, probe: ProbeResult) -> bool:
    if probe.pack.arch == "glm5next" and flag_name in ("kv", "kv-resident", "max-running"):
        return False
    cli_flag = f"--{flag_name}"
    if probe.supported_flags and cli_flag not in probe.supported_flags:
        return False
    spec = probe.flag_specs.get(flag_name)
    if not spec:
        return True
    arch = probe.pack.arch
    if arch:
        models = spec.get("models")
        if models and arch not in models:
            return False
        exc = spec.get("except")
        if exc and arch in exc:
            return False
    return True


def _filter_kv_levels(
    probe: ProbeResult,
    min_kv: str,
    include_experimental: bool,
    *,
    use_case_name: str = "single",
    model_max: int = 262144,
) -> list[str]:
    kv_info = probe.gpu_plan.get("kv") or {}
    supported = list(kv_info.get("supported") or ["fp16"])
    experimental = set(kv_info.get("experimental") or [])
    if not include_experimental:
        supported = [k for k in supported if k not in experimental]
    if not supported:
        supported = list(kv_info.get("supported") or ["fp16"])

    if min_kv == "auto":
        no_f32 = [k for k in supported if k != "f32"] or supported
        near_lossless = [k for k in no_f32 if k not in LOSSY_KV] or no_f32
        verdict = str((probe.gpu_plan.get("memory") or {}).get("verdict", "fits"))
        largest = get_largest_context(probe.gpu_plan)
        best_nl_starts = max((int((largest.get(k) or {}).get("starts", 0) or 0) for k in near_lossless), default=0)
        if probe.profile.vram_tier in ("tight", "mid") and (verdict != "fits" or use_case_name == "max-context" or best_nl_starts < model_max):
            return no_f32
        if use_case_name in ("max-context", "agents", "multi-user") and best_nl_starts < model_max:
            has_more = any(int((largest.get(k) or {}).get("starts", 0) or 0) > best_nl_starts for k in no_f32 if k in LOSSY_KV)
            if has_more or (use_case_name in ("agents", "multi-user") and model_max >= 524288):
                return no_f32
        return [k for k in no_f32 if k in near_lossless or k == "nvfp4"]

    if min_kv != "any":
        if min_kv in KV_QUALITY_ORDER:
            max_idx = KV_QUALITY_ORDER.index(min_kv)
            filtered = [k for k in supported if k in KV_QUALITY_ORDER and KV_QUALITY_ORDER.index(k) <= max_idx]
            if filtered:
                supported = filtered
        else:
            near_lossless = [k for k in supported if k not in LOSSY_KV and k != "f32"]
            supported = near_lossless or [k for k in supported if k == "f32"]
            if not supported:
                raise ValueError("This pack has no near-lossless KV format. Choose Auto or another format.")
    return supported


def resolve_model_max_context(probe: ProbeResult, max_ctx_cap: int = 0) -> int:
    largest_ctx = get_largest_context(probe.gpu_plan)
    gp_max = max((int(v.get("starts", 0) or 0) for v in largest_ctx.values()), default=0)
    native = probe.pack.context_length or gp_max or 262144
    return min(native, max_ctx_cap) if max_ctx_cap > 0 else native


def shared_context(probe, cfg, streams, cap=0):
    """Estimate per-stream headroom. The engine still checks the exact launch."""
    slots = max(1, streams, int(cfg.get("max_running") or 0))
    starts = context_limits(probe, cfg).get("starts") or 0
    share = max(1, starts // slots) if starts > 0 else USE_CASES["multi-user"].ctx_floor
    target = min(resolve_model_max_context(probe, cap), share)
    return (target // 1024) * 1024 if target >= 1024 else target


def _vram_share_ratio(probe: ProbeResult, gpu_list: str) -> str:
    ids = [int(x) for x in gpu_list.split(",") if x.strip().isdigit()]
    cards = {gpu.index: gpu for gpu in probe.hardware.gpus}
    vrams = [max(1, round(cards[i].vram_mib / 1024)) for i in ids if i in cards]
    if len(vrams) < 2:
        return "1,1"
    g = vrams[0]
    for v in vrams[1:]:
        g = math.gcd(g, v)
    return ",".join(str(v // g) for v in vrams)


def _resident_supported(kv, probe: ProbeResult) -> bool:
    return (kv not in ("k8v4", "k8v5")
            and not (probe.pack.arch == "qwen35" and kv == "nvfp4")
            and _flag_supported_for_arch("kv-resident", probe))


def _resident_levels(probe):
    arch = probe.pack.arch
    if arch in ("mistral5", "museglimmer"):
        syntax = probe.flag_specs.get("kv-resident", {}).get("value", "").split("|")
        return [0, *(v for v in ("host", "auto") if v in syntax and (v == "host" or arch == "museglimmer"))]
    return [0, 8192 if arch in ("qwen35", "qwen35moe") else 20480, 32768, 65536]


def _valid_resident(value, probe):
    if probe.pack.arch in ("mistral5", "museglimmer"):
        return value in _resident_levels(probe)
    return type(value) is int and value >= 0


def _priorities(probe):
    # Only the first columns vary in small experimental designs.
    if probe.hardware.unified_memory:
        return ["kv_resident", "prefill", "spec", "suffix_draft"]
    focus = {"qwen4exp": ["gpu_share", "drafter"], "hy4flash": ["ple_io", "ple_row_cache"],
             "deepseek41": ["ple_io", "draft_experts"], "ernie55": ["draft_experts"],
             "mistral5": ["kv_resident", "resident_budget_gib", "pool_workers"],
             "museglimmer": ["kv_resident", "resident_budget_gib"]}.get(probe.pack.arch, [])
    return focus + (["spec", "suffix_draft"] if probe.gpu_plan.get("spec") else [])


def capabilities(probe, factors=()):
    """Report what this build and pack can use. Missing metadata stays unknown."""
    pack = probe.pack
    kv = probe.gpu_plan.get("kv") or {}
    placement = {}
    for mode in ("peer", "split"):
        plan = probe.mode_plans.get(mode) or {}
        if mode in probe.valid_modes:
            placement[mode] = "Available"
        elif plan.get("inconclusive"):
            placement[mode] = "Could not verify placement. Retry the preview."
        else:
            placement[mode] = plan.get("error") or plan.get("memory_reason") or "No eligible card group."
    strategy = []
    if probe.hardware.unified_memory:
        strategy.append("Spark unified memory · CPU and GPU share RAM. Basalt sizes expert and table storage automatically.")
    identity = " · ".join(filter(None, [pack.quant or pack.declared_quant, pack.drafter_label]))
    if identity:
        strategy.append(identity)
    active = {f.name: f for f in factors if len(f.levels) > 1}
    focus = [active[k].description for k in _priorities(probe) if k in active]
    if focus:
        strategy.append("Tuning priorities · " + " · ".join(focus))
    if len(probe.hardware.gpus) > 1:
        for card in probe.hardware.gpus:
            if card.h2d_gbps > 0:
                strategy.append(f"GPU {card.index} · {card.name} · host transfer {card.h2d_gbps:.1f} GB/s")
    if pack.arch == "glm5next":
        strategy.append("GLM uses fixed f32 cache storage. Forge omits --kv.")
    if probe.gpu_plan.get("spec") and "spec" in active:
        strategy.append(f"Engine draft window {probe.gpu_plan['spec']} · candidates "
                        + ", ".join(map(str, active["spec"].levels)))
    return dict(arch=pack.arch, engine=probe.hardware.engine_version, placement=placement, strategy=strategy,
                kv=kv.get("supported") or [], experimental=kv.get("experimental") or [],
                fixed_kv=pack.arch == "glm5next",
                flag_source="engine and registry" if probe.supported_flags and probe.flag_specs else
                            "engine" if probe.supported_flags else "registry" if probe.flag_specs else "unknown",
                unavailable=sorted(name for name in KNOWN_FACTORS - {"gpu_topology", "gpu_share"}
                                   if not _flag_supported_for_arch(name.replace("_", "-"), probe)))


def normalize_trial(cfg: dict[str, Any], probe: ProbeResult) -> dict[str, Any]:
    """Keep trial identities consistent with the flags actually sent."""
    if cfg.get("max_running") and not _flag_supported_for_arch("max-running", probe):
        cfg = {key: value for key, value in cfg.items() if key != "max_running"}
    if cfg.get("kv_resident") and (not _resident_supported(cfg.get("kv"), probe)
                                   or not _valid_resident(cfg["kv_resident"], probe)):
        cfg = dict(cfg, kv_resident=0)
    g_share = cfg.get("gpu_share")
    if g_share is None or str(g_share) == "auto":
        return cfg
    topo = str(cfg.get("gpu_topology", "single"))
    prof = probe.profile
    if topo == "peer" and len(prof.peer_gpus.split(",")) >= 2:
        cards = prof.peer_gpus
    elif topo in ("split", "tensor") and len(prof.split_gpus.split(",")) >= 2:
        cards = prof.split_gpus
    else:
        cards = str(prof.main_gpu)
    if len(str(g_share).split(",")) == len(cards.split(",")):
        return cfg
    normalized = dict(cfg)
    normalized.pop("gpu_share", None)
    return normalized


RESERVES = ("ram_reserve_mib", "vram_reserve_mib")


def validate_reserves(cfg, overrides=None):
    for name in RESERVES:
        values = [cfg[name]] if name in cfg else []
        values.extend((overrides or {}).get(name, []))
        if any(type(v) is not int or v < 0 for v in values):
            raise ValueError(f"{name} must be a nonnegative whole number of MiB")


def _pack_reserve(probe: ProbeResult) -> int:
    hw = probe.hardware
    if hw.unified_memory and hw.os_name == "Linux" and _flag_supported_for_arch("ram-reserve-mib", probe):
        return 4096
    if (hw.ram_total_mib and probe.pack.total_bytes > hw.ram_total_mib * 1024**2
            and _flag_supported_for_arch("ram-reserve-mib", probe)):
        return min(12288, max(1024, (hw.ram_available_mib or hw.ram_total_mib) // 10))
    return 0


def prefer_direct(probe: ProbeResult, cfg: dict[str, Any]) -> bool:
    """Keep room for expert weights and the host reserve before locking the table."""
    plan = mode_plan(probe, cfg.get("gpu_topology", "single"))
    hosts = plan.get("ple_hosts", {})
    ram = hosts.get("ram", {})
    total = int(ram.get("total") or 0)
    available = [int(v) for v in (ram.get("available"), probe.hardware.ram_available_mib * 1024**2) if v]
    if not total or not available:
        return True
    reserve = int(cfg.get("ram_reserve_mib", _pack_reserve(probe) or 2048)) * 1024**2
    if total + reserve > min(available):
        direct = int(hosts.get("direct", {}).get("total") or 0)
        return not direct or direct < total
    return probe.profile.ram_tier in ("tight", "mid")


def build_factor_space(
    probe: ProbeResult,
    baseline: BaselineSummary,
    use_case: UseCaseSpec,
    *,
    min_kv: str = "auto",
    include_experimental: bool = False,
    allow_lossy: bool = False,
    max_ctx_cap: int = 0,
    parallel_override: int | None = None,
    factor_overrides: dict[str, list[Any]] | None = None,
    pins: dict[str, Any] | None = None,
) -> list[Factor]:
    factors: list[Factor] = []
    mem = probe.gpu_plan.get("memory") or {}
    verdict = str(mem.get("verdict", "fits"))
    experts_total = int((mem.get("experts") or {}).get("total", 0) or 0)
    prof = probe.profile
    model_max = resolve_model_max_context(probe, max_ctx_cap)

    # 1. GPU topology & share
    topo_levels = ["single"]
    slow_pcie_peer = len(probe.hardware.gpus) >= 2 and any(
        0.0 < g.h2d_gbps < 10.0 for g in probe.hardware.gpus if g.index != prof.main_gpu
    )
    mode_order = ("peer", "pool", "split") if use_case.driver == "server" else ("peer", "split", "pool")
    ordered_modes = [m for m in mode_order if m in probe.valid_modes] + [m for m in probe.valid_modes if m not in mode_order]
    for m in ordered_modes:
        if m == "pool" and use_case.driver != "server":
            continue
        if m == "split" and slow_pcie_peer and verdict == "fits" and (pins or {}).get("gpu_topology") != "split":
            continue
        if m not in topo_levels:
            topo_levels.append(m)
    if pins and "gpu_topology" in pins and pins["gpu_topology"] not in topo_levels:
        raise ValueError(f"GPU mode {pins['gpu_topology']} is unavailable for this goal and hardware. Choose Auto or one of: {', '.join(topo_levels)}.")
    if len(topo_levels) > 1:
        factors.append(Factor("gpu_topology", topo_levels, footprint_relevant=True, description="GPU placement mode"))
        if any(m in topo_levels for m in ("peer", "split")) and len(probe.hardware.gpus) >= 2:
            override = (factor_overrides or {}).get("gpu_topology")
            pinned = (pins or {}).get("gpu_topology")
            if pinned:
                selected_topos = {pinned}
            elif override:
                selected_topos = set(override if isinstance(override, (list, tuple, set)) else [override])
            else:
                selected_topos = set(topo_levels)
            share_levels = ["auto"]
            for mode in ("peer", "split"):
                if mode not in selected_topos:
                    continue
                cards = prof.peer_gpus if mode == "peer" else prof.split_gpus
                n_cards = len(cards.split(","))
                if n_cards < 2:
                    continue
                for level in (",".join(["1"] * n_cards), _vram_share_ratio(probe, cards)):
                    if level not in share_levels:
                        share_levels.append(level)
            if len(share_levels) == 1:
                cards = prof.split_gpus if (pins or {}).get("gpu_topology") == "split" or "peer" not in topo_levels else prof.peer_gpus
                n_cards = len(cards.split(","))
                for level in (",".join(["1"] * n_cards), _vram_share_ratio(probe, cards)):
                    if level not in share_levels:
                        share_levels.append(level)
            factors.append(Factor("gpu_share", share_levels, footprint_relevant=True, description="Multi-GPU relative shares"))

    # 2. KV cache format
    kv_levels = _filter_kv_levels(probe, min_kv, include_experimental, use_case_name=use_case.name, model_max=model_max)
    # Two-level designs sample the default and its nearest neighbor.
    if len(kv_levels) > 2 and all(k in kv_levels for k in PREFERRED_KV):
        kv_levels = [*PREFERRED_KV, *(k for k in kv_levels if k not in PREFERRED_KV)]
    if (probe.pack.arch == "glm5next" or len(kv_levels) > 1
            or kv_levels[0] in PREFERRED_KV or min_kv == "near-lossless"):
        factors.append(Factor("kv", kv_levels, footprint_relevant=True, description="KV cache precision"))

    # 3. Context capacity
    modes = [pins["gpu_topology"]] if pins and "gpu_topology" in pins else topo_levels
    kv_starts = [
        int((limits.get(k) or {}).get("starts", 0) or 0)
        for mode in modes
        for limits in [get_largest_context(mode_plan(probe, mode))]
        for k in kv_levels
    ]
    max_starts = max(kv_starts, default=0)
    ceiling = min(model_max, max_starts) if max_starts > 0 else model_max
    ceiling = (ceiling // 1024) * 1024 if ceiling >= 1024 else ceiling
    if use_case.name == "max-context":
        ladder = (65536, 262144, 524288, 1048576) if ceiling >= 1048576 else (65536, 131072, 262144)
        grid = [c for c in ladder if c <= ceiling]
    else:
        ladder = (16384, 65536, 262144, 524288, 1048576) if ceiling >= 1048576 else (8192, 16384, 32768, 65536, 131072, 262144)
        grid = [c for c in ladder if use_case.ctx_floor <= c <= ceiling]
    if not grid:
        grid = [min(use_case.ctx_floor, ceiling)] if ceiling > 0 else [8192]
    elif ceiling > grid[-1]:
        grid.append(ceiling)
    # A single capped level must still reach the engine. Omitting it lets
    # basalt-bench silently choose a larger context for its fixtures.
    if len(grid) > 1 or (max_ctx_cap > 0 and "max_context" not in (pins or {})):
        factors.append(Factor("max_context", grid, footprint_relevant=True, description="KV context capacity"))

    # 4. KV streaming (--kv-resident)
    if (any(_resident_supported(k, probe) for k in kv_levels)
            and (verdict == "ram" or prof.vram_tier in ("tight", "mid") or use_case.name == "max-context")):
        levels = _resident_levels(probe)
        if len(levels) > 1:
            factors.append(Factor("kv_resident", levels, footprint_relevant=True, description="KV residency"))

    # 5. Speculative decoding window (--spec)
    if _flag_supported_for_arch("spec", probe):
        default_spec = int(probe.gpu_plan.get("spec") or 0)
        if probe.pack.arch == "qwen35" and default_spec >= 16:
            spec_levels = [8, 12, 16]
        elif probe.pack.arch in ("deepseek41", "hy4flash") and default_spec == 6:
            spec_levels = [2, 4, 6]
        elif probe.pack.arch == "mistral5" and default_spec == 4:
            spec_levels = [2, 3, 4]
        elif default_spec > 8:
            spec_levels = [6, 10, 16]
        elif default_spec > 0:
            spec_levels = [4, 6, 8]
        else:
            spec_levels = [4, 6]
        if default_spec > 0 and default_spec not in spec_levels:
            spec_levels.insert(0, default_spec)
        if (pins or {}).get("spec") == 0 and default_spec > 0:
            spec_levels.append(0)
        if probe.gpu_plan.get("spec") == 0:
            spec_levels.insert(0, 0)
        factors.append(Factor("spec", spec_levels, footprint_relevant=True, description="Speculative verify window"))

    # 6. Drafter selection (only include when >1 drafter section is present in the pack)
    if _flag_supported_for_arch("drafter", probe) and probe.pack.has_drafter:
        drafter_levels: list[str] = []
        if probe.pack.has_dmtp:
            drafter_levels.append("dmtp")
        if probe.pack.has_dflash2:
            drafter_levels.append("dflash2")
        if probe.pack.has_mtp:
            drafter_levels.append("mtp")
        if len(drafter_levels) > 1:
            factors.append(Factor("drafter", drafter_levels, footprint_relevant=False, description="Drafter architecture"))

    # 7. Draft experts
    if _flag_supported_for_arch("draft-experts", probe):
        # ERNIE sizes its hot-expert cache from free VRAM when this flag is omitted.
        slots = ["auto", 32, 64, 96, 128] if probe.pack.arch == "ernie55" else [32, 64, 96, 128]
        factors.append(Factor("draft_experts", slots, footprint_relevant=True, description="Drafter experts in VRAM"))

    # 8. Suffix draft
    if _flag_supported_for_arch("suffix-draft", probe):
        factors.append(Factor("suffix_draft", [0, 3, 5], footprint_relevant=False, description="Prompt-lookup suffix length"))

    # 9. MoE / RAM-tier / VRAM-tier knobs
    host_info = mem.get("host") or {}
    host_total_mib = int(host_info.get("total", 0) or 0) // (1024 * 1024)
    host_expert_mib = int(host_info.get("expert_bytes", 0) or 0) // (1024 * 1024)
    ram_avail_mib = probe.hardware.ram_available_mib or probe.hardware.ram_total_mib
    # Keep headroom when the pack exceeds physical RAM and experts must stream.
    # The user can pin a different reserve for their workload.
    reserve = _pack_reserve(probe)
    if reserve and "ram_reserve_mib" not in (pins or {}) and "ram_reserve_mib" not in (factor_overrides or {}):
        factors.append(Factor("ram_reserve_mib", [reserve], footprint_relevant=True,
                              description="RAM reserved for the system (MiB)"))

    if (verdict == "ram" or prof.vram_tier in ("tight", "mid")) and _flag_supported_for_arch("vram-reserve-mib", probe):
        if probe.hardware.os_name in ("Windows", "WSL2"):
            factors.append(Factor("vram_reserve_mib", [512, 700, 1024], footprint_relevant=True, description="VRAM reserve (MiB)"))
        elif prof.vram_tier in ("tight", "mid"):
            factors.append(Factor("vram_reserve_mib", [256, 512, 700], footprint_relevant=True, description="VRAM reserve (MiB)"))
        else:
            factors.append(Factor("vram_reserve_mib", [300, 544, 700], footprint_relevant=True, description="VRAM reserve (MiB)"))

    if "peer" in topo_levels and _flag_supported_for_arch("peer-exclusive", probe):
        if prof.ram_tier in ("tight", "mid") or (host_expert_mib > 0 and ram_avail_mib < host_expert_mib * 1.4):
            factors.append(Factor("peer_exclusive", [False, True], footprint_relevant=True, description="Hold peer experts only on peer GPU"))
    if "peer" in topo_levels and _flag_supported_for_arch("no-prompt-split", probe) and (prof.heterogeneous_gpus or slow_pcie_peer):
        factors.append(Factor("no_prompt_split", [False, True], footprint_relevant=False, description="Keep prompt layers on main GPU in peer mode"))

    if not probe.hardware.unified_memory and _flag_supported_for_arch("ple-io", probe) and probe.pack.has_ple:
        levels = ["direct"]
        pinned = pins or {}
        modes = [pinned["gpu_topology"]] if "gpu_topology" in pinned else topo_levels
        if pinned.get("ple_io") == "ram" or any(
            not prefer_direct(probe, dict(pinned, gpu_topology=mode)) for mode in modes
        ):
            levels.append("ram")
        factors.append(Factor("ple_io", levels, footprint_relevant=True, description="PLE n-gram table I/O"))
    if not probe.hardware.unified_memory and _flag_supported_for_arch("ple-row-cache", probe) and probe.pack.has_ple:
        if prof.ram_tier != "massive" or ram_avail_mib <= host_total_mib + 32768:
            prc_levels = [1048576, 8000000, 24000000] if ram_avail_mib > 16384 else [1048576, 8000000]
            factors.append(Factor("ple_row_cache", prc_levels, footprint_relevant=True, description="PLE n-gram row cache"))

    if experts_total > 0 and verdict == "ram":
        if not probe.hardware.unified_memory and _flag_supported_for_arch("resident-budget-gib", probe) and (prof.ram_tier == "tight" or (host_total_mib > 0 and host_total_mib > ram_avail_mib * 0.75)):
            reserve_mib = next((int(f.levels[0]) for f in factors if f.name == "ram_reserve_mib"), 6144)
            if "ram_reserve_mib" in (pins or {}):
                reserve_mib = int(pins["ram_reserve_mib"])
            avail_gib = max(1, int((ram_avail_mib - reserve_mib) // 1024))
            if probe.hardware.os_name in ("Windows", "WSL2") and probe.hardware.ram_total_mib > 0:
                roof_45_gib = max(4, int((probe.hardware.ram_total_mib * 0.45) // 1024))
                safe_gib = min(avail_gib, roof_45_gib)
            else:
                safe_gib = avail_gib
            factors.append(Factor("resident_budget_gib", ["auto", safe_gib], footprint_relevant=True, description="RAM expert budget (GiB)"))
        if _flag_supported_for_arch("prefill-cpu-share", probe):
            factors.append(Factor("prefill_cpu_share", [0.0, 0.3, 0.6, 0.8], footprint_relevant=False, description="CPU share of streamed prompt experts"))
        if _flag_supported_for_arch("prefill", probe):
            factors.append(Factor("prefill", ["auto", "auto:16384", "auto:32768"], footprint_relevant=False, description="Prompt chunk size"))
        if _flag_supported_for_arch("pool-affinity", probe):
            factors.append(Factor("pool_affinity", ["default", "auto", "p-cores", "all"], footprint_relevant=False, description="CPU expert pool affinity"))
        if _flag_supported_for_arch("pool-workers", probe) and probe.hardware.cpu_cores >= 8:
            c = probe.hardware.cpu_cores
            pw = sorted({0, max(2, c // 2), max(2, c - 2)})
            factors.append(Factor("pool_workers", pw, footprint_relevant=False, description="CPU expert pool workers"))
        if _flag_supported_for_arch("adapt-every", probe):
            factors.append(Factor("adapt_every", [1, 4], footprint_relevant=False, description="Adaptive expert swap cadence"))
        if _flag_supported_for_arch("adapt-swaps", probe):
            factors.append(Factor("adapt_swaps", [48, 96, 192], footprint_relevant=False, description="Max experts swapped per round"))

    # 10. Server concurrency knobs (prioritized ahead of fine CPU/MoE knobs so they never overflow L27)
    if use_case.driver == "server":
        srv_factors: list[Factor] = []
        par = parallel_override or use_case.parallel
        if _flag_supported_for_arch("max-running", probe):
            mr_levels = sorted({max(1, par), max(1, par * 2)})
            if len(mr_levels) > 1:
                srv_factors.append(Factor("max_running", mr_levels, footprint_relevant=True, description="Max concurrent slots"))
        if _flag_supported_for_arch("kv-pool", probe):
            srv_factors.append(Factor("kv_pool", ["on", "full"], footprint_relevant=True, description="KV pool allocation policy"))
        if _flag_supported_for_arch("prompt-cache", probe):
            srv_factors.append(Factor("prompt_cache", [0, 6, 12], footprint_relevant=False, description="Conversation checkpoints"))
        if prof.ram_tier in ("high", "massive") and _flag_supported_for_arch("conversation-cache-mib", probe):
            srv_factors.append(Factor("conversation_cache_mib", [0, 4096, 8192], footprint_relevant=False, description="Parked conversation RAM budget"))
        # Insert server knobs right after core topology/KV/context/drafter knobs
        insert_at = min(len(factors), 6)
        factors[insert_at:insert_at] = srv_factors

    # 11. Opt-in lossy knobs
    if allow_lossy:
        if _flag_supported_for_arch("relaxed-drafting", probe):
            factors.append(Factor("relaxed_drafting", [0.0, 0.5, 0.7], footprint_relevant=False, description="Relaxed drafting threshold", lossy=True))
        if _flag_supported_for_arch("route-tail-skip", probe):
            factors.append(Factor("route_tail_skip", [0, 6, 7], footprint_relevant=False, description="Skip cold tail experts", lossy=True))

    # Apply --factor and --pin overrides
    overrides = factor_overrides or {}
    pin_map = pins or {}
    validate_reserves(pin_map, overrides)
    by_name = {f.name: f for f in factors}
    footprint_names = {"kv", "max_context", "gpu_topology", "kv_resident", "max_running", "kv_pool", "ram_reserve_mib",
                       "resident_budget_gib", "ple_io", "ple_row_cache"}

    def _ensure_factor(name: str) -> Factor:
        if (name in KNOWN_FACTORS - {"gpu_topology", "gpu_share", "kv", "kv_resident"}
                and not _flag_supported_for_arch(name.replace("_", "-"), probe)):
            raise ValueError(f"{name} is unavailable for this model and Basalt build")
        if name in by_name:
            return by_name[name]
        if name not in KNOWN_FACTORS:
            raise ValueError(f"unknown factor {name!r}")
        factor = Factor(name, [], footprint_relevant=(name in footprint_names))
        factors.append(factor)
        by_name[name] = factor
        return factor

    for name, vals in overrides.items():
        if not vals:
            raise ValueError(f"factor {name!r} has no levels")
        if name == "kv" and probe.pack.arch == "glm5next" and vals != ["f32"]:
            raise ValueError("GLM-5.3-Flash uses fixed f32 KV storage")
        _ensure_factor(name).levels = list(vals)
    for name, val in pin_map.items():
        if name == "kv_pool" and val is True:
            val = "on"
        factor = _ensure_factor(name)
        if not factor.levels:
            factor.levels = [val]
        elif val not in factor.levels:
            raise ValueError(f"pin {name}={val!r} is not in levels {factor.levels}")
        else:
            factor.levels = [val]

    if "kv" in by_name:
        supported = (probe.gpu_plan.get("kv") or {}).get("supported") or []
        for level in by_name["kv"].levels:
            if not include_experimental and level in ((probe.gpu_plan.get("kv") or {}).get("experimental") or []):
                raise ValueError(f"Enable experimental formats to use {level} KV")
            if supported and level not in supported:
                raise ValueError(f"KV format {level} is unavailable. Supported formats: {', '.join(supported)}")
    if "kv_resident" in by_name:
        if not all(_valid_resident(v, probe) for v in by_name["kv_resident"].levels):
            raise ValueError(f"Invalid kv_resident for {probe.pack.arch}. Try {_resident_levels(probe)}")
        levels = by_name["kv"].levels if "kv" in by_name else kv_levels
        compatible = [k for k in levels if _resident_supported(k, probe)]
        if not compatible:
            if pin_map.get("kv_resident") or any(overrides.get("kv_resident", [])):
                raise ValueError("kv_resident is unavailable for the selected model and KV format")
            factors.remove(by_name["kv_resident"])
        elif pin_map.get("kv_resident") and "kv" in by_name:
            by_name["kv"].levels = compatible
    if max_ctx_cap > 0 and any(int(v) > max_ctx_cap for v in by_name["max_context"].levels):
        raise ValueError("max_context exceeds --max-ctx")
    priority = ["gpu_topology", "kv", "max_context", "max_running", "kv_pool", *_priorities(probe)]
    factors.sort(key=lambda f: priority.index(f.name) if f.name in priority else len(priority))
    return factors


def ordered_cards(cfg, cards):
    if cfg.get("gpu_order") == "reverse" and cfg.get("gpu_topology") in ("peer", "split"):
        return ",".join(reversed(cards.split(",")))
    return cards


def config_to_engine_flags(cfg: dict[str, Any], probe: ProbeResult) -> list[str]:
    """Single source of truth: convert a config dict to exact engine CLI flags."""
    validate_reserves(cfg)
    flags: list[str] = []
    topo = str(cfg.get("gpu_topology", "single"))
    prof = probe.profile
    if topo == "peer" and len(prof.peer_gpus.split(",")) >= 2:
        gpu_arg = ordered_cards(cfg, prof.peer_gpus)
        flags.extend(["--gpu", gpu_arg, "--gpu-mode", "peer"])
    elif topo in ("split", "tensor") and len(prof.split_gpus.split(",")) >= 2:
        gpu_arg = ordered_cards(cfg, prof.split_gpus)
        flags.extend(["--gpu", gpu_arg, "--gpu-mode", topo])
    else:
        gpu_arg = str(prof.main_gpu)
        flags.extend(["--gpu", gpu_arg])

    g_share = str(cfg.get("gpu_share", "auto"))
    if topo in ("peer", "split") and g_share != "auto" and len(g_share.split(",")) == len(gpu_arg.split(",")):
        flags.extend(["--gpu-share", g_share])

    kv = cfg.get("kv")
    if kv and _flag_supported_for_arch("kv", probe):
        flags.extend(["--kv", str(kv)])

    ctx = cfg.get("max_context")
    if ctx:
        flags.extend(["--max-context", str(int(ctx))])

    kv_res = cfg.get("kv_resident")
    if kv_res and _valid_resident(kv_res, probe) and _resident_supported(kv, probe):
        flags.extend(["--kv-resident", str(kv_res)])

    if "spec" in cfg and _flag_supported_for_arch("spec", probe):
        flags.extend(["--spec", str(int(cfg["spec"]))])

    # Constrained pair: dmtp does not run with gpu-mode split (dflash2 does as of 76923e54e)
    if "drafter" in cfg and cfg["drafter"] and _flag_supported_for_arch("drafter", probe):
        drafter = "mtp" if (topo == "split" and str(cfg["drafter"]) == "dmtp") else str(cfg["drafter"])
        flags.extend(["--drafter", drafter])

    if cfg.get("draft_experts") not in (None, "auto") and _flag_supported_for_arch("draft-experts", probe):
        flags.extend(["--draft-experts", str(int(cfg["draft_experts"]))])

    if "suffix_draft" in cfg and _flag_supported_for_arch("suffix-draft", probe):
        flags.extend(["--suffix-draft", str(int(cfg["suffix_draft"]))])

    if "ple_io" in cfg and cfg["ple_io"] and _flag_supported_for_arch("ple-io", probe):
        flags.extend(["--ple-io", str(cfg["ple_io"])])

    if "ple_row_cache" in cfg and int(cfg["ple_row_cache"] or 0) > 0 and _flag_supported_for_arch("ple-row-cache", probe):
        flags.extend(["--ple-row-cache", str(int(cfg["ple_row_cache"]))])

    if cfg.get("ram_reserve_mib") is not None and int(cfg["ram_reserve_mib"]) >= 0 and _flag_supported_for_arch("ram-reserve-mib", probe):
        flags.extend(["--ram-reserve-mib", str(int(cfg["ram_reserve_mib"]))])

    if "checkpoint_pool_mib" in cfg and int(cfg["checkpoint_pool_mib"] or 0) > 0 and _flag_supported_for_arch("checkpoint-pool-mib", probe):
        flags.extend(["--checkpoint-pool-mib", str(int(cfg["checkpoint_pool_mib"]))])

    if cfg.get("vram_reserve_mib") is not None and int(cfg["vram_reserve_mib"]) >= 0 and _flag_supported_for_arch("vram-reserve-mib", probe):
        flags.extend(["--vram-reserve-mib", str(int(cfg["vram_reserve_mib"]))])

    if topo == "peer" and cfg.get("peer_exclusive") and _flag_supported_for_arch("peer-exclusive", probe):
        flags.append("--peer-exclusive")
    if topo == "peer" and cfg.get("no_prompt_split") and _flag_supported_for_arch("no-prompt-split", probe):
        flags.append("--no-prompt-split")
    if topo == "peer" and cfg.get("peer_reserve_mib") and _flag_supported_for_arch("peer-reserve-mib", probe):
        flags.extend(["--peer-reserve-mib", str(cfg["peer_reserve_mib"])])

    rb = cfg.get("resident_budget_gib")
    if rb and str(rb) != "auto" and _flag_supported_for_arch("resident-budget-gib", probe):
        flags.extend(["--resident-budget-gib", str(rb)])

    if "prefill_cpu_share" in cfg and _flag_supported_for_arch("prefill-cpu-share", probe):
        flags.extend(["--prefill-cpu-share", str(cfg["prefill_cpu_share"])])

    if "prefill" in cfg and cfg["prefill"] and _flag_supported_for_arch("prefill", probe):
        flags.extend(["--prefill", str(cfg["prefill"])])

    if cfg.get("pool_affinity") not in (None, "", "default") and _flag_supported_for_arch("pool-affinity", probe):
        flags.extend(["--pool-affinity", str(cfg["pool_affinity"])])

    if "pool_workers" in cfg and int(cfg["pool_workers"] or 0) > 0 and _flag_supported_for_arch("pool-workers", probe):
        flags.extend(["--pool-workers", str(int(cfg["pool_workers"]))])

    if "adapt_every" in cfg and _flag_supported_for_arch("adapt-every", probe):
        flags.extend(["--adapt-every", str(int(cfg["adapt_every"]))])

    if "adapt_swaps" in cfg and _flag_supported_for_arch("adapt-swaps", probe):
        flags.extend(["--adapt-swaps", str(int(cfg["adapt_swaps"]))])

    if "max_running" in cfg and int(cfg["max_running"] or 0) > 0 and _flag_supported_for_arch("max-running", probe):
        flags.extend(["--max-running", str(int(cfg["max_running"]))])

    kv_pool = cfg.get("kv_pool")
    if kv_pool is not None and kv_pool is not False and str(kv_pool).strip().lower() not in ("", "false", "off") and _flag_supported_for_arch("kv-pool", probe):
        if kv_pool is True or str(kv_pool).strip().lower() in ("true", "on"):
            kv_pool_value = "on"
        else:
            kv_pool_value = str(kv_pool)
        flags.extend(["--kv-pool", kv_pool_value])

    if "prompt_cache" in cfg and _flag_supported_for_arch("prompt-cache", probe):
        flags.extend(["--prompt-cache", str(int(cfg["prompt_cache"]))])

    if "relaxed_drafting" in cfg and float(cfg["relaxed_drafting"] or 0) > 0 and _flag_supported_for_arch("relaxed-drafting", probe):
        flags.extend(["--relaxed-drafting", str(cfg["relaxed_drafting"])])

    if "route_tail_skip" in cfg and int(cfg["route_tail_skip"] or 0) > 0 and _flag_supported_for_arch("route-tail-skip", probe):
        flags.extend(["--route-tail-skip", str(int(cfg["route_tail_skip"]))])

    return flags


def config_to_server_flags(cfg: dict[str, Any], probe: ProbeResult) -> list[str]:
    flags = config_to_engine_flags(cfg, probe)
    if cfg.get("conversation_cache_mib") and int(cfg["conversation_cache_mib"]) > 0 and _flag_supported_for_arch("conversation-cache-mib", probe):
        flags.extend(["--conversation-cache-mib", str(int(cfg["conversation_cache_mib"]))])
        if cfg.get("conversation_cache_min_tokens") and int(cfg["conversation_cache_min_tokens"]) > 0 and _flag_supported_for_arch("conversation-cache-min-tokens", probe):
            flags.extend(["--conversation-cache-min-tokens", str(int(cfg["conversation_cache_min_tokens"]))])
        if cfg.get("conversation_cache_eviction") and _flag_supported_for_arch("conversation-cache-eviction", probe):
            flags.extend(["--conversation-cache-eviction", str(cfg["conversation_cache_eviction"])])
    if cfg.get("fit_max_tokens"):
        flags.append("--fit-max-tokens")
    vision = cfg.get("vision")
    if vision and str(vision).strip().lower() not in ("", "off"):
        flags.extend(["--vision", str(vision)])
        if cfg.get("media_cache") and str(vision).strip().lower() == "dynamic":
            flags.append("--media-cache")
    reasoning_budget = cfg.get("reasoning_budget_tokens")
    if reasoning_budget is not None and int(reasoning_budget) > 0:
        flags.extend(["--reasoning-budget-tokens", str(int(reasoning_budget))])
    answer_room = cfg.get("answer_room")
    if answer_room is not None:
        flags.extend(["--answer-room", str(answer_room)])
    topo = str(cfg.get("gpu_topology", "single"))
    if topo == "pool" and len(probe.profile.split_gpus.split(",")) >= 2:
        out: list[str] = []
        i = 0
        while i < len(flags):
            if flags[i] == "--gpu" and i + 1 < len(flags):
                out.extend(["--gpu", probe.profile.split_gpus, "--gpu-mode", "pool"])
                i += 2
            else:
                out.append(flags[i])
                i += 1
        return out
    return flags


def config_to_basalt_config(cfg: dict[str, Any], model_path: str, probe: ProbeResult) -> dict[str, Any]:
    """Emit a version 2 basalt_config.json matching docs/configuration/examples.md."""
    entry: dict[str, Any] = {"model": model_path}
    topo = str(cfg.get("gpu_topology", "single"))
    prof = probe.profile
    if topo == "peer" and len(prof.peer_gpus.split(",")) >= 2:
        entry["gpu"] = ordered_cards(cfg, prof.peer_gpus)
        entry["gpu-mode"] = "peer"
    elif topo in ("split", "tensor", "pool") and len(prof.split_gpus.split(",")) >= 2:
        entry["gpu"] = ordered_cards(cfg, prof.split_gpus)
        entry["gpu-mode"] = topo
    else:
        entry["gpu"] = str(prof.main_gpu)

    g_share = str(cfg.get("gpu_share", "auto"))
    if topo in ("peer", "split") and g_share != "auto" and len(g_share.split(",")) == len(entry["gpu"].split(",")):
        entry["gpu-share"] = g_share

    if cfg.get("kv") and _flag_supported_for_arch("kv", probe):
        entry["kv"] = str(cfg["kv"])
    if cfg.get("max_context"):
        entry["max-context"] = int(cfg["max_context"])
    if cfg.get("max_running") and int(cfg["max_running"]) > 0 and _flag_supported_for_arch("max-running", probe):
        entry["max-running"] = int(cfg["max_running"])
    kv_pool = cfg.get("kv_pool")
    if kv_pool is not None and kv_pool is not False and str(kv_pool).strip().lower() not in ("", "false", "off"):
        if kv_pool is True or str(kv_pool).strip().lower() in ("true", "on"):
            entry["kv-pool"] = True
        elif isinstance(kv_pool, int) and not isinstance(kv_pool, bool):
            entry["kv-pool"] = kv_pool
        else:
            entry["kv-pool"] = str(kv_pool)
    if cfg.get("spec") is not None and int(cfg["spec"]) >= 0 and _flag_supported_for_arch("spec", probe):
        entry["spec"] = int(cfg["spec"])
    if cfg.get("drafter") and _flag_supported_for_arch("drafter", probe):
        entry["drafter"] = "mtp" if (topo == "split" and str(cfg["drafter"]) == "dmtp") else str(cfg["drafter"])
    if cfg.get("suffix_draft") is not None and _flag_supported_for_arch("suffix-draft", probe):
        entry["suffix-draft"] = int(cfg["suffix_draft"])
    if cfg.get("prompt_cache") is not None and _flag_supported_for_arch("prompt-cache", probe):
        entry["prompt-cache"] = int(cfg["prompt_cache"])
    if cfg.get("pool_workers") and int(cfg["pool_workers"]) > 0:
        entry["pool-workers"] = int(cfg["pool_workers"])
    if cfg.get("relaxed_drafting") and float(cfg["relaxed_drafting"]) > 0:
        entry["relaxed-drafting"] = float(cfg["relaxed_drafting"])
    if cfg.get("draft_experts") not in (None, "auto") and _flag_supported_for_arch("draft-experts", probe):
        entry["draft-experts"] = int(cfg["draft_experts"])
    if cfg.get("route_tail_skip") is not None and _flag_supported_for_arch("route-tail-skip", probe):
        route_tail_skip = cfg["route_tail_skip"]
        if isinstance(route_tail_skip, bool):
            if route_tail_skip:
                entry["route-tail-skip"] = True
        elif int(route_tail_skip or 0) > 0:
            entry["route-tail-skip"] = int(route_tail_skip)
    if cfg.get("fit_max_tokens"):
        entry["fit-max-tokens"] = True
    vision = cfg.get("vision")
    if vision and str(vision).strip().lower() not in ("", "off"):
        entry["vision"] = str(vision)
        if cfg.get("media_cache") and str(vision).strip().lower() == "dynamic":
            entry["media-cache"] = True
    if cfg.get("reasoning_budget_tokens") and int(cfg["reasoning_budget_tokens"]) > 0:
        entry["reasoning-budget-tokens"] = int(cfg["reasoning_budget_tokens"])
    if cfg.get("answer_room") is not None:
        entry["answer-room"] = cfg["answer_room"]
    if cfg.get("conversation_cache_mib") and int(cfg["conversation_cache_mib"]) > 0:
        entry["conversation-cache-mib"] = int(cfg["conversation_cache_mib"])
        if cfg.get("conversation_cache_min_tokens") and int(cfg["conversation_cache_min_tokens"]) > 0:
            entry["conversation-cache-min-tokens"] = int(cfg["conversation_cache_min_tokens"])
        entry["conversation-cache-eviction"] = str(cfg.get("conversation_cache_eviction", "value"))

    server_sec: dict[str, Any] = {"host": "127.0.0.1", "port": cfg.get("serve_port", 8080)}
    if cfg.get("max_running") and int(cfg["max_running"]) > 1:
        server_sec["max-payload-mib"] = 2048

    doc: dict[str, Any] = {
        "version": 2,
        "models": [entry],
        "server": server_sec,
    }
    engine_sec: dict[str, Any] = {}
    if cfg.get("vram_reserve_mib") is not None and int(cfg["vram_reserve_mib"]) >= 0:
        engine_sec["vram-reserve-mib"] = int(cfg["vram_reserve_mib"])
    if cfg.get("kv_resident") and _valid_resident(cfg["kv_resident"], probe) and _resident_supported(cfg.get("kv"), probe):
        engine_sec["kv-resident"] = cfg["kv_resident"]
    if cfg.get("ple_io"):
        engine_sec["ple-io"] = str(cfg["ple_io"])
    if cfg.get("ple_row_cache") and int(cfg["ple_row_cache"]) > 0:
        engine_sec["ple-row-cache"] = int(cfg["ple_row_cache"])
    if cfg.get("ram_reserve_mib") is not None and int(cfg["ram_reserve_mib"]) >= 0:
        engine_sec["ram-reserve-mib"] = int(cfg["ram_reserve_mib"])
    if cfg.get("checkpoint_pool_mib") and int(cfg["checkpoint_pool_mib"]) > 0:
        engine_sec["checkpoint-pool-mib"] = int(cfg["checkpoint_pool_mib"])
    if cfg.get("conversation_cache_disk_mib") and int(cfg["conversation_cache_disk_mib"]) > 0:
        engine_sec["conversation-cache-disk-mib"] = int(cfg["conversation_cache_disk_mib"])
    if cfg.get("idle_sleep") and int(cfg["idle_sleep"]) > 0:
        engine_sec["idle-sleep"] = int(cfg["idle_sleep"])
    if topo == "peer" and cfg.get("peer_exclusive"):
        engine_sec["peer-exclusive"] = True
    if topo == "peer" and cfg.get("no_prompt_split"):
        engine_sec["no-prompt-split"] = True
    if topo == "peer" and cfg.get("peer_reserve_mib"):
        pr = cfg["peer_reserve_mib"]
        engine_sec["peer-reserve-mib"] = int(pr) if isinstance(pr, int) or (isinstance(pr, str) and pr.isdigit()) else str(pr)
    resident_budget = cfg.get("resident_budget_gib")
    if resident_budget is not None and str(resident_budget) != "auto" and _flag_supported_for_arch("resident-budget-gib", probe):
        engine_sec["resident-budget-gib"] = resident_budget
    def _differs_from_default(flag_name: str, val: Any, *, default_override: Any = None) -> bool:
        if default_override is not None:
            return str(val) != str(default_override)
        spec = probe.flag_specs.get(flag_name)
        if not spec or "default" not in spec:
            return True
        return str(val) != str(spec["default"])

    if cfg.get("prefill") and _flag_supported_for_arch("prefill", probe) and _differs_from_default("prefill", cfg["prefill"]):
        engine_sec["prefill"] = str(cfg["prefill"])
    if cfg.get("prefill_cpu_share") is not None and _flag_supported_for_arch("prefill-cpu-share", probe) and _differs_from_default("prefill-cpu-share", float(cfg["prefill_cpu_share"])):
        engine_sec["prefill-cpu-share"] = float(cfg["prefill_cpu_share"])
    if cfg.get("pool_affinity") not in (None, "", "default") and _flag_supported_for_arch("pool-affinity", probe):
        engine_sec["pool-affinity"] = str(cfg["pool_affinity"])
    if cfg.get("adapt_every") is not None and _flag_supported_for_arch("adapt-every", probe) and _differs_from_default("adapt-every", int(cfg["adapt_every"]), default_override=1):
        engine_sec["adapt-every"] = int(cfg["adapt_every"])
    if cfg.get("adapt_swaps") is not None and _flag_supported_for_arch("adapt-swaps", probe) and _differs_from_default("adapt-swaps", int(cfg["adapt_swaps"])):
        engine_sec["adapt-swaps"] = int(cfg["adapt_swaps"])
    if engine_sec:
        doc["engine"] = engine_sec
    return doc


def config_key(cfg: dict[str, Any]) -> str:
    return hashlib.sha1(json.dumps(cfg, sort_keys=True).encode("utf-8")).hexdigest()[:12]


def capacity_kv(largest, levels, target, preferred):
    """Prefer usable context, then GPU residency, then INT8 and NVFP4."""
    def rank(kv):
        limits = largest.get(kv) or {}
        usable = min(target, int(limits.get("starts") or 0))
        resident = usable > 0 and int(limits.get("fits") or 0) >= usable
        return usable, resident, kv == "int8", kv == "nvfp4", kv not in LOSSY_KV, kv == preferred

    return max(levels, key=rank)


def prefer_resident_kv(cfg, probe, levels, fit):
    """Compare exact plans at the same context when a preferred KV spills."""
    if fit is None or cfg.get("kv") not in PREFERRED_KV or not all(k in levels for k in PREFERRED_KV):
        return cfg
    ctx = cfg.get("max_context", 0)
    if not ctx or ctx <= context_limits(probe, cfg).get("fits", ctx):
        return cfg
    other = dict(cfg, kv="nvfp4" if cfg["kv"] == "int8" else "int8")
    if context_limits(probe, other).get("starts", 0) < ctx:
        return cfg
    current = fit.check(cfg)
    if not current.ok or current.experts_on_gpu_share in (None, 1.0):
        return cfg
    alt = fit.check(other)
    if alt.ok and alt.experts_on_gpu_share is not None and alt.experts_on_gpu_share > current.experts_on_gpu_share:
        return other
    return cfg


def recommend_instant_config(
    probe: ProbeResult,
    baseline: BaselineSummary,
    use_case: UseCaseSpec,
    *,
    max_ctx_cap: int = 0,
    parallel_override: int | None = None,
    min_kv: str = "auto",
    fit_cache: FitCache | None = None,
    pins: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Derive a safe, hardware-tailored config from probe + baseline with optional FitCache validation."""
    prof = probe.profile
    mem = probe.gpu_plan.get("memory") or {}
    verdict = str(mem.get("verdict", "fits"))
    model_max = resolve_model_max_context(probe, max_ctx_cap)

    # Topology: keep single when the model already fits on the main GPU; use peer/split only when needed
    slow_pcie_peer = len(probe.hardware.gpus) >= 2 and any(
        0.0 < g.h2d_gbps < 10.0 for g in probe.hardware.gpus if g.index != prof.main_gpu
    )
    topo = "single"
    if verdict != "fits":
        if (prof.heterogeneous_gpus or slow_pcie_peer) and "peer" in probe.valid_modes:
            topo = "peer"
        elif baseline.recommended_gpu_mode in probe.valid_modes and baseline.recommended_gpu_mode != "single":
            topo = baseline.recommended_gpu_mode
        elif verdict == "ram" and "peer" in probe.valid_modes:
            topo = "peer"

    # Use the selected layout's limits before sizing the context.
    pins = pins or {}
    topo = pins.get("gpu_topology", topo)
    largest = get_largest_context(mode_plan(probe, topo))
    kv_levels = _filter_kv_levels(probe, min_kv, False, use_case_name=use_case.name, model_max=model_max)
    if pins.get("kv_resident"):
        # Factor validation already checked explicit pins, including opt-in
        # experimental formats. Only automatic choices use the default list.
        if "kv" in pins:
            kv_levels = [pins["kv"]]
        kv_levels = [k for k in kv_levels if _resident_supported(k, probe)]
        if not kv_levels:
            raise ValueError("kv_resident is unavailable for the selected model and KV format")
    kv = baseline.recommended_kv if baseline.recommended_kv in kv_levels else (kv_levels[0] if kv_levels else "fp16")
    if "kv" in pins:
        kv = pins["kv"]
    elif use_case.name == "max-context":
        kv = capacity_kv(largest, kv_levels, pins.get("max_context", model_max), kv)
    else:
        preferred = [k for k in PREFERRED_KV if k in kv_levels and (largest.get(k) or {}).get("starts") != 0]
        if preferred:
            if use_case.driver == "server" or "max_context" in pins:
                kv = capacity_kv(largest, preferred, pins.get("max_context", model_max), preferred[0])
            else:
                kv = preferred[0]

    kv_starts = int((largest.get(kv) or {}).get("starts", 0) or model_max)
    target_ctx = min(model_max, kv_starts)
    if use_case.name not in ("max-context", "agents", "multi-user"):
        target_ctx = min(target_ctx, max(use_case.ctx_floor, 32768))
    if max_ctx_cap > 0:
        target_ctx = min(target_ctx, max_ctx_cap)
    target_ctx = max(min(use_case.ctx_floor, target_ctx), (target_ctx // 1024) * 1024)

    cfg: dict[str, Any] = {
        "gpu_topology": topo,
        "kv": kv,
        "max_context": target_ctx,
    }
    if use_case.driver == "server":
        if _flag_supported_for_arch("max-running", probe):
            cfg["max_running"] = parallel_override or use_case.parallel
            if use_case.name == "multi-user":
                cfg["max_context"] = shared_context(probe, cfg, cfg["max_running"], max_ctx_cap)
        if _flag_supported_for_arch("kv-pool", probe):
            cfg["kv_pool"] = "on"
        cfg["fit_max_tokens"] = True
        if probe.hardware.ram_available_mib >= 131072:
            cfg["conversation_cache_mib"] = 32768
            cfg["conversation_cache_min_tokens"] = 8192
            cfg["conversation_cache_eviction"] = "value"
        elif probe.hardware.ram_available_mib >= 49152:
            cfg["conversation_cache_mib"] = 13312
            cfg["conversation_cache_min_tokens"] = 8192
            cfg["conversation_cache_eviction"] = "value"
    cfg["answer_room"] = "auto"
    if probe.pack.arch in ("hy4flash", "inkling2"):
        cfg["reasoning_budget_tokens"] = 4096
    if probe.pack.has_vision:
        cfg["vision"] = "dynamic"
        cfg["media_cache"] = True
    if _flag_supported_for_arch("spec", probe) and probe.gpu_plan.get("spec"):
        cfg["spec"] = int(probe.gpu_plan["spec"])
    if topo in ("peer", "split") and len(probe.hardware.gpus) >= 2 and prof.heterogeneous_gpus:
        cfg["gpu_share"] = _vram_share_ratio(probe, prof.peer_gpus if topo == "peer" else prof.split_gpus)
    if topo == "peer" and prof.ram_tier in ("tight", "mid") and _flag_supported_for_arch("peer-exclusive", probe):
        cfg["peer_exclusive"] = True
    if topo == "peer" and (prof.heterogeneous_gpus or slow_pcie_peer) and _flag_supported_for_arch("no-prompt-split", probe):
        cfg["no_prompt_split"] = True
    if not probe.hardware.unified_memory and _flag_supported_for_arch("ple-io", probe) and probe.pack.has_ple:
        cfg["ple_io"] = "direct" if prefer_direct(probe, cfg) else "ram"
        if cfg["ple_io"] == "direct" and _flag_supported_for_arch("ple-row-cache", probe) and probe.hardware.ram_available_mib > 16384:
            cfg["ple_row_cache"] = 24000000 if probe.hardware.ram_available_mib >= 24576 else 8000000
    if reserve := _pack_reserve(probe):
        cfg["ram_reserve_mib"] = reserve
    elif prof.ram_tier == "tight" and probe.hardware.os_name in ("Windows", "WSL2") and _flag_supported_for_arch("ram-reserve-mib", probe):
        cfg["ram_reserve_mib"] = 4096
    if _flag_supported_for_arch("vram-reserve-mib", probe):
        if prof.vram_tier in ("tight", "mid"):
            cfg["vram_reserve_mib"] = 512 if probe.hardware.os_name in ("Windows", "WSL2") else 256
        else:
            cfg["vram_reserve_mib"] = 500
    cfg.update(pins)
    if fit_cache is not None:
        if "kv" not in pins:
            cfg = prefer_resident_kv(cfg, probe, kv_levels, fit_cache)
        verdict = fit_cache.check(cfg)
        if not verdict.ok:
            why = verdict.why or "fit pruner rejected config"
            fitted = False
            alternatives = () if "kv" in pins else (*PREFERRED_KV, "fp8", "k8v4")
            for alt_kv in alternatives:
                if alt_kv not in kv_levels or alt_kv == cfg["kv"]:
                    continue
                cand = dict(cfg)
                cand["kv"] = alt_kv
                if fit_cache.check(cand).ok:
                    cfg = cand
                    fitted = True
                    break
            if not fitted and "max_context" not in pins:
                ctx_try = int(cfg["max_context"])
                while ctx_try > use_case.ctx_floor:
                    ctx_try = max(use_case.ctx_floor, ((ctx_try // 2) // 1024) * 1024)
                    cand = dict(cfg)
                    cand["max_context"] = ctx_try
                    if fit_cache.check(cand).ok:
                        cfg = cand
                        fitted = True
                        break
                    if ctx_try == use_case.ctx_floor:
                        break
            if not fitted:
                raise RuntimeError(f"no fitting config found: {why}")
    return cfg


def shared_budget(hw, mem, cfg):
    """Linux GB10 host.available is sampled before device allocations."""
    validate_reserves(cfg)
    cards = mem.get("cards") or []
    if not hw.unified_memory or hw.os_name != "Linux" or len(cards) != 1:
        return None
    card = cards[0]
    host = mem.get("host") or {}
    gpu, cpu, available = card.get("used"), host.get("total"), host.get("available")
    gpu_reserve = card.get("reserve")
    if gpu_reserve is None and cfg.get("vram_reserve_mib") is not None:
        gpu_reserve = int(cfg["vram_reserve_mib"]) * 1024**2
    if any(type(v) is not int or v < 0 for v in (gpu, cpu, available, gpu_reserve)):
        return None
    limits = [available]
    for bound in (hw.ram_available_mib * 1024**2, hw.ram_total_mib * 1024**2, card.get("total")):
        if type(bound) is int and bound > 0:
            limits.append(bound)
    reserve = gpu_reserve + int(cfg.get("ram_reserve_mib", 2048)) * 1024**2
    return dict(used=gpu + cpu, available=min(limits), reserve=reserve,
                remaining=min(limits) - gpu - cpu - reserve)


def memory_context(probe, anchor, factors, pins, cap, fit):
    """Estimate the largest single-session window without disk-backed weights."""
    if fit is None:
        return {"reason": "Enable fit checks to estimate capacity."}
    if pins.get("ple_io") == "direct":
        return {"reason": "Direct table reads use disk. Remove the ple_io pin to check RAM capacity."}
    choices = {f.name: f.levels for f in factors}
    def options(name, default):
        if name in pins:
            return [pins[name]]
        preferred = anchor.get(name, default)
        return sorted(choices.get(name, [preferred]), key=lambda value: value != preferred)

    ceiling = resolve_model_max_context(probe, cap)
    if "max_context" in pins:
        ceiling = min(ceiling, int(pins["max_context"]))
    best = {}
    reason = probe.gpu_plan.get("memory_reason") or "Basalt could not confirm a window within available GPU and system memory."
    for mode in options("gpu_topology", "single"):
        plan = mode_plan(probe, mode)
        limits = get_largest_context(plan)
        default_kv = (plan.get("memory") or {}).get("kv") or (plan.get("kv") or {}).get("default")
        for kv in options("kv", default_kv):
            top = min(ceiling, int((limits.get(kv) or {}).get("starts") or 0))
            if top <= best.get("tokens", 0) or ("max_context" in pins and top != int(pins["max_context"])):
                continue
            cfg = dict(anchor, **pins)
            cfg.update(gpu_topology=mode, kv=kv)
            if probe.pack.has_ple:
                cfg["ple_io"] = "ram"
            if probe.hardware.unified_memory and (automatic := _pack_reserve(probe)):
                cfg.setdefault("ram_reserve_mib", automatic)
            reserve = int(cfg.get("ram_reserve_mib", _pack_reserve(probe) or 2048)) * 1024**2
            # Test the model/cap boundary first, then search in 1,024-token steps.
            low, high, target = best.get("tokens", 0) // 1024, (top - 1) // 1024, top
            while target > best.get("tokens", 0):
                verdict = fit.check(dict(cfg, max_context=target))
                mem = verdict.memory or {}
                host = mem.get("host") or {}
                needed, available = host.get("total"), host.get("available")
                if verdict.verdict in ("unknown", "error"):
                    break
                if verdict.ok and (mem.get("context") != target or mem.get("kv") != kv
                                   or type(needed) is not int or type(available) is not int
                                   or needed < 0 or available <= 0):
                    break
                if probe.hardware.ram_available_mib and available:
                    available = min(available, probe.hardware.ram_available_mib * 1024**2)
                shared = mem.get("shared")
                if probe.hardware.unified_memory and probe.hardware.os_name == "Linux" and not shared and verdict.ok:
                    break
                if (verdict.ok and verdict.verdict in ("fits", "ram") and needed + reserve <= available
                        and (not probe.pack.has_ple or host.get("ple_mode") == "ram")
                        and host.get("ple_mode") != "direct" and not mem.get("spill_bytes")
                        and not mem.get("spill") and not host.get("spill_bytes")):
                    best = dict(tokens=target, kv=kv, gpu_topology=mode, host_mib=math.ceil(needed / 1024**2),
                                reserve_mib=reserve // 1024**2, ple_io=cfg.get("ple_io"))
                    low = target // 1024
                else:
                    high = min(high, (target - 1) // 1024)
                if low >= high or "max_context" in pins:
                    break
                target = ((low + high + 1) // 2) * 1024
            if best.get("tokens") == ceiling:
                return best
    return best or {"reason": reason}


class FitCache:
    """Memoized --gpu-plan fit pruner keyed by exact emitted footprint flags."""

    def __init__(self, engine_bin: str, model_path: str, probe: ProbeResult) -> None:
        self.engine_bin = engine_bin
        self.model_path = model_path
        self.probe = probe
        self._cache: dict[str, FitVerdict] = {}

    @staticmethod
    def footprint_flags_for(cfg: dict[str, Any], probe: ProbeResult, *, gpu_override: str | None = None) -> list[str]:
        all_flags = config_to_engine_flags(cfg, probe)
        footprint_value_flags = {
            "--gpu", "--gpu-mode", "--gpu-share", "--kv", "--max-context", "--kv-resident",
            "--spec", "--drafter", "--suffix-draft", "--draft-experts", "--ple-io", "--ple-row-cache", "--max-running", "--kv-pool",
            "--vram-reserve-mib", "--peer-reserve-mib", "--resident-budget-gib", "--ram-reserve-mib",
        }
        footprint_switches = {"--peer-exclusive"}
        out: list[str] = []
        i = 0
        while i < len(all_flags):
            f = all_flags[i]
            if f == "--gpu" and gpu_override is not None and i + 1 < len(all_flags):
                out.extend([f, gpu_override])
                i += 2
            elif f in footprint_switches:
                out.append(f)
                i += 1
            elif f in footprint_value_flags and i + 1 < len(all_flags):
                out.extend([f, all_flags[i + 1]])
                i += 2
            else:
                i += 1
        return out

    def cache_key(self, cfg: dict[str, Any]) -> str:
        topo = str(cfg.get("gpu_topology", "single"))
        flags = self.footprint_flags_for(cfg, self.probe)
        pool_cards = [c.strip() for c in self.probe.profile.split_gpus.split(",") if c.strip()] if topo == "pool" else []
        return hashlib.sha1(json.dumps({"topo": topo, "flags": flags, "pool_cards": pool_cards}).encode("utf-8")).hexdigest()[:16]

    def _run_plan(self, flags: list[str]) -> FitVerdict:
        cmd = [self.engine_bin, "--model", self.model_path, "--serve", *flags, "--gpu-plan"]
        try:
            p = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
        except (OSError, subprocess.TimeoutExpired) as exc:
            return FitVerdict(ok=False, verdict="error", why=str(exc))
        text = p.stdout.strip() or p.stderr.strip()
        plan: dict[str, Any] = {}
        for line in reversed(text.splitlines()):
            line = line.strip()
            if line.startswith("{") and line.endswith("}"):
                try:
                    plan = json.loads(line)
                    break
                except json.JSONDecodeError:
                    pass
        if p.returncode != 0:
            why = str(plan.get("error") or (text.splitlines()[-1] if text else f"exit {p.returncode}"))
            return FitVerdict(ok=False, verdict="no", why=why)
        if plan.get("error"):
            return FitVerdict(ok=False, verdict="no", why=str(plan["error"]))
        mem = plan.get("memory")
        if not isinstance(mem, dict):
            return FitVerdict(ok=True, verdict="unknown", why=str(plan.get("memory_reason") or "No memory estimate returned."))
        verdict_str = str(mem.get("verdict", "fits"))
        why = str(mem.get("why", ""))
        cards = mem.get("cards") or []
        free_min = min((int(c.get("free", 0) or 0) - int(c.get("used", 0) or 0) for c in cards), default=0) // (1024 * 1024)
        # Peer slots can duplicate main-card experts. Use the plan's host complement.
        total = (mem.get("experts") or {}).get("total")
        host = (mem.get("host") or {}).get("experts")
        share = None
        if type(total) is int and total > 0 and type(host) is int and 0 <= host <= total:
            share = round((total - host) / total, 4)
        placement = dict(total_experts=total, host_experts=host, cards=[
            dict(device=c.get("device"), visible=c.get("visible"), role=c.get("role"),
                 used_bytes=c.get("used"), kv_bytes=(c.get("kv") or {}).get("bytes"),
                 expert_slots=(c.get("experts") or {}).get("count"),
                 full_context_slots=(c.get("experts") or {}).get("full")) for c in cards])
        host_mib = int((mem.get("host") or {}).get("total", 0) or 0) // (1024 * 1024)
        return FitVerdict(
            ok=(verdict_str != "no"),
            memory=mem,
            verdict=verdict_str,
            why=why,
            free_vram_min_mib=free_min,
            experts_on_gpu_share=share,
            placements=(placement,),
            host_ram_mib=host_mib,
        )

    def check(self, cfg: dict[str, Any]) -> FitVerdict:
        key = self.cache_key(cfg)
        if key in self._cache:
            return self._cache[key]

        topo = str(cfg.get("gpu_topology", "single"))
        cards = [c.strip() for c in self.probe.profile.split_gpus.split(",") if c.strip()] if topo == "pool" else []
        if topo == "pool" and len(cards) >= 2:
            verdicts: list[FitVerdict] = []
            for card in cards:
                flags = self.footprint_flags_for(cfg, self.probe, gpu_override=card)
                v = self._run_plan(flags)
                if not v.ok:
                    self._cache[key] = v
                    return v
                verdicts.append(v)
            v = FitVerdict(
                ok=True,
                verdict="fits" if all(x.verdict == "fits" for x in verdicts) else "unknown",
                why="",
                free_vram_min_mib=min(x.free_vram_min_mib for x in verdicts),
                placements=tuple(plan for x in verdicts for plan in x.placements),
                host_ram_mib=max(x.host_ram_mib for x in verdicts),
            )
            self._cache[key] = v
            return v

        v = self._run_plan(self.footprint_flags_for(cfg, self.probe))
        budget = shared_budget(self.probe.hardware, v.memory or {}, cfg)
        if budget:
            v.memory = dict(v.memory, shared=budget)
            v.free_vram_min_mib = budget["remaining"] // 1024**2
            if v.ok and budget["remaining"] < 0:
                v.ok, v.verdict = False, "no"
                v.why = f"Unified memory is {-v.free_vram_min_mib} MiB short after CPU and GPU reserves."
        elif v.ok and self.probe.hardware.unified_memory and self.probe.hardware.os_name == "Linux":
            v.ok, v.verdict = False, "unknown"
            v.why = "Basalt did not provide enough data to verify combined CPU and GPU memory."
        self._cache[key] = v
        return v
