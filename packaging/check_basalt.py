"""Check Forge profiles against Basalt data. Never import or execute upstream code."""
import json
import sys
from pathlib import Path

from jsonschema import Draft202012Validator

OPTIMIZER = Path(__file__).resolve().parents[1] / "optimizer"
sys.path.insert(0, str(OPTIMIZER))

from tools.optimize import factors, probe  # noqa: E402
from tools.optimize.baselines import BaselineSummary, load_community_runs  # noqa: E402


def check(root):
    specs = probe._load_flag_specs(root)
    required = {"gpu-mode", "gpu"} | {name.replace("_", "-") for name in factors.KNOWN_FACTORS
                                      if name != "gpu_topology"}
    if missing := required - specs.keys():
        raise ValueError(f"Missing engine flags: {sorted(missing)}")
    schema = json.loads((root / "docs/configuration/basalt_config.schema.json").read_text(encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema)
    recorded = json.loads((OPTIMIZER / "tests/fixtures/fake_engine_gemma4.json").read_text(encoding="utf-8"))
    hw = probe.HardwareInfo(ram_total_mib=98304, ram_available_mib=65536, cpu_cores=12,
                            gpus=[probe.GpuInfo(0, "Test", "12.0", 16384)])
    arches = set(specs["spec"]["models"])
    if "gemma4" not in arches:
        raise ValueError("Recorded Gemma fixture lost speculative decoding support")
    count = 0
    for arch in sorted(arches):
        # Supplement the recorded plan with synthetic RAM pressure on each architecture.
        kv = "f32" if arch == "glm5next" else "fp8" if arch in ("mistral5", "deepseek41", "ernie55") else "fp16"
        plan = dict(arch=arch, spec=4, kv=dict(default=kv, supported=[kv]),
                    memory=dict(verdict="ram", experts=dict(total=512)))
        if arch == "gemma4":
            plan = recorded["gpu_plan"]
        pack = probe.PackInfo("test.basalt", arch=arch, context_length=32768,
                              has_ple=arch in specs["ple-io"]["models"], has_drafter=True)
        machine = probe.ProbeResult(hw, pack, ["--" + f for f in specs], specs, plan, [], False,
                                    profile=probe.classify_hardware(hw))
        for goal in ("single", "multi-user"):
            args = machine, BaselineSummary("", 0), factors.USE_CASES[goal]
            anchor = factors.recommend_instant_config(*args)
            configs = [anchor]
            for factor in factors.build_factor_space(*args):
                configs.extend({**anchor, factor.name: level} for level in factor.levels)
            for cfg in configs:
                profile = factors.config_to_basalt_config(cfg, pack.path, machine)
                validator.validate(profile)
                for flag in factors.config_to_engine_flags(cfg, machine):
                    if flag.startswith("--") and flag[2:] not in specs:
                        raise ValueError(f"{arch} emitted unknown {flag}")
                count += 1
    community = root / "docs/community"
    rows = load_community_runs(community)
    if not rows or len(rows) != len(list((community / "runs").rglob("*.json"))):
        raise ValueError("Community records missing or unreadable")
    for row in rows:
        if not (row.get("model") and row.get("gpus") and row.get("decode_tps") and row.get("quant")):
            raise ValueError(f"Community schema mismatch in {row['_file_path']}")
    print(f"Checked {count} profiles across {len(arches)} architectures and {len(rows)} community records")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
