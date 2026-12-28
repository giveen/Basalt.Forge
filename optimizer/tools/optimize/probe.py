"""Hardware, model pack, flag, and GPU-plan probing for basalt-optimize."""
from __future__ import annotations

import json
import os
import platform
import re
import struct
import subprocess
import sys
import tomllib
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

from tools.model_file import ModelFile


@dataclass
class GpuInfo:
    index: int
    name: str
    arch: str
    vram_mib: int
    pcie: str = ""
    h2d_gbps: float = 0.0
    power_limit_w: float = 0.0
    free_vram_mib: int = 0
    smi_index: int = -1


@dataclass
class HardwareInfo:
    cpu_name: str = ""
    cpu_cores: int = 0
    ram_total_mib: int = 0
    ram_available_mib: int = 0
    ram_gbps: float = 0.0
    driver: str = ""
    cuda: str = ""
    os_name: str = "Linux"
    unified_memory: bool = False
    gpus: list[GpuInfo] = field(default_factory=list)
    engine_version: str = ""
    python_error: str = ""


@dataclass
class HardwareProfile:
    main_gpu: int = 0
    peer_gpus: str = "0"
    split_gpus: str = "0"
    vram_tier: str = "high"
    total_vram_gib: float = 0.0
    ram_tier: str = "high"
    heterogeneous_gpus: bool = False
    vram_reserve_floor_mib: int = 128


@dataclass
class PackInfo:
    path: str
    arch: str = ""
    model: str = ""
    quant: str = ""
    block_count: int = 0
    expert_count: int = 0
    context_length: int = 0
    context_source: str = ""
    total_bytes: int = 0
    has_ple: bool = False
    has_vision: bool = False
    has_drafter: bool = False
    drafter_label: str = ""
    has_mtp: bool = False
    has_dflash2: bool = False
    has_dmtp: bool = False
    has_dspark: bool = False
    expert_types: list[int] = field(default_factory=list)
    base: str = ""
    name: str = ""
    tune: str = ""
    declared_quant: str = ""


@dataclass
class ProbeResult:
    hardware: HardwareInfo
    pack: PackInfo
    supported_flags: list[str]
    flag_specs: dict[str, dict[str, Any]]
    gpu_plan: dict[str, Any]
    valid_modes: list[str]
    pool_eligible: bool
    mode_plans: dict[str, dict[str, Any]] = field(default_factory=dict)
    profile: HardwareProfile = field(default_factory=HardwareProfile)

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> ProbeResult:
        hw_d = d["hardware"]
        gpus = [GpuInfo(**g) for g in hw_d.get("gpus", [])]
        hw = HardwareInfo(**{k: v for k, v in hw_d.items() if k != "gpus"}, gpus=gpus)
        pack = PackInfo(**d["pack"])
        prof_d = d.get("profile")
        prof = HardwareProfile(**prof_d) if isinstance(prof_d, dict) else classify_hardware(hw)
        return cls(
            hardware=hw,
            pack=pack,
            supported_flags=list(d.get("supported_flags", [])),
            flag_specs=dict(d.get("flag_specs", {})),
            gpu_plan=dict(d.get("gpu_plan", {})),
            valid_modes=list(d.get("valid_modes", [])),
            pool_eligible=bool(d.get("pool_eligible", False)),
            mode_plans=dict(d.get("mode_plans", {})),
            profile=prof,
        )


def get_largest_context(gpu_plan: dict[str, Any]) -> dict[str, dict[str, int]]:
    """Return largest_context from memory.largest_context (preferred) or top-level fallback."""
    mem = gpu_plan.get("memory") or {}
    if isinstance(mem, dict) and isinstance(mem.get("largest_context"), dict):
        return mem["largest_context"]
    top = gpu_plan.get("largest_context")
    return top if isinstance(top, dict) else {}


def mode_plan(probe: ProbeResult, topology: str) -> dict[str, Any]:
    """Missing multi-card estimates are unknown, never a single-card estimate."""
    return probe.mode_plans.get(topology) or (probe.gpu_plan if topology == "single" else {})


def context_limits(probe: ProbeResult, cfg: dict[str, Any]) -> dict[str, int]:
    plan = mode_plan(probe, str(cfg.get("gpu_topology", "single")))
    kv = cfg.get("kv") or (plan.get("memory") or {}).get("kv")
    return get_largest_context(plan).get(kv) or {}


def _detect_os_name() -> str:
    sys_name = platform.system()
    if sys_name == "Windows":
        return "Windows"
    if sys_name == "Linux":
        try:
            ver = Path("/proc/version").read_text(encoding="utf-8", errors="replace").lower()
            if "microsoft" in ver or "wsl" in ver:
                return "WSL2"
        except OSError:
            pass
    return "Linux"


def classify_hardware(hw: HardwareInfo, *, ordered_peers: bool = False) -> HardwareProfile:
    gpus = hw.gpus
    if not gpus:
        ram_gib = hw.ram_total_mib / 1024.0
        ram_tier = "tight" if ram_gib <= 40 else ("mid" if ram_gib <= 80 else ("high" if ram_gib <= 160 else "massive"))
        return HardwareProfile(
            ram_tier=ram_tier,
            vram_reserve_floor_mib=256 if hw.os_name in ("Windows", "WSL2") else 128,
        )

    bw_gpus = [g for g in gpus if g.arch.startswith("12.")]
    if not bw_gpus:
        bw_gpus = list(gpus)
    # Measured transfer rates fluctuate between probes. Use the device index
    # to break VRAM ties consistently across goals, previews and resumed runs.
    def placement_order(g: GpuInfo) -> tuple[int, int]:
        return -g.vram_mib, g.index

    main = gpus[0] if ordered_peers else min(bw_gpus, key=placement_order)
    others_all = gpus[1:] if ordered_peers else sorted((g for g in gpus if g.index != main.index), key=placement_order)
    others_bw = [g for g in others_all if g in bw_gpus]
    peer_gpus = ",".join(str(g.index) for g in [main, *others_all])
    split_gpus = ",".join(str(g.index) for g in [main, *others_bw])

    main_gib = main.vram_mib / 1024.0
    vram_tier = "tight" if main_gib <= 12.5 else ("mid" if main_gib <= 18.5 else ("high" if main_gib <= 36.0 else "workstation"))
    total_vram_gib = round(sum(g.vram_mib for g in gpus) / 1024.0, 1)

    ram_gib = hw.ram_total_mib / 1024.0
    ram_tier = "tight" if ram_gib <= 40 else ("mid" if ram_gib <= 80 else ("high" if ram_gib <= 160 else "massive"))

    het = False
    if len(gpus) >= 2:
        v0 = gpus[0].vram_mib
        n0 = gpus[0].name.lower()
        het = any(abs(g.vram_mib - v0) > 1024 or g.name.lower() != n0 for g in gpus[1:])

    return HardwareProfile(
        main_gpu=main.index,
        peer_gpus=peer_gpus,
        split_gpus=split_gpus,
        vram_tier=vram_tier,
        total_vram_gib=total_vram_gib,
        ram_tier=ram_tier,
        heterogeneous_gpus=het,
        vram_reserve_floor_mib=256 if hw.os_name in ("Windows", "WSL2") else 128,
    )


def _run_cmd(cmd: list[str], timeout: int = 60) -> tuple[int, str, str]:
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return 124, "", f"timed out after {timeout}s"
    except OSError as exc:
        return 127, "", str(exc)
    return p.returncode, p.stdout, p.stderr


def _norm_gpu_name(name: str) -> str:
    value = re.sub(r"\s+", " ", name.strip().lower())
    for prefix in ("nvidia ", "geforce "):
        if value.startswith(prefix):
            value = value[len(prefix):]
    return value.strip()


def _parse_hardware_output(text: str, hw: HardwareInfo) -> None:
    used: set[int] = set()
    for line in text.splitlines():
        s = line.strip()
        if s.startswith("CPU "):
            rest = s[4:].strip()
            m = re.match(r"^(.*?),\s*(\d+)\s+cores?$", rest)
            if m:
                hw.cpu_name = m.group(1).strip()
                hw.cpu_cores = int(m.group(2))
            else:
                hw.cpu_name = rest
        elif s.startswith("RAM "):
            m = re.search(r"([\d.]+)\s*GB/s", s)
            if m:
                hw.ram_gbps = float(m.group(1))
        elif s.startswith("GPU "):
            m_where = re.search(r"\s(PCIe\s+[0-9.]+\s+x\d+|integrated)\s+host-to-device", s)
            name = s[4:m_where.start()].strip() if m_where else ""
            m_pcie = re.search(r"PCIe\s+([0-9.]+\s+x\d+)", s)
            m_h2d = re.search(r"host-to-device\s+([\d.]+)\s*GB/s", s)
            target = None
            norm = _norm_gpu_name(name)
            if norm:
                for i, gpu in enumerate(hw.gpus):
                    if i not in used and _norm_gpu_name(gpu.name) == norm:
                        target = gpu
                        used.add(i)
                        break
                if target is None:
                    for i, gpu in enumerate(hw.gpus):
                        if i in used:
                            continue
                        gname = _norm_gpu_name(gpu.name)
                        if gname and (norm in gname or gname in norm):
                            target = gpu
                            used.add(i)
                            break
            if target is not None:
                if m_pcie:
                    target.pcie = m_pcie.group(1)
                if m_h2d:
                    target.h2d_gbps = float(m_h2d.group(1))


def _names_compatible(a: str, b: str) -> bool:
    na, nb = _norm_gpu_name(a), _norm_gpu_name(b)
    if not na or not nb:
        return True
    return na == nb or na in nb or nb in na


def _visible_smi_map() -> dict[int, int] | None:
    env = os.environ.get("CUDA_VISIBLE_DEVICES")
    if env is None:
        return None
    tokens = [t.strip() for t in env.split(",") if t.strip()]
    if not tokens:
        return {}
    if all(t.isdigit() for t in tokens):
        return {int(t): pos for pos, t in enumerate(tokens)}
    return None


def _find_gpu_for_smi(hw: HardwareInfo, idx: int, smi_name: str = "") -> GpuInfo | None:
    for gpu in hw.gpus:
        if gpu.smi_index == idx:
            return gpu
    if any(gpu.smi_index >= 0 for gpu in hw.gpus):
        return None
    vis_map = _visible_smi_map()
    if vis_map is not None:
        if idx not in vis_map:
            return None
        pos = vis_map[idx]
        if pos < 0 or pos >= len(hw.gpus):
            return None
        gpu = hw.gpus[pos]
        return gpu if _names_compatible(gpu.name, smi_name) else None
    for gpu in hw.gpus:
        if gpu.index == idx and _names_compatible(gpu.name, smi_name):
            return gpu
    return None


def parse_nvidia_smi_csv(text: str, hw: HardwareInfo) -> None:
    """Enrich HardwareInfo from nvidia-smi CSV output (works on Windows and Linux)."""
    was_empty = not hw.gpus
    for line in text.splitlines():
        parts = [p.strip() for p in line.split(",")]
        if len(parts) < 8:
            continue
        try:
            idx = int(parts[0])
        except ValueError:
            continue
        name = parts[1]
        def _f(s: str) -> float:
            try:
                return float(s)
            except ValueError:
                return 0.0
        total_mib = int(_f(parts[2]))
        free_mib = int(_f(parts[3]))
        gen = parts[4]
        width = parts[5]
        power_w = _f(parts[6])
        drv = parts[7]
        if drv and not hw.driver:
            hw.driver = drv
        if was_empty:
            vis_map = _visible_smi_map()
            if vis_map is not None:
                if idx not in vis_map:
                    continue
                visible_idx = vis_map[idx]
            else:
                visible_idx = idx
            gpu = GpuInfo(index=visible_idx, name=name, arch="", vram_mib=total_mib, smi_index=idx)
            hw.gpus.append(gpu)
        else:
            gpu = _find_gpu_for_smi(hw, idx, name)
            if gpu is None:
                continue
        if name and not gpu.name:
            gpu.name = name
        if total_mib > 0 and gpu.vram_mib <= 0:
            gpu.vram_mib = total_mib
        if free_mib > 0:
            gpu.free_vram_mib = free_mib
        if power_w > 0:
            gpu.power_limit_w = power_w
        if gen.isdigit() and width.isdigit() and not gpu.pcie:
            gpu.pcie = f"{gen}.0 x{width}"
    if was_empty and hw.gpus:
        hw.gpus.sort(key=lambda g: g.index)


def _cgroup_memory_limits(cgroup_file: Path = Path("/proc/self/cgroup"),
                          root: Path = Path("/sys/fs/cgroup")) -> tuple[int, int] | None:
    """Return the tightest cgroup v2 limit and remaining memory in bytes."""
    try:
        lines = cgroup_file.read_text().splitlines()
        relative = next(line.split(":", 2)[2] for line in lines if line.startswith("0::"))
        directory = (root / relative.lstrip("/")).resolve()
        root = root.resolve()
        if not directory.is_relative_to(root):
            return None
        limits = []
        while directory.is_relative_to(root):
            try:
                raw = (directory / "memory.max").read_text().strip()
                if raw != "max":
                    limit = int(raw)
                    used = int((directory / "memory.current").read_text().strip())
                    limits.append((limit, max(0, limit - used)))
            except (OSError, ValueError):
                pass
            if directory == root:
                break
            directory = directory.parent
        if limits:
            return min(limit for limit, _ in limits), min(free for _, free in limits)
    except (OSError, StopIteration, ValueError):
        pass
    return None


def _shared_memory(hw: HardwareInfo) -> None:
    # CPU architecture alone cannot distinguish GB10 from an ARM host with a PCIe GPU.
    hw.unified_memory = len(hw.gpus) == 1 and (
        hw.gpus[0].arch == "12.1" or any(token in hw.gpus[0].name.lower()
                                        for token in ("gb10", "dgx spark", "rtx spark", "n1x")))
    if hw.unified_memory and hw.os_name == "Linux" and hw.ram_total_mib:
        card = hw.gpus[0]
        card.vram_mib = hw.ram_total_mib
        card.free_vram_mib = min(hw.ram_available_mib, hw.ram_total_mib)


def _probe_hardware(engine_bin: str, bench_bin: str, device_bin: str) -> HardwareInfo:
    hw = HardwareInfo()
    rc, version, _ = _run_cmd([engine_bin, "--version"], timeout=5)
    if rc == 0:
        hw.engine_version = version.strip().lstrip("v")
    rc, out, _ = _run_cmd([engine_bin, "doctor", "--json", "--python", sys.executable], timeout=30)
    if out.strip():
        try:
            doc = json.loads(out)
            for check in doc.get("checks") or []:
                if check.get("id") == "python" and check.get("status") == "fail":
                    hw.python_error = check.get("message") or "Basalt rejected this Python environment."
            drv = doc.get("driver") or {}
            hw.driver = str(drv.get("name", ""))
            hw.cuda = str(drv.get("cuda", ""))
            ram = doc.get("ram") or {}
            hw.ram_total_mib = int(ram.get("total_mib") or 0)
            hw.ram_available_mib = int(ram.get("available_mib") or 0)
            for vis_idx, g in enumerate(doc.get("gpus") or []):
                smi = g.get("index")
                smi_idx = int(smi) if isinstance(smi, int) and not isinstance(smi, bool) else vis_idx
                hw.gpus.append(
                    GpuInfo(
                        index=vis_idx,
                        name=str(g.get("name") or ""),
                        arch=str(g.get("arch") or ""),
                        vram_mib=int(g.get("vram_mib") or 0),
                        smi_index=smi_idx,
                    )
                )
        except json.JSONDecodeError:
            pass

    if not hw.gpus and device_bin:
        rc_d, out_d, _ = _run_cmd([device_bin, "--list-devices"], timeout=15)
        if rc_d == 0:
            cur: GpuInfo | None = None
            for line in out_d.splitlines():
                m = re.match(r"device\s+(\d+):\s*(.+)", line.strip())
                if m:
                    cur = GpuInfo(index=int(m.group(1)), name=m.group(2).strip(), arch="", vram_mib=0)
                    hw.gpus.append(cur)
                elif cur is not None:
                    m_cap = re.search(r"compute capability\s+([0-9.]+),\s*([\d.]+)\s*GiB", line)
                    if m_cap:
                        cur.arch = m_cap.group(1)
                        cur.vram_mib = int(float(m_cap.group(2)) * 1024)

    if bench_bin:
        rc_b, out_b, _ = _run_cmd([bench_bin, "--hardware"], timeout=30)
        if rc_b == 0:
            _parse_hardware_output(out_b, hw)

    try:
        rc_s, out_s, _ = _run_cmd(
            [
                "nvidia-smi",
                "--query-gpu=index,name,memory.total,memory.free,pcie.link.gen.max,pcie.link.width.max,power.limit,driver_version",
                "--format=csv,noheader,nounits",
            ],
            timeout=10,
        )
        if rc_s == 0 and out_s.strip():
            parse_nvidia_smi_csv(out_s, hw)
    except (FileNotFoundError, subprocess.TimeoutExpired, OSError):
        pass

    try:
        import psutil  # type: ignore[import-untyped]
        vm = psutil.virtual_memory()
        if hw.ram_total_mib <= 0:
            hw.ram_total_mib = int(vm.total // (1024 * 1024))
        if hw.ram_available_mib <= 0:
            hw.ram_available_mib = int(vm.available // (1024 * 1024))
        if hw.cpu_cores <= 0:
            hw.cpu_cores = int(psutil.cpu_count(logical=False) or psutil.cpu_count() or 1)
    except (ImportError, OSError, AttributeError):
        pass

    if sys.platform.startswith("linux"):
        cgroup = _cgroup_memory_limits()
        if cgroup:
            total_mib = max(1, cgroup[0] // (1024 * 1024))
            free_mib = max(1, cgroup[1] // (1024 * 1024))
            hw.ram_total_mib = min(hw.ram_total_mib, total_mib) if hw.ram_total_mib else total_mib
            hw.ram_available_mib = min(hw.ram_available_mib, free_mib) if hw.ram_available_mib else free_mib

    if hw.cpu_cores <= 0:
        hw.cpu_cores = os.cpu_count() or 1
    if not hw.cpu_name:
        hw.cpu_name = platform.processor() or platform.machine() or "CPU"
    hw.os_name = _detect_os_name()
    _shared_memory(hw)
    return hw


def probe_system_summary(probe: ProbeResult) -> str:
    hw = probe.hardware
    prof = probe.profile
    lines = [
        f"System: {hw.os_name} | CPU: {hw.cpu_name} ({hw.cpu_cores} cores) | "
        f"RAM: {hw.ram_total_mib // 1024} GiB total, {hw.ram_available_mib // 1024} GiB free ({hw.ram_gbps:.1f} GB/s, tier={prof.ram_tier})",
    ]
    for g in hw.gpus:
        tag = " [main]" if g.index == prof.main_gpu else ""
        if hw.unified_memory:
            tag += " [unified memory]"
        pwr = f", {g.power_limit_w:.0f}W" if g.power_limit_w > 0 else ""
        pcie = f", PCIe {g.pcie}" if g.pcie else ""
        h2d = f", H2D {g.h2d_gbps:.1f} GB/s" if g.h2d_gbps > 0 else ""
        lines.append(f"  GPU {g.index}{tag}: {g.name} ({g.vram_mib / 1024:.1f} GiB{pcie}{h2d}{pwr})")
    return "\n".join(lines)


def _load_flag_specs(repo_root: Path) -> dict[str, dict[str, Any]]:
    flags_path = repo_root / "data" / "flags.toml"
    if not flags_path.is_file():
        return {}
    data = tomllib.loads(flags_path.read_text(encoding="utf-8"))
    engine = data.get("engine") or {}
    specs: dict[str, dict[str, Any]] = {}
    for name, entry in engine.items():
        if isinstance(entry, dict) and "flag" in entry and isinstance(entry["flag"], dict):
            specs[name] = dict(entry["flag"])
    return specs


_EXPERT_TYPE_NAMES: dict[int, str] = {
    2: "Q4_0",
    8: "Q8_0",
    12: "Q4_K",
    13: "Q5_K",
    14: "Q6_K",
    16: "IQ2_XXS",
    17: "IQ2_XS",
    18: "IQ3_XXS",
    19: "IQ1_S",
    20: "IQ4_NL",
    21: "IQ3_S",
    22: "IQ2_S",
    23: "IQ4_XS",
    29: "IQ1_M",
    39: "MXFP4",
    40: "NVFP4",
    46: "MXFP8",
}


def _iter_expert_layout(mf: ModelFile) -> Iterator[tuple[int, int, int, int]]:
    if "experts.layout" not in set(mf.names()):
        return
    layout = mf.read("experts.layout").decode("utf-8", errors="replace")
    for line in layout.splitlines():
        s = line.strip()
        if not s or s.startswith("#"):
            continue
        parts = s.split()
        if parts[0] == "e" and len(parts) >= 7:
            try:
                gu, down, up = int(parts[3]), int(parts[4]), int(parts[5])
                nb = int(parts[6])
            except ValueError:
                continue
        elif len(parts) >= 5:
            try:
                gu, down = int(parts[1]), int(parts[2])
                nb = int(parts[4])
                up = int(parts[5]) if len(parts) >= 6 else gu
            except ValueError:
                continue
        else:
            continue
        yield gu, down, up, nb


def _expert_label(tid):
    # Basalt tools/convert/stq_pack.py encodes bits per 16 weights.
    if 192 <= tid <= 227:
        base, n = (192, 24) if tid <= 212 else (213, 16) if tid <= 216 else (217, 44)
        return f"STQ {(n + 2 * (tid - base)) / 16:g} bpw"
    return _EXPERT_TYPE_NAMES.get(tid, "")


def _drafter_label(meta, names):
    labels = [label for key, label in (("dspark", "DSpark"), ("dflash2", "DFlash2"),
                                      ("dmtp", "DMTP"), ("mtp", "MTP"))
              if any(n.split("/")[0] == key for n in names)]
    # Some converters store the draft tensors inside the main GGUF section.
    for key, label in (("assistant", "Gemma Assistant"), ("drafter", "Drafter"), ("dspark", "DSpark")):
        if isinstance(meta.get(key), dict) and meta[key] and label not in labels:
            labels.append(label)
    dfly = meta.get("dfly2")
    if isinstance(dfly, dict) or any(n.startswith("dfly") for n in names):
        labels.append("DFly2.1" if isinstance(dfly, dict) and dfly.get("logit_correction_rank") == 128
                      else "DFly2" if isinstance(dfly, dict) else "DFly")
    return " + ".join(labels)


def _detect_quant(
    mf: ModelFile,
    meta: dict[str, Any],
    model_path: Path,
    layout_entries: list[tuple[int, int, int, int]] | None = None,
) -> str:
    by_type: dict[str, int] = {}
    entries = layout_entries if layout_entries is not None else list(_iter_expert_layout(mf))
    for gu, down, up, nb in entries:
        for tid in (gu, down, up):
            tname = _expert_label(tid)
            if tname:
                by_type[tname] = by_type.get(tname, 0) + max(1, nb)
    if by_type:
        if len(by_type) > 1:
            for name in (str(meta.get("name", "")), model_path.stem):
                match = re.search(r"UD-([A-Z0-9_]+)", name, re.IGNORECASE)
                if match:
                    return match.group(1).upper()
            return " / ".join(sorted(by_type, reverse=True)) if len(by_type) <= 3 else "MIXED"
        return max(by_type.items(), key=lambda kv: kv[1])[0]

    tensors = meta.get("tensors") or {}
    if isinstance(tensors, dict):
        q_bytes: dict[str, int] = {}
        for t in tensors.values():
            if not isinstance(t, dict):
                continue
            tp = str(t.get("type", ""))
            if tp in ("", "F32", "F16", "BF16"):
                continue
            if tp == "NVFP4_PLANES":
                tp = "NVFP4"
            elif tp == "F8_E4M3":
                tp = "FP8"
            nb = int(t.get("bytes", 0) or 1)
            q_bytes[tp] = q_bytes.get(tp, 0) + nb
        if q_bytes:
            return max(q_bytes.items(), key=lambda kv: kv[1])[0]

    haystack = f"{meta.get('name', '')} {model_path.name}".upper()
    for tag in ("NVFP4", "MXFP8", "STQ", "Q8_0", "Q6_K", "Q5_K", "Q4_K_M", "Q4_0"):
        if tag in haystack:
            return tag
    return ""


def _kv_by_suffix(kv: dict[str, Any], arch: str, suffix: str) -> int:
    if arch:
        v = int(kv.get(f"{arch}.{suffix}", 0) or 0)
        if v > 0:
            return v
    tail = f".{suffix}"
    for k, val in kv.items():
        if k.endswith(tail):
            v = int(val or 0)
            if v > 0:
                return v
    return 0


def _lookup_models_json_max_context(repo_root: Path, model_name: str) -> int:
    mj = repo_root / "docs" / "models" / "models.json"
    if not mj.is_file() or not model_name:
        return 0
    slug = re.sub(r"[^a-z0-9]+", "", model_name.lower())
    try:
        doc = json.loads(mj.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return 0
    for entry in doc.get("models") or []:
        if not isinstance(entry, dict):
            continue
        eid = re.sub(r"[^a-z0-9]+", "", str(entry.get("id", "")).lower())
        ename = re.sub(r"[^a-z0-9]+", "", str(entry.get("name", "")).lower())
        if slug and (slug == eid or slug == ename):
            return int(entry.get("maxContext", 0) or 0)
    return 0


def _has_vision(names, kv):
    arch = kv.get("general.architecture", "")
    return (f"{arch}.vision.block_count" in kv
            or any(k in n for n in names for k in ("vision", "mmproj")))


def _pack_labels(meta, kv):
    def text(value):
        return value.strip() if isinstance(value, str) else ""

    return dict(base=text(kv.get("general.base_model.0.name")), declared_quant=text(meta.get("quant")),
                name=text(kv.get("general.name")) or text(meta.get("name")),
                tune=text(kv.get("general.finetune")))


def _engine_arch(arch: str) -> str:
    return "glm5next" if arch == "glm5-next" else arch


def scan_metadata(path: str) -> dict | None:
    """Inspect the section index and bounded metadata only, without probing a GPU."""
    try:
        mf = ModelFile(path)
        if mf.section("meta")[1] > (16 << 20):
            return None
        meta = json.loads(mf.read("meta"))
        kv = meta.get("gguf_kv")
        if not isinstance(kv, dict):
            return None
        names = set(mf.names())
        draft = _drafter_label(meta, names)
        quant = ""
        if "experts.layout" in names and mf.section("experts.layout")[1] <= 1 << 20:
            quant = _detect_quant(mf, meta, Path(path))
        return dict(has_vision=_has_vision(mf.names(), kv), arch=_engine_arch(str(kv.get("general.architecture") or "")),
                    **({"drafter_label": draft} if draft else {}),
                    **({"quant": quant} if quant else {}),
                    **_pack_labels(meta, kv))
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RuntimeError, struct.error, OverflowError):
        return None


def scan_vision(path: str) -> bool | None:
    return (scan_metadata(path) or {}).get("has_vision")


def _probe_pack(model_path: Path) -> PackInfo:
    mf = ModelFile(str(model_path))
    meta = json.loads(mf.read("meta").decode("utf-8"))
    kv = meta.get("gguf_kv") or {}
    info = PackInfo(path=str(model_path), **_pack_labels(meta, kv))
    arch = str(kv.get("general.architecture", ""))
    info.arch = _engine_arch(arch)
    info.block_count = _kv_by_suffix(kv, arch, "block_count")
    info.expert_count = _kv_by_suffix(kv, arch, "expert_count")
    info.context_length = _kv_by_suffix(kv, arch, "context_length")
    if info.context_length > 0:
        info.context_source = "pack"
    names = set(mf.names())
    info.has_ple = arch in ("qwen4exp", "deepseek41", "hy4flash") or any(k in n for n in names for k in ("ple", "ngram", "engram"))
    info.has_vision = _has_vision(names, kv)
    info.has_mtp = bool({"mtp/dense", "mtp/experts"} & names)
    info.has_dflash2 = "dflash2" in names
    info.has_dmtp = "dmtp" in names
    info.has_dspark = bool({"dspark", "dspark/gguf"} & names) or (
        isinstance(meta.get("dspark"), dict) and bool(meta["dspark"])
    )
    info.has_drafter = info.has_dspark or info.has_mtp or info.has_dflash2 or info.has_dmtp or any("draft" in n or "dfly" in n for n in names)
    info.drafter_label = _drafter_label(meta, names)
    info.has_drafter |= bool(info.drafter_label)
    layout_entries = list(_iter_expert_layout(mf))
    info.quant = _detect_quant(mf, meta, model_path, layout_entries=layout_entries)
    info.expert_types = sorted({tid for gu, down, up, _ in layout_entries for tid in (gu, down, up)})
    info.total_bytes = mf.total_bytes
    return info


def _run_gpu_plan(engine_bin: str, model_path: Path, extra_args: list[str]) -> dict[str, Any]:
    cmd = [engine_bin, "--model", str(model_path), "--serve", *extra_args, "--gpu-plan"]
    rc, out, err = _run_cmd(cmd, timeout=30)
    text = out.strip() or err.strip()
    for line in reversed(text.splitlines()):
        line = line.strip()
        if line.startswith("{") and line.endswith("}"):
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                pass
    return {"error": text or f"gpu-plan exited with {rc}", "inconclusive": True}


def _is_exl3_or_stq_type(tid: int) -> bool:
    if 192 <= tid <= 227:
        return True
    if 162 <= tid <= 176:
        k2 = tid - 160
        return k2 % 2 == 0 or k2 <= 7
    return False


def _qwen4exp_mode_errors(pack: PackInfo, plans: dict[str, dict[str, Any]]) -> dict[str, str]:
    if pack.arch != "qwen4exp":
        return {}
    errors: dict[str, str] = {}
    if any(tid == 46 for tid in pack.expert_types):
        errors["split"] = "MXFP8 experts do not support layer split"
    if any(_is_exl3_or_stq_type(tid) for tid in pack.expert_types):
        # v0.11.0 can plan Peer but refuses it at load. Newer planners
        # explicitly recommend Peer in the dry run for Split.
        reason = str(plans.get("split", {}).get("memory_reason") or "")
        if "EXL3/STQ" not in reason or "--gpu-mode peer" not in reason:
            errors["peer"] = "This Basalt build did not confirm EXL3/STQ peer support"
        errors["split"] = "EXL3/STQ experts do not support layer split"
    return errors


def _peer_plan(engine_bin: str, model: Path, profile: HardwareProfile, manual: bool) -> dict[str, Any]:
    def check(cards: str) -> dict[str, Any]:
        plan = _run_gpu_plan(engine_bin, model, ["--gpu", cards, "--gpu-mode", "peer"])
        if not plan or (not plan.get("error") and plan.get("mode", "peer") != "peer"):
            return {"error": "Basalt did not return a peer plan", "inconclusive": True}
        return plan

    # A pack can require more than two cards. Keep a working full plan even
    # when individual pairs would have too little memory.
    full = check(profile.peer_gpus)
    main, *others = profile.peer_gpus.split(",")
    if manual or len(others) < 2 or not full.get("error") or full.get("inconclusive"):
        return full

    pairs = {}
    rejected = {}
    for card in others:
        pair = check(f"{main},{card}")
        if pair.get("inconclusive"):
            return pair
        if pair.get("error"):
            rejected[card] = pair["error"]
        else:
            pairs[card] = pair
    if not pairs:
        return {**full, "rejected": rejected}

    selected = ",".join([main, *pairs])
    if len(pairs) == 1:
        plan = next(iter(pairs.values()))
    else:
        plan = full if selected == profile.peer_gpus else check(selected)
        if plan.get("inconclusive"):
            return plan
        if plan.get("error"):
            # A model may limit the number of peers. Use the first verified
            # pair in placement order and report the group refusal separately.
            card = next(iter(pairs))
            selected = f"{main},{card}"
            plan = {**pairs[card], "group_error": plan["error"]}
    profile.peer_gpus = selected
    return {**plan, "rejected": rejected}


def probe_system(
    model_path: str | Path,
    engine_bin: str,
    bench_bin: str,
    device_bin: str,
    repo_root: str | Path,
    *,
    gpu_device: int | None = None,
    peer_devices: list[int] | None = None,
) -> ProbeResult:
    model_p = Path(model_path).resolve()
    root_p = Path(repo_root).resolve()

    # Overlap metadata I/O with device discovery, keeping GPU work serialized
    # so two simultaneous CUDA contexts cannot distort the free VRAM readings.
    with ThreadPoolExecutor(max_workers=1) as executor:
        hardware = executor.submit(_probe_hardware, engine_bin, bench_bin, device_bin)
        rc_f, out_f, _ = _run_cmd([engine_bin, "--list-flags"], timeout=15)
        supported_flags = [ln.strip() for ln in out_f.splitlines() if ln.strip().startswith("--")] if rc_f == 0 else []
        flag_specs = _load_flag_specs(root_p)
        pack = _probe_pack(model_p)
        hw = hardware.result()
    if gpu_device is not None:
        # Retain the engine's visible index for both --gpu and the saved profile.
        # Masking CUDA devices here would renumber the selected GPU to zero.
        selected = [gpu for gpu in hw.gpus if gpu.index == gpu_device]
        if len(selected) != 1:
            raise ValueError(f"GPU {gpu_device} is unavailable. Rescan hardware and select a visible GPU.")
        hw.gpus = selected
    if peer_devices is not None:
        visible = {gpu.index: gpu for gpu in hw.gpus}
        if (len(peer_devices) < 2 or any(type(i) is not int or i not in visible for i in peer_devices)
                or len(set(peer_devices)) != len(peer_devices)):
            raise ValueError("Select a primary GPU and at least one different visible peer GPU.")
        hw.gpus = [visible[i] for i in peer_devices]
    if gpu_device is not None or peer_devices is not None:
        _shared_memory(hw)
    profile = classify_hardware(hw, ordered_peers=peer_devices is not None)

    primary_plan = _run_gpu_plan(engine_bin, model_p, ["--gpu", str(profile.main_gpu)])
    if primary_plan.get("model"):
        pack.model = str(primary_plan["model"])
    if primary_plan.get("arch") and not primary_plan.get("error"):
        pack.arch = _engine_arch(str(primary_plan["arch"]))
    if pack.arch == "glm5next":
        # GLM's cache is always f32. Report the storage without sending --kv.
        primary_plan["kv"] = {"default": "f32", "supported": ["f32"]}

    if pack.context_length <= 0:
        mj_ctx = _lookup_models_json_max_context(root_p, pack.model)
        if mj_ctx > 0:
            pack.context_length = mj_ctx
            pack.context_source = "models.json"
        else:
            largest = get_largest_context(primary_plan)
            gp_max = max((int(v.get("starts", 0) or 0) for v in largest.values()), default=0)
            if gp_max > 0:
                pack.context_length = gp_max
                pack.context_source = "gpu-plan"

    valid_modes: list[str] = []
    mode_plans: dict[str, dict[str, Any]] = {"single": primary_plan}
    pool_eligible = False

    if len(profile.peer_gpus.split(",")) >= 2:
        plan_peer = _peer_plan(engine_bin, model_p, profile, peer_devices is not None)
        mode_plans["peer"] = plan_peer
        if not plan_peer.get("error"):
            valid_modes.append("peer")

    split_cards = profile.split_gpus.split(",")
    if len(split_cards) >= 2:
        plan_split = _run_gpu_plan(engine_bin, model_p, ["--gpu", profile.split_gpus, "--gpu-mode", "split"])
        mode_plans["split"] = plan_split
        if not plan_split.get("error"):
            valid_modes.append("split")

        all_fit = True
        for cid in split_cards:
            p = primary_plan if cid == str(profile.main_gpu) else _run_gpu_plan(engine_bin, model_p, ["--gpu", cid])
            mem = p.get("memory") or {}
            if p.get("error") or mem.get("verdict") == "no":
                all_fit = False
                break
        pool_eligible = all_fit
        if pool_eligible:
            valid_modes.append("pool")

    for mode, why in _qwen4exp_mode_errors(pack, mode_plans).items():
        if mode in valid_modes:
            valid_modes.remove(mode)
        if mode in mode_plans and not mode_plans[mode].get("error"):
            mode_plans[mode]["error"] = why

    # The default host total can exclude the entire n-gram table. Ask Basalt
    # for the alternate layout too, since peer and primary expert counts change.
    if not hw.unified_memory and pack.has_ple and (not supported_flags or "--ple-io" in supported_flags):
        for mode, plan in mode_plans.items():
            host = (plan.get("memory") or {}).get("host") or {}
            current = host.get("ple_mode")
            if plan.get("error") or current not in ("direct", "ram"):
                continue
            alternate = "ram" if current == "direct" else "direct"
            args = ["--gpu", str(profile.main_gpu)]
            if mode != "single":
                cards = profile.peer_gpus if mode == "peer" else profile.split_gpus
                args = ["--gpu", cards, "--gpu-mode", mode]
            other = _run_gpu_plan(engine_bin, model_p, [*args, "--ple-io", alternate])
            other_host = (other.get("memory") or {}).get("host") or {}
            plan["ple_hosts"] = {current: host}
            if not other.get("error") and other_host.get("ple_mode") == alternate:
                plan["ple_hosts"][alternate] = other_host

    return ProbeResult(
        hardware=hw,
        pack=pack,
        supported_flags=supported_flags,
        flag_specs=flag_specs,
        gpu_plan=primary_plan,
        valid_modes=valid_modes,
        pool_eligible=pool_eligible,
        mode_plans=mode_plans,
        profile=profile,
    )
