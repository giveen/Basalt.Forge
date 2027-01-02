"""Unit tests for the bundled basalt-optimize package.

These tests do not need a GPU or a Basalt install. They cover the pure
optimizer logic, command construction, the trial ledger, and the regression
for prefill depths near max_context.
"""
from __future__ import annotations

import contextlib
import io
import json
import os
import socket
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch
from pathlib import Path

OPTIMIZER_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(OPTIMIZER_ROOT))

from tools.optimize import cli, probe  # noqa: E402
from tools.optimize.baselines import (  # noqa: E402
    BaselineMatch,
    BaselineSummary,
    _norm_slug,
    _parse_engine_args,
    _quant_tier,
    compare_to_baseline,
)
from tools.optimize.doe import (  # noqa: E402
    ARRAYS,
    Factor,
    detect_out_of_bounds,
    meets_targets,
    pareto_frontier,
    select_orthogonal_array,
    taguchi_main_effects,
    verify_mapped_orthogonality,
    verify_orthogonality,
)
from tools.optimize.drivers import (  # noqa: E402
    _build_messages,
    _classify_failure,
    clamped_prefill_depths,
    decode_rate,
    probe_context_ceiling,
    run_bench_trial,
    validate_measurements,
)
from tools.optimize.factors import (  # noqa: E402
    USE_CASES,
    FitVerdict,
    memory_context,
    _filter_kv_levels,
    _vram_share_ratio,
    config_key,
    config_to_basalt_config,
    config_to_engine_flags,
    config_to_server_flags,
    resolve_model_max_context,
)
from tools.optimize.probe import (  # noqa: E402
    GpuInfo,
    HardwareInfo,
    HardwareProfile,
    PackInfo,
    ProbeResult,
    get_largest_context,
    parse_nvidia_smi_csv,
)
from tools.optimize.report import (  # noqa: E402
    build_result_view,
    format_terminal_report,
    select_picks,
    select_retry_targets,
    write_html_report,
)
from tools.optimize.state import TrialLedger  # noqa: E402


def make_probe(context_length: int = 262144) -> ProbeResult:
    hardware = HardwareInfo(
        cpu_name="Test CPU",
        cpu_cores=8,
        ram_total_mib=131072,
        ram_available_mib=120000,
        ram_gbps=80.0,
        os_name="Linux",
        gpus=[
            GpuInfo(
                index=0,
                name="Test GPU 0",
                arch="qwen35moe",
                vram_mib=32768,
                h2d_gbps=25.0,
            ),
            GpuInfo(
                index=1,
                name="Test GPU 1",
                arch="qwen35moe",
                vram_mib=32768,
                h2d_gbps=25.0,
            ),
        ],
    )
    pack = PackInfo(
        path="/tmp/test.basalt",
        arch="qwen35moe",
        model="Test Model",
        quant="Q6_K_XL",
        context_length=context_length,
        has_ple=True,
    )
    profile = HardwareProfile(
        main_gpu=0,
        peer_gpus="0,1",
        split_gpus="0,1",
        vram_tier="high",
        total_vram_gib=64.0,
        ram_tier="high",
    )
    gpu_plan = {
        "memory": {
            "verdict": "fits",
            "largest_context": {
                "fp16": {"starts": 262144, "fits": 0},
                "int8": {"starts": 524288, "fits": 0},
            },
        },
        "spec": 4,
        "max_context": 262144,
        "kv": {"default": "fp16", "supported": ["fp16", "int8"]},
    }
    return ProbeResult(
        hardware=hardware,
        pack=pack,
        supported_flags=[],
        flag_specs={},
        gpu_plan=gpu_plan,
        valid_modes=["peer", "split"],
        pool_eligible=False,
        profile=profile,
    )


def trial(
    trial_id: str,
    *,
    status: str = "OK",
    tg: float = 100.0,
    pp: float = 1000.0,
    ctx: int = 65536,
    config: dict | None = None,
) -> dict:
    return {
        "trial_id": trial_id,
        "status": status,
        "tg_tps": tg,
        "pp_tps": pp,
        "context": ctx,
        "config": config or {},
    }


class QuickComparisonTests(unittest.TestCase):
    def setUp(self):
        # These synthetic runs have no engine or model files to fingerprint.
        cache = unittest.mock.Mock(enabled=False, fingerprint="test", **{"get.return_value": None})
        self.enterContext(patch.object(cli, "MeasurementCache", return_value=cache))

    def test_gpu_share_pin_keeps_both_gpu_weights(self):
        self.assertEqual(cli._parse_pins(["gpu_share=4,1", "spec=8"]), {"gpu_share": "4,1", "spec": 8})

    def test_cgroup_v2_uses_parent_and_child_limits(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "cgroup"
            child = root / "parent" / "worker"
            child.mkdir(parents=True)
            for directory, limit, used in [(root, "max", "0"),
                                            (root / "parent", "10000000000", "6000000000"),
                                            (child, "8000000000", "2000000000")]:
                (directory / "memory.max").write_text(limit)
                (directory / "memory.current").write_text(used)
            membership = Path(tmp) / "membership"
            membership.write_text("0::/parent/worker\n")
            self.assertEqual(probe._cgroup_memory_limits(membership, root), (8000000000, 4000000000))

    def test_table_budget_respects_topology_and_pinned_reserve(self):
        p = make_probe()
        p.profile.ram_tier = "massive"
        p.gpu_plan["ple_hosts"] = {"direct": {"total": 60 << 30}, "ram": {"total": 122 << 30}}
        p.mode_plans["peer"] = {"ple_hosts": {"direct": {"total": 50 << 30}, "ram": {"total": 110 << 30}}}
        baseline = BaselineSummary(model="", total_rows_for_model=0)
        uc = USE_CASES["single"]
        self.assertEqual(cli.recommend_instant_config(p, baseline, uc)["ple_io"], "direct")
        self.assertFalse(cli.prefer_direct(p, {"gpu_topology": "peer"}))
        self.assertTrue(cli.prefer_direct(p, {"gpu_topology": "split"}))
        pins = {"gpu_topology": "peer", "ram_reserve_mib": 12288}
        factors = cli.build_factor_space(p, baseline, uc, pins=pins)
        self.assertEqual(next(f.levels for f in factors if f.name == "ple_io"), ["direct"])
        factors = cli.build_factor_space(p, baseline, uc, pins=dict(pins, ple_io="ram"))
        self.assertEqual(next(f.levels for f in factors if f.name == "ple_io"), ["ram"])

    def test_ernie_leaves_cache_sizing_to_engine_unless_pinned(self):
        p = make_probe()
        p.pack.arch = "ernie55"
        p.flag_specs["draft-experts"] = {"default": 32}
        p.pack.has_dspark = p.pack.has_drafter = True
        baseline = BaselineSummary(model="", total_rows_for_model=0)
        uc = USE_CASES["single"]
        factors = cli.build_factor_space(p, baseline, uc)
        anchor = cli._build_anchor(factors, {}, baseline, {}, p, uc, 4096)
        self.assertEqual(anchor["draft_experts"], "auto")
        self.assertNotIn("--draft-experts", config_to_engine_flags(anchor, p))
        self.assertNotIn("draft-experts", config_to_basalt_config(anchor, "test", p)["models"][0])
        self.assertIn("--draft-experts", config_to_engine_flags(dict(anchor, draft_experts=32), p))

    def test_quick_prefers_drafting_unless_explicitly_comparing_or_pinned(self):
        p = make_probe()
        p.pack.has_drafter = True
        p.pack.total_bytes = 150 << 30
        p.gpu_plan["spec"] = 7
        with patch.object(cli, "probe_system", return_value=p), contextlib.redirect_stdout(io.StringIO()) as stdout:
            cli.main(["test.basalt", "--json", "--plan-only", "--quick", "--use-case", "single",
                      "--max-ctx", "4096"])
        plan = json.loads(stdout.getvalue())
        stock, first, control = plan["candidates"]
        self.assertEqual(stock["source"], "stock")
        self.assertEqual(plan["repetitions"], 3)
        self.assertEqual(first["spec"], 7)
        self.assertGreater(control["spec"], 1)
        with patch.object(cli, "probe_system", return_value=p), contextlib.redirect_stdout(io.StringIO()) as stdout:
            cli.main(["test.basalt", "--json", "--plan-only", "--quick", "--use-case", "single",
                      "--max-ctx", "4096", "--pin", "spec=0"])
        self.assertTrue(all(c["spec"] == 0 for c in json.loads(stdout.getvalue())["candidates"]))
        with patch.object(cli, "probe_system", return_value=p), contextlib.redirect_stdout(io.StringIO()) as stdout:
            cli.main(["test.basalt", "--json", "--plan-only", "--quick", "--use-case", "single",
                      "--max-ctx", "4096", "--isolate", "spec"])
        first, control = json.loads(stdout.getvalue())["candidates"]
        self.assertEqual(first["spec"], 7)
        self.assertEqual(control, dict(first, spec=0))
        self.assertNotEqual(cli.FitCache("engine", "model", p).cache_key(first),
                            cli.FitCache("engine", "model", p).cache_key(control))

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux cgroup v2")
    def test_large_pack_reserve_uses_cgroup_headroom(self):
        doctor = json.dumps({"ram": {"total_mib": 256 * 1024, "available_mib": 220 * 1024}})
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            membership = root / "membership"
            membership.write_text("0::/forge.slice\n")
            group = root / "forge.slice"
            group.mkdir()
            (group / "memory.max").write_text(str(110 * 1024**3))
            (group / "memory.current").write_text(str(10 * 1024**3))
            limits = probe._cgroup_memory_limits(membership, root)
            with (patch.object(probe, "_cgroup_memory_limits", return_value=limits),
                  patch.object(probe, "_run_cmd", side_effect=lambda args, **kw:
                               (0, doctor, "") if "doctor" in args else (1, "", ""))):
                hw = probe._probe_hardware("engine", "", "")
        self.assertEqual(hw.ram_total_mib, 110 * 1024)
        self.assertEqual(hw.ram_available_mib, 100 * 1024)
        machine = make_probe()
        machine.hardware = hw
        machine.profile = probe.classify_hardware(hw)
        machine.pack.total_bytes = 160 * 1024**3
        factors = cli.build_factor_space(machine, BaselineSummary("", 0), USE_CASES["single"])
        reserve = next(f for f in factors if f.name == "ram_reserve_mib")
        self.assertEqual(reserve.levels, [10240])

    def test_large_pack_reserve_is_measured_and_saved(self):
        machine = make_probe()
        machine.pack.total_bytes = 240 * 1024**3
        factors = cli.build_factor_space(machine, BaselineSummary(model="", total_rows_for_model=0), USE_CASES["single"])
        reserve = next(f for f in factors if f.name == "ram_reserve_mib")
        self.assertEqual(reserve.levels, [12000])
        cfg = {"ram_reserve_mib": reserve.levels[0]}
        self.assertIn("--ram-reserve-mib", config_to_engine_flags(cfg, machine))
        self.assertEqual(cli.FitCache.footprint_flags_for(cfg, machine)[-2:], ["--ram-reserve-mib", "12000"])
        self.assertEqual(config_to_basalt_config(cfg, "/tmp/test.basalt", machine)["engine"]["ram-reserve-mib"], 12000)

    def test_probe_counts_all_pack_parts(self):
        from tools.model_file import ModelWriter, split_in_place

        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / "tiny.basalt")
            writer = ModelWriter(path)
            writer.add_bytes("meta", b'{"gguf_kv":{"general.architecture":"glm5-next"}}')
            writer.add_bytes("dense", b"test")
            writer.close()
            parts = split_in_place(path, 3 << 20)
            self.assertEqual(len(parts), 2)
            pack = probe._probe_pack(Path(parts[0]))
            self.assertEqual(pack.total_bytes, sum(Path(p).stat().st_size for p in parts))
            self.assertEqual(pack.arch, "glm5next")
            self.assertEqual(probe.scan_metadata(parts[0])["arch"], pack.arch)

    def _probe_modes(self, arch, peer, split):
        machine = make_probe()
        machine.pack.expert_types = [192]
        for gpu in machine.hardware.gpus:
            gpu.arch = "12.0"

        def plan(engine, model, args):
            if "peer" in args:
                return dict(peer)
            if "split" in args:
                return dict(split)
            return {"arch": arch}

        with (patch.object(probe, "_probe_hardware", return_value=machine.hardware),
              patch.object(probe, "_run_cmd", return_value=(0, "", "")),
              patch.object(probe, "_probe_pack", return_value=machine.pack),
              patch.object(probe, "_run_gpu_plan", side_effect=plan)):
            return probe.probe_system("a.basalt", "engine", "bench", "device", ".")

    def test_stq_peer_needs_both_engine_support_and_a_working_plan(self):
        peer = {"mode": "peer", "error": ""}
        split = {"mode": "split", "memory": None, "memory_reason":
                 "layer 0's experts are STQ/STQ: EXL3/STQ experts do not run in a layer split (use --gpu-mode peer instead)"}
        current = self._probe_modes("qwen4exp", peer, split)
        self.assertIn("peer", current.valid_modes)
        self.assertNotIn("split", current.valid_modes)
        old = self._probe_modes("qwen4exp", peer, {"mode": "split"})
        self.assertNotIn("peer", old.valid_modes)
        failed = self._probe_modes("qwen4exp", {"error": "unsupported card"}, split)
        self.assertNotIn("peer", failed.valid_modes)
        self.assertEqual(failed.mode_plans["peer"]["error"], "unsupported card")

    def test_glm_fixed_storage_is_reported_but_never_sent(self):
        machine = self._probe_modes("glm5next", {"mode": "peer"}, {"error": "unsupported"})
        args = machine, BaselineSummary("", 0), USE_CASES["single"]
        cfg = cli.recommend_instant_config(*args)
        self.assertEqual(cfg["kv"], "f32")
        self.assertNotIn("--kv", config_to_engine_flags(cfg, machine))
        self.assertNotIn("kv", config_to_basalt_config(cfg, "a.basalt", machine)["models"][0])
        for mode in ("--quick", "--full"):
            with (self.subTest(mode=mode), patch.object(cli, "probe_system", return_value=machine),
                  contextlib.redirect_stdout(io.StringIO()) as output):
                cli.main(["test.basalt", "--json", "--plan-only", mode, "--use-case", "single",
                          "--max-ctx", "4096", "--no-fit-prune"])
                plan = json.loads(output.getvalue())
                self.assertEqual(plan["anchor"]["kv"], "f32")
                self.assertTrue(all(c["kv"] == "f32" for c in plan["candidates"]))
                self.assertFalse(any(f["name"] == "kv_resident" for f in plan["factors"]))
        with self.assertRaises(ValueError):
            cli.build_factor_space(*args, pins={"kv": "int8"})
        with self.assertRaises(ValueError):
            cli.build_factor_space(*args, factor_overrides={"kv": ["fp16"]})
        with self.assertRaisesRegex(ValueError, "max_running"):
            cli.build_factor_space(*args, pins={"max_running": 16})
        with self.assertRaisesRegex(ValueError, "max_running"):
            cli.build_factor_space(*args, factor_overrides={"max_running": [4, 16]})

    def test_resident_experimental_pin_survives_recommendation(self):
        machine = make_probe()
        machine.gpu_plan["kv"]["experimental"] = ["int8"]
        pins = {"kv": "int8", "kv_resident": 8192}
        args = machine, BaselineSummary("", 0), USE_CASES["single"]
        cli.build_factor_space(*args, pins=pins, include_experimental=True)
        cfg = cli.recommend_instant_config(*args, pins=pins)
        self.assertEqual((cfg["kv"], cfg["kv_resident"]), ("int8", 8192))

    def test_incompatible_retry_preserves_original_ledger(self):
        machine = make_probe()
        machine.pack.arch = "qwen35"
        with (tempfile.TemporaryDirectory() as tmp, patch.object(cli, "probe_system", return_value=machine),
              patch.object(cli, "run_bench_trial") as measure, contextlib.redirect_stderr(io.StringIO()) as err):
            ledger = TrialLedger(tmp)
            ledger.record_result(dict(trial_id="t001", config_key="old", status="OK", use_case="single",
                                      anomalies=["unstable"], config={"kv": "nvfp4", "kv_resident": 8192}))
            before = ledger.ledger_path.read_bytes()
            code = cli.main(["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                             "--no-fit-prune", "--community-dir", tmp, "--resume", tmp,
                             "--retry-flagged", "--retry-trial", "t001"])
            self.assertEqual(code, 2)
            self.assertIn("Cannot retry t001", err.getvalue())
            measure.assert_not_called()
            self.assertEqual(ledger.ledger_path.read_bytes(), before)

    def test_qwen_dense_nvfp4_cannot_stream_kv(self):
        machine = make_probe()
        machine.pack.arch = "qwen35"
        machine.gpu_plan["kv"]["supported"] = ["int8", "nvfp4"]
        cfg = {"kv": "nvfp4", "kv_resident": 20480}
        self.assertNotIn("--kv-resident", config_to_engine_flags(cfg, machine))
        self.assertNotIn("kv-resident", config_to_basalt_config(cfg, "a.basalt", machine).get("engine", {}))
        self.assertEqual(cli.normalize_trial(cfg, machine)["kv_resident"], 0)
        with self.assertRaisesRegex(ValueError, "kv_resident"):
            cli.build_factor_space(machine, BaselineSummary("", 0), USE_CASES["single"], pins=cfg)
        instant = cli.recommend_instant_config(machine, BaselineSummary("", 0, recommended_kv="nvfp4"),
                                               USE_CASES["single"], pins={"kv_resident": 8192})
        self.assertEqual(instant["kv"], "int8")
        self.assertIn("--kv-resident", config_to_engine_flags(dict(cfg, kv="int8"), machine))
        machine.pack.arch = "qwen4exp"
        self.assertIn("--kv-resident", config_to_engine_flags(cfg, machine))

    def test_mixed_quant_prefers_ud_filename_and_marks_unknown_mix(self):
        entries = [(16, 19, 17, 100), (22, 19, 17, 100)]
        self.assertEqual(probe._detect_quant(None, {}, Path("DeepSeek-UD-IQ1_M.basalt"), entries), "IQ1_M")
        self.assertEqual(probe._detect_quant(None, {}, Path("unnamed.basalt"), entries), "MIXED")

    def test_deepseek_mixed_layout_with_empty_metadata_name(self):
        files = {"meta": b'{"name":"","gguf_kv":{"general.architecture":"deepseek41"}}',
                 "experts.layout": b"e 0 0 16 19 17 100\ne 1 0 22 19 17 100\n"}
        with tempfile.TemporaryDirectory() as tmp, patch.object(probe, "ModelFile") as model:
            path = Path(tmp) / "DeepSeek-V4.1-Flash-1214-UD-IQ1_M.basalt"
            path.touch()
            model.return_value.names.return_value = list(files)
            model.return_value.read.side_effect = files.__getitem__
            pack = probe._probe_pack(path)
            self.assertEqual(pack.expert_types, [16, 17, 19, 22])
            self.assertEqual(pack.quant, "IQ1_M")

    def test_mixed_peer_selection_uses_the_installed_planner(self):
        machine = make_probe()
        machine.hardware.gpus = [
            GpuInfo(0, "5070", "12.0", 12288),
            GpuInfo(1, "2080 Ti", "7.5", 11264),
            GpuInfo(2, "3060", "8.6", 12288),
        ]
        attempts = []

        def plan(engine, model, args):
            if "peer" in args:
                attempts.append(args[1])
                if "1" in args[1].split(","):
                    return {"error": "2080 Ti is sm_75"}
            return {"error": "", "devices": args[1]}

        with (patch.object(probe, "_probe_hardware", return_value=machine.hardware),
              patch.object(probe, "_run_cmd", return_value=(0, "", "")),
              patch.object(probe, "_probe_pack", return_value=machine.pack),
              patch.object(probe, "_run_gpu_plan", side_effect=plan)):
            result = probe.probe_system("a.basalt", "engine", "bench", "device", ".")
            self.assertEqual(attempts, ["0,2,1", "0,2", "0,1"])
            self.assertIn("peer", result.valid_modes)
            self.assertEqual(result.mode_plans["peer"]["rejected"], {"1": "2080 Ti is sm_75"})
            self.assertEqual(result.profile.split_gpus, "0")
            self.assertEqual(len(result.hardware.gpus), 3)
            cfg = {"gpu_topology": "peer"}
            self.assertEqual(config_to_engine_flags(cfg, result)[:4], ["--gpu", "0,2", "--gpu-mode", "peer"])
            self.assertEqual(config_to_basalt_config(cfg, "a.basalt", result)["models"][0]["gpu"], "0,2")
            for ids in ([0], [0, 0], [0, 3], [0, True]):
                with self.assertRaisesRegex(ValueError, "visible peer"):
                    probe.probe_system("a.basalt", "engine", "bench", "device", ".", peer_devices=ids)
            attempts.clear()
            manual = probe.probe_system("a.basalt", "engine", "bench", "device", ".", peer_devices=[2, 0, 1])
            self.assertEqual(attempts, ["2,0,1"])
            self.assertNotIn("peer", manual.valid_modes)
            self.assertEqual(manual.profile.main_gpu, 2)

    def test_peer_group_must_pass_together(self):
        for last in ({"error": ""}, {"error": "only one peer"}, {"error": "timeout", "inconclusive": True}):
            profile = probe.HardwareProfile(peer_gpus="0,2,3,1")
            replies = [{"error": "bad group"}, {"devices": "0,2"}, {"devices": "0,3"},
                       {"error": "unsupported"}, last]
            with patch.object(probe, "_run_gpu_plan", side_effect=replies) as check:
                plan = probe._peer_plan("engine", Path("a.basalt"), profile, False)
                self.assertEqual(check.call_args.args[2][1], "0,2,3")
                if last.get("inconclusive"):
                    self.assertTrue(plan["inconclusive"])
                else:
                    self.assertEqual(profile.peer_gpus, "0,2" if last["error"] else "0,2,3")
                    self.assertFalse(plan.get("error"))

    def test_peer_pin_preserves_order_and_scopes_preview_support(self):
        machine = make_probe()
        machine.profile.peer_gpus = "1,0"
        machine.valid_modes = ["peer"]
        with patch.object(cli, "probe_system", return_value=machine) as run, contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(cli.main(["test.basalt", "--json", "--plan-only", "--quick", "--use-case",
                                       "single", "--pin", "gpu_topology=peer", "--pin", "peer_devices=1,0"]), 0)
        result = json.loads(output.getvalue())
        self.assertEqual(run.call_args.kwargs["peer_devices"], [1, 0])
        self.assertEqual(result["placement_support"], {"peer:1,0": True})
        self.assertEqual(result["peer_devices"], "1,0")

    def test_peer_comparison_ignores_leading_zeros_but_keeps_order(self):
        machine = make_probe()
        machine.profile.peer_gpus = "0,2"
        cfg = dict(gpu_topology="peer", kv="fp16", max_context=4096)
        doc = cli.config_to_basalt_config(cfg, "test.basalt", machine)
        self.assertEqual(doc["models"][0]["gpu"], "0,2")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "profile.json"
            path.write_text(json.dumps(doc))
            cli._comparison_candidate(path, "test.basalt", cfg, machine, {"peer_devices": "00,2"})
            with self.assertRaisesRegex(ValueError, "peer_devices"):
                cli._comparison_candidate(path, "test.basalt", cfg, machine, {"peer_devices": "2,0"})

    def test_share_levels_follow_topology_factor_overrides(self):
        machine = make_probe()
        machine.hardware.gpus.append(GpuInfo(2, "Test GPU 2", "qwen35moe", 32768, h2d_gbps=25.0))
        machine.profile.peer_gpus = "0,2"
        machine.profile.split_gpus = "0,1,2"
        baseline = BaselineSummary("", 0)
        uc = USE_CASES["single"]
        split_levels = next(
            f.levels for f in cli.build_factor_space(
                machine, baseline, uc, factor_overrides={"gpu_topology": ["split"]})
            if f.name == "gpu_share")
        self.assertIn("1,1,1", split_levels)
        cli.build_factor_space(
            machine, baseline, uc, factor_overrides={"gpu_topology": ["split"]},
            pins={"gpu_share": "1,1,1"})
        both = cli.build_factor_space(
            machine, baseline, uc, factor_overrides={"gpu_topology": ["peer", "split"]})
        levels = next(f.levels for f in both if f.name == "gpu_share")
        self.assertIn("1,1", levels)
        self.assertIn("1,1,1", levels)
        cli.build_factor_space(
            machine, baseline, uc, factor_overrides={"gpu_topology": ["peer", "split"]},
            pins={"gpu_topology": "peer", "gpu_share": "1,1"})
        with self.assertRaisesRegex(ValueError, "gpu_share"):
            cli.build_factor_space(
                machine, baseline, uc, factor_overrides={"gpu_topology": ["peer", "split"]},
                pins={"gpu_topology": "peer", "gpu_share": "1,1,1"})
        peer = cli.normalize_trial(
            {"gpu_topology": "peer", "gpu_share": "1,1,1"}, machine)
        self.assertNotIn("gpu_share", peer)
        split = cli.normalize_trial(
            {"gpu_topology": "split", "gpu_share": "1,1,1"}, machine)
        self.assertEqual(split["gpu_share"], "1,1,1")

    def test_single_card_history_does_not_need_peer_guard(self):
        self.assertFalse(cli._used_peer_placement([{"config": {"gpu_topology": "single"}}]))
        self.assertTrue(cli._used_peer_placement([{"config": {"gpu_topology": "peer"}}]))

    def test_inconclusive_probe_reuses_last_verified_peer_group(self):
        first = make_probe()
        first.profile.peer_gpus = "0,2"
        second = make_probe()
        second.profile.peer_gpus = "0,1,2"
        second.valid_modes = ["split"]
        second.mode_plans["peer"] = {"error": "timed out", "inconclusive": True}
        calls = []
        seen_peers = []
        outcomes = [
            {"status": "OK", "tg_tps": 100.0, "pp_tps": 1500.0,
             "pp_by_depth": {"16384": 1500}, "fixtures": "conv",
             "context": 4096, "valid_reps": 1,
             "anomalies": ["Throughput varied by 40%."]},
            {"status": "OK", "tg_tps": 110.0, "pp_tps": 1500.0,
             "pp_by_depth": {"16384": 1500}, "fixtures": "conv",
             "context": 4096, "valid_reps": 1},
        ]

        def measure(_bench, _model, config, probe_arg, uc, **kwargs):
            calls.append(config)
            seen_peers.append(probe_arg.profile.peer_gpus)
            outcome = dict(outcomes[len(calls) - 1])
            outcome["context"] = config.get("max_context", 4096)
            return outcome

        base = ["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                "--no-fit-prune", "--no-probe-ceiling", "--pin", "gpu_topology=peer"]
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "run_bench_trial", side_effect=measure),
            patch.object(cli, "_validate_config", return_value=True),
        ):
            with patch.object(cli, "probe_system", return_value=first):
                out = io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                    code = cli.main([*base, "--max-runs", "1", "--community-dir", tmp, "--out", tmp])
                self.assertEqual(code, 0)
            with patch.object(cli, "probe_system", return_value=second):
                out = io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                    code = cli.main([*base, "--community-dir", tmp, "--resume", tmp,
                                     "--retry-flagged"])
                self.assertEqual(code, 0)
            self.assertEqual([c["gpu_topology"] for c in calls], ["peer", "peer"])
            self.assertEqual(seen_peers, ["0,2", "0,2"])
            saved = json.loads((Path(tmp) / "probe.json").read_text())
            self.assertEqual(saved["profile"]["peer_gpus"], "0,2")
            self.assertFalse(saved["mode_plans"].get("peer", {}).get("inconclusive"))

    def test_resume_rejects_a_changed_automatic_peer_group(self):
        first = make_probe()
        second = make_probe()
        second.profile.peer_gpus = "0,2"
        calls = []

        def measure(_bench, _model, config, _probe, uc, **kwargs):
            calls.append(config)
            return {"status": "OK", "tg_tps": 100.0, "pp_tps": 1500.0,
                    "pp_by_depth": {"16384": 1500}, "fixtures": "conv",
                    "context": config.get("max_context", 8192),
                    "valid_reps": kwargs["reps"]}

        base = ["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                "--no-fit-prune", "--no-probe-ceiling", "--pin", "gpu_topology=peer"]
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "run_bench_trial", side_effect=measure),
            patch.object(cli, "_validate_config", return_value=True),
        ):
            with patch.object(cli, "probe_system", return_value=first):
                out = io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                    code = cli.main([*base, "--max-runs", "1", "--community-dir", tmp, "--out", tmp])
                self.assertEqual(code, 0)
            path = Path(tmp) / "trials.jsonl"
            rows = [json.loads(line) for line in path.read_text().splitlines()]
            rows[0]["anomalies"] = ["Throughput varied by 40%."]
            path.write_text("".join(json.dumps(row) + "\n" for row in rows))
            with patch.object(cli, "probe_system", return_value=second):
                out = io.StringIO()
                with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                    code = cli.main([*base, "--community-dir", tmp, "--resume", tmp,
                                     "--retry-flagged"])
                self.assertEqual(code, 2)
                self.assertIn("Automatic peer placement changed", json.loads(out.getvalue())["error"])
            self.assertEqual(len(calls), 1)
            summary = json.loads((Path(tmp) / "summary.json").read_text())
            self.assertEqual(summary["trials"][0]["trial_id"], "t001")

    def test_one_card_uses_the_visible_index_in_plans_flags_and_saved_profiles(self):
        machine = make_probe()
        with patch.object(probe, "_probe_hardware", return_value=machine.hardware), \
                patch.object(probe, "_run_cmd", return_value=(0, "", "")), \
                patch.object(probe, "_probe_pack", return_value=machine.pack), \
                patch.object(probe, "_run_gpu_plan", return_value=machine.gpu_plan) as plan:
            selected = probe.probe_system("a.basalt", "engine", "bench", "device", ".", gpu_device=1)
            self.assertEqual(selected.profile.main_gpu, 1)
            self.assertEqual(plan.call_args_list[0].args[2], ["--gpu", "1"])
            self.assertEqual(selected.valid_modes, [])
            flags = config_to_engine_flags({}, selected)
            self.assertEqual(flags[flags.index("--gpu") + 1], "1")
            self.assertEqual(config_to_basalt_config({}, "a.basalt", selected)["models"][0]["gpu"], "1")
            with self.assertRaisesRegex(ValueError, "unavailable"):
                probe.probe_system("a.basalt", "engine", "bench", "device", ".", gpu_device=9)

    def test_gpu_order_survives_bandwidth_noise_and_enumeration_order(self):
        machine = make_probe()
        cards = machine.hardware.gpus
        for card in cards:
            card.arch = "12.0"
            card.name = "RTX 5060 Ti"
            card.vram_mib = 16384
        cards[1].h2d_gbps += 0.1
        cards.reverse()
        machine.profile = probe.classify_hardware(machine.hardware)
        for mode in ("peer", "split"):
            cfg = {"gpu_topology": mode}
            flags = config_to_engine_flags(cfg, machine)
            self.assertEqual(flags[flags.index("--gpu") + 1], "0,1")
            doc = config_to_basalt_config(cfg, "test.basalt", machine)
            self.assertEqual(doc["models"][0]["gpu"], "0,1")
        machine.gpu_plan["memory"]["verdict"] = "ram"
        for goal in USE_CASES.values():
            with self.subTest(goal=goal.name):
                cfg = cli.recommend_instant_config(machine, BaselineSummary("", 0), goal)
                doc = config_to_basalt_config(cfg, "test.basalt", machine)
                self.assertEqual(doc["models"][0]["gpu"], "0,1")
        cards[0].vram_mib *= 2
        profile = probe.classify_hardware(machine.hardware)
        self.assertEqual(profile.main_gpu, 1)
        self.assertEqual(_vram_share_ratio(machine, profile.peer_gpus), "2,1")

    def test_explicit_busy_port_fails_before_probe(self):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            port = listener.getsockname()[1]
            for mode in (["--run"], ["--instant-config", "unused.json"]):
                with (self.subTest(mode=mode), patch.object(cli, "probe_system") as machine,
                      contextlib.redirect_stdout(io.StringIO()) as output):
                    result = cli.main(["model.basalt", *mode, "--json", "--serve-port", str(port)])
                    self.assertEqual(result, 1)
                    self.assertIn(f"Cannot use serving port {port}", json.loads(output.getvalue())["error"])
                    machine.assert_not_called()

    def test_quick_stops_after_host_ram_error(self):
        message = "RAM critical (1022 MiB free)"
        with patch("tools.optimize.drivers.subprocess.run") as run:
            run.return_value = subprocess.CompletedProcess([], 1, "", message + "\nshutdown complete")
            failure = run_bench_trial("bench", "model", {}, make_probe(), USE_CASES["single"], reps=1)
        self.assertEqual(failure["error"], message)
        self.assertFalse(cli._host_memory_failed([{"error": "VRAM critical"}]))
        calls = []
        def fail(*args, **kwargs):
            calls.append(args)
            return failure
        with (tempfile.TemporaryDirectory() as tmp, patch.object(cli, "probe_system", return_value=make_probe()),
              patch.object(cli, "run_bench_trial", side_effect=fail),
              contextlib.redirect_stdout(io.StringIO()) as output, contextlib.redirect_stderr(io.StringIO())):
            cli.main(["test.basalt", "--json", "--run", "--quick", "--no-fit-prune",
                      "--community-dir", tmp, "--out", tmp, "--no-probe-ceiling"])
        self.assertEqual(len(calls), 1)
        self.assertIn(message, json.loads(output.getvalue())["error"])

    def test_multi_user_context_tracks_memory_and_slots(self):
        p = make_probe(1048576)
        uc = USE_CASES["multi-user"]
        opts = SimpleNamespace(pin=[], factor=[], parallel=0, max_ctx=0)
        cfg = dict(kv="int8", max_context=16384)

        def size(**changes):
            return cli._size_context(cfg | changes, p, uc, opts, anchor=True)["max_context"]

        self.assertEqual(size(), 65536)
        self.assertEqual(size(kv="fp16"), 32768)
        self.assertEqual(size(max_running=16), 32768)
        self.assertEqual(size(gpu_topology="peer"), 16384)
        opts.parallel = 4
        self.assertEqual(size(), 131072)
        opts.max_ctx = 65536
        self.assertEqual(size(), 65536)
        self.assertEqual(cli._size_context(cfg, p, uc, opts), cfg)
        self.assertEqual(cli._size_context(cfg, p, USE_CASES["single"], opts, anchor=True), cfg)
        opts.pin = ["max_context=16384"]
        self.assertEqual(size(), 16384)
        opts.pin, opts.factor = [], ["max_context=16384,32768"]
        self.assertEqual(size(), 16384)

    def test_vision_scan_handles_metadata_sections_and_unreadable_packs(self):
        from tools.optimize.probe import scan_metadata, scan_vision
        with patch("tools.optimize.probe.ModelFile") as reader:
            pack = reader.return_value
            pack.section.return_value = (4096, 100)
            pack.names.return_value = ["meta", "dense"]
            pack.read.return_value = b'{"gguf_kv":{"general.architecture":"mistral5"}}'
            self.assertIs(scan_vision("text"), False)
            pack.read.return_value = json.dumps({"quant":"NEW5","gguf_kv":{
                "general.architecture":"shared", "general.base_model.0.name":"Next 30B",
                "general.name":"Next Chat","general.finetune":"Chat"}}).encode()
            self.assertEqual(scan_metadata("custom"), dict(has_vision=False, arch="shared", base="Next 30B",
                                                         name="Next Chat", tune="Chat", declared_quant="NEW5"))
            pack.names.return_value = ["meta", "mmproj"]
            self.assertIs(scan_vision("image"), True)
            pack.names.return_value = ["meta"]
            pack.read.return_value = b'{"gguf_kv":{"general.architecture":"mistral5","mistral5.vision.block_count":32}}'
            self.assertIs(scan_vision("integrated"), True)
            pack.read.return_value = b'{'
            self.assertIsNone(scan_vision("corrupt"))
            pack.read.return_value = b'{}'
            self.assertIsNone(scan_vision("unknown"))
            pack.read.reset_mock()
            pack.section.return_value = (4096, 17 << 20)
            self.assertIsNone(scan_vision("oversized"))
            pack.read.assert_not_called()
            reader.side_effect = OSError()
            self.assertIsNone(scan_vision("missing"))

    def test_capacity_readings_follow_selected_topology(self):
        p = make_probe()
        p.pack.has_vision = True
        p.mode_plans["peer"] = {"memory": {"cards": [
            {"device": 0, "free": 16 << 30}, {"device": 1, "free": 7 << 30}]}}
        row = trial("t1", config={"gpu_topology": "peer"})
        baseline = BaselineSummary("model", 0)
        note = cli.describe_selection(row, p, baseline, "")["memory_note"]
        self.assertIn("GPU 0 had 16.00 GiB free", note)
        self.assertIn("GPU 1 had 7.00 GiB free", note)
        self.assertIn("before applying", note)
        p.mode_plans["peer"]["memory"]["cards"] = [{"device": 0, "visible": 1, "free": 15 << 30}]
        note = cli.describe_selection(row, p, baseline, "")["memory_note"]
        self.assertIn("GPU 1 had 15.00 GiB free", note)
        self.assertNotIn("GPU 0", note)
        row["config"]["gpu_topology"] = "split"
        self.assertIsNone(cli.describe_selection(row, p, baseline, "")["memory_note"])

    def test_measured_ram_placement_is_distinct_from_disk_spill(self):
        best = dict(trial_id="t001", config={"kv": "fp16"}, context=16384,
                    ram_experts_mib=107843, spill_bytes=0)
        result = cli.describe_selection(best, make_probe(), BaselineSummary("model", 0), "")
        self.assertEqual(result["confidence"], "Medium")
        self.assertFalse(result["anomalies"])
        self.assertIn("105.3 GiB", result["memory_note"])
        self.assertNotIn("disk", result["memory_note"])
        best["anomalies"] = ["Prefill varied"]
        result = cli.describe_selection(best, make_probe(), BaselineSummary("model", 0), "")
        self.assertEqual(result["confidence"], "Low")
        self.assertEqual(result["anomalies"], ["Prefill varied"])

    def test_gpu_resident_placement_is_not_reported_as_system_ram(self):
        best = dict(
            trial_id="t001", config={"kv": "int8", "gpu_topology": "single"},
            context=65536, ram_experts_mib=32868, spill_bytes=0,
            fit_placements=[{"total_experts": 10240, "host_experts": 0,
                             "cards": [{"expert_slots": 10240}]}],
        )
        result = cli.describe_selection(best, make_probe(), BaselineSummary("model", 0), "")
        note = result["memory_note"]
        self.assertIn("Estimated GPU capacity: 10,240 of 10,240 experts.", note)
        self.assertIn("Expert RAM allocation: 32.1 GiB.", note)
        self.assertNotIn("placed 32.1 GiB", note)
        self.assertNotIn("Memory bandwidth", note)
        best["fit_placements"][0]["host_experts"] = 1024
        result = cli.describe_selection(best, make_probe(), BaselineSummary("model", 0), "")
        note = result["memory_note"]
        self.assertIn("Estimated GPU capacity: 9,216 of 10,240 experts.", note)
        self.assertIn("1,024 experts use system RAM at startup.", note)
        self.assertIn("Memory bandwidth", note)

    def test_fit_record_keeps_placement_for_result_notes(self):
        record = cli._fit_record(FitVerdict(
            ok=True, verdict="fits", placements=({"total_experts": 10240, "host_experts": 0},),
            experts_on_gpu_share=1.0, host_ram_mib=512,
        ))
        self.assertEqual(record["fit_placements"][0]["total_experts"], 10240)
        self.assertEqual(record["experts_on_gpu_share"], 1.0)
        self.assertEqual(record["host_ram_mib"], 512)

    def test_replay_recorded_quick_placements_and_targets(self):
        # Sanitized subset of actual probe, baseline and summary JSON at 62b8f75.
        data = json.loads((Path(__file__).parent / "fixtures/quick_auto_62b8f75.json").read_text())
        for model, record in data.items():
            with self.subTest(model=model):
                p = make_probe(1048576)
                p.mode_plans = {key: {"memory": {"largest_context": {"int8": limits}}}
                                for key, limits in record["plans"].items()}
                trial = record["trial"]
                ref = BaselineMatch(model=model, submitter="recorded", quant="NVFP4",
                                    gpu_summary="RTX 5090", decode_tps=0, engine_args="",
                                    **record["reference"])
                self.assertTrue(cli._meets_reference(trial, ref))
                recommendation = cli.describe_selection(trial, p, BaselineSummary(model, 0), "")
                self.assertEqual(recommendation["startup_context"], 1048576)
                self.assertLess(recommendation["resident_context"], 1048576)
                self.assertIn("system RAM", recommendation["memory_note"])
                anchor = dict(trial["config"], max_context=16384)
                peer = dict(trial["config"], gpu_topology="peer")
                self.assertEqual(probe.context_limits(p, peer)["fits"], record["plans"]["peer"]["fits"])
                shorter = dict(anchor, max_context=65536)
                ranked = cli._quick_candidates(anchor, [shorter, peer], p, USE_CASES["max-context"])
                self.assertEqual(ranked[0], peer if record["plans"]["peer"]["starts"] else shorter)

    def test_retry_flagged_reruns_only_the_selected_trial_and_refreshes_picks(self):
        machine = make_probe()
        calls = []
        outcomes = [
            {"status": "OK", "tg_tps": 100.0, "pp_tps": 1500.0, "pp_by_depth": {"16384": 1500},
             "fixtures": "conv", "anomalies": ["Throughput varied by 40%."]},
            {"status": "OK", "tg_tps": 110.0, "pp_tps": 1500.0, "pp_by_depth": {"16384": 1500},
             "fixtures": "conv"},
        ]

        def measure(_bench, _model, config, _probe, uc, **kwargs):
            calls.append(config)
            outcome = dict(outcomes[len(calls) - 1])
            outcome["context"] = config.get("max_context", 8192)
            if uc.driver == "server":
                outcome.update(agg_tps=210, min_stream_tps=95, pp_tps=0)
            return outcome

        base = ["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                "--no-fit-prune", "--no-probe-ceiling"]
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "probe_system", return_value=machine),
            patch.object(cli, "run_bench_trial", side_effect=measure),
            patch.object(cli, "_validate_config", return_value=True),
        ):
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = cli.main([*base, "--max-runs", "1", "--community-dir", tmp, "--out", tmp])
            self.assertEqual(code, 0)
            first = json.loads(out.getvalue())
            flagged = first["trials"][0]
            self.assertEqual(flagged["trial_id"], "t001")
            self.assertEqual(flagged["anomalies"], ["Throughput varied by 40%."])
            out2, err2 = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out2), contextlib.redirect_stderr(err2):
                code = cli.main([*base, "--community-dir", tmp, "--resume", tmp,
                                 "--retry-flagged", "--retry-trial", "t001"])
            self.assertEqual(code, 0)
            self.assertEqual(len(calls), 2)
            self.assertEqual(calls[1], flagged["config"])
            doc = json.loads(out2.getvalue())
            self.assertEqual(len(doc["trials"]), 1)
            retried = doc["trials"][0]
            self.assertEqual(retried["trial_id"], "t002")
            self.assertEqual(retried["tg_tps"], 110.0)
            self.assertNotIn("anomalies", retried)
            self.assertIn("Re-measuring t001 as t002", retried["retry_reason"])
            summary = json.loads((Path(tmp) / "summary.json").read_text())
            self.assertEqual(summary["views"]["single"]["picks"]["fastest"]["trial_id"], "t002")
            self.assertIn("retry=Re-measuring", err2.getvalue())
            report = (Path(tmp) / "report.html").read_text()
            self.assertIn("Trial picks", report)
            self.assertIn("Re-measure of t001.", report)
            unchanged = io.StringIO()
            with contextlib.redirect_stdout(unchanged), contextlib.redirect_stderr(io.StringIO()):
                code = cli.main([*base, "--community-dir", tmp, "--resume", tmp, "--retry-flagged"])
            self.assertEqual(code, 0)
            self.assertEqual(json.loads(unchanged.getvalue()), {**summary, "retry_unchanged": True})
            self.assertEqual(len(calls), 2)
            (Path(tmp) / "summary.json").unlink()
            missing = io.StringIO()
            with contextlib.redirect_stdout(missing), contextlib.redirect_stderr(io.StringIO()):
                code = cli.main([*base, "--community-dir", tmp, "--resume", tmp, "--retry-flagged"])
            self.assertEqual(code, 0)
            self.assertEqual(json.loads(missing.getvalue()), {"retry_unchanged": True})
            self.assertEqual(len(calls), 2)

    def test_resume_records_interrupted_trial_when_retry_is_fit_skipped(self):
        machine = make_probe()

        class StableCache:
            fingerprint = "fixed"

            def __init__(self, *args, **kwargs):
                pass

            def get(self, ckey, uc):
                return None

            def put(self, *args):
                pass

        allow = {"fit": True}

        class ToggleFit:
            def __init__(self, *args, **kwargs):
                pass

            def check(self, cfg):
                if allow["fit"]:
                    return FitVerdict(ok=True, verdict="ok")
                return FitVerdict(
                    ok=False,
                    verdict="reject",
                    why="gpu-mode peer: GPU 1 would hold nothing: no room for an expert",
                )

        def measure(_bench, _model, config, _probe, uc, **kwargs):
            return {"status": "OK", "tg_tps": 110.0, "pp_tps": 1500.0,
                    "pp_by_depth": {"16384": 1500}, "fixtures": "conv",
                    "context": config.get("max_context", 8192)}

        base = ["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                "--no-probe-ceiling"]
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "probe_system", return_value=machine),
            patch.object(cli, "run_bench_trial", side_effect=measure),
            patch.object(cli, "MeasurementCache", StableCache),
            patch.object(cli, "_validate_config", return_value=True),
            patch.object(cli, "FitCache", ToggleFit),
        ):
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(cli.main([*base, "--max-runs", "1",
                                           "--community-dir", tmp, "--out", tmp]), 0)
            ledger_path = Path(tmp) / "trials.jsonl"
            rows = [json.loads(line) for line in ledger_path.read_text().splitlines() if line.strip()]
            first = next(r for r in rows if r.get("event") == "RESULT" and r.get("trial_id") == "t001")
            pending = {"event": "PENDING", "trial_id": "t001", "config_key": first["config_key"],
                       "identity": first["identity"], "config": first["config"], "ts": first.get("ts", 0.0)}
            allow["fit"] = False
            for prior, flags in [(first, []), (dict(first, anomalies=["noisy"]), ["--retry-flagged"])]:
                ledger_path.write_text(json.dumps(prior) + "\n")
                with (self.subTest(flags=flags), contextlib.redirect_stdout(io.StringIO()) as output,
                      contextlib.redirect_stderr(io.StringIO()), patch.object(cli, "run_bench_trial") as run):
                    self.assertNotEqual(cli.main([*base, "--community-dir", tmp, "--resume", tmp,
                                                  "--max-runs", "1", *flags]), 0)
                    run.assert_not_called()
                    self.assertEqual(json.loads(output.getvalue())["trials"][0]["status"], "SKIP_PRED")
            ledger_path.write_text(json.dumps(pending) + "\n")
            with (
                contextlib.redirect_stdout(io.StringIO()) as out,
                contextlib.redirect_stderr(io.StringIO()),
            ):
                self.assertNotEqual(cli.main([*base, "--community-dir", tmp, "--resume", tmp]), 0)
            doc = json.loads(out.getvalue())
            skip = doc["trials"][0]
            self.assertEqual(skip["status"], "SKIP_PRED")
            self.assertIn("Re-run of t001 as t002", skip.get("retry_reason", ""))
            written = [json.loads(line) for line in ledger_path.read_text().splitlines() if line.strip()]
            stopped = next(r for r in written if r.get("event") == "RESULT" and r.get("trial_id") == "t001")
            self.assertEqual(stopped["status"], "STOPPED")

    def test_resume_links_interrupted_trial_to_its_rerun(self):
        machine = make_probe()

        class StableCache:
            fingerprint = "fixed"

            def __init__(self, *args, **kwargs):
                pass

            def get(self, ckey, uc):
                return None

            def put(self, *args):
                pass

        def measure(_bench, _model, config, _probe, uc, **kwargs):
            return {"status": "OK", "tg_tps": 110.0, "pp_tps": 1500.0,
                    "pp_by_depth": {"16384": 1500}, "fixtures": "conv",
                    "context": config.get("max_context", 8192)}

        base = ["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                "--no-fit-prune", "--no-probe-ceiling"]
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "probe_system", return_value=machine),
            patch.object(cli, "run_bench_trial", side_effect=measure),
            patch.object(cli, "MeasurementCache", StableCache),
            patch.object(cli, "_validate_config", return_value=True),
        ):
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(cli.main([*base, "--max-runs", "1", "--community-dir", tmp,
                                           "--out", tmp]), 0)
            ledger_path = Path(tmp) / "trials.jsonl"
            rows = [json.loads(line) for line in ledger_path.read_text().splitlines() if line.strip()]
            first = next(r for r in rows if r.get("event") == "RESULT" and r.get("trial_id") == "t001")
            pending = {"event": "PENDING", "trial_id": "t001", "config_key": first["config_key"],
                       "identity": first["identity"], "config": first["config"], "ts": first.get("ts", 0.0)}
            ledger_path.write_text(json.dumps(pending) + "\n")
            out = io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(cli.main([*base, "--community-dir", tmp, "--resume", tmp]), 0)
            doc = json.loads(out.getvalue())
            rerun = next(t for t in doc["trials"] if t["trial_id"] == "t002")
            self.assertIn("Re-run of t001 as t002", rerun["retry_reason"])
            written = [json.loads(line) for line in ledger_path.read_text().splitlines() if line.strip()]
            stopped = next(r for r in written if r.get("event") == "RESULT" and r.get("trial_id") == "t001")
            self.assertEqual(stopped["status"], "STOPPED")

    def test_retry_keeps_saved_effects_and_out_of_bounds_in_rewritten_report(self):
        machine = make_probe()
        outcomes = [
            {"status": "OK", "tg_tps": 100.0, "pp_tps": 1500.0, "pp_by_depth": {"16384": 1500},
             "fixtures": "conv", "anomalies": ["Throughput varied by 40%."]},
            {"status": "OK", "tg_tps": 110.0, "pp_tps": 1500.0, "pp_by_depth": {"16384": 1500},
             "fixtures": "conv"},
        ]
        calls = []

        def measure(_bench, _model, config, _probe, uc, **kwargs):
            calls.append(config)
            outcome = dict(outcomes[len(calls) - 1])
            outcome["context"] = config.get("max_context", 8192)
            return outcome

        saved_analysis = {
            "factor": "kv",
            "level_means": {"int8": 120.0, "fp16": 80.0},
            "delta": 40.0,
            "best_level": "int8",
        }
        base = ["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                "--no-fit-prune", "--no-probe-ceiling"]
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "probe_system", return_value=machine),
            patch.object(cli, "run_bench_trial", side_effect=measure),
            patch.object(cli, "_validate_config", return_value=True),
        ):
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(cli.main([*base, "--max-runs", "1", "--community-dir", tmp,
                                           "--out", tmp]), 0)
            summary_path = Path(tmp) / "summary.json"
            summary = json.loads(summary_path.read_text())
            summary.update(analysis_use_case="single", effects=[saved_analysis], morris=[],
                           out_of_bounds={"max_context": [262144]})
            summary_path.write_text(json.dumps(summary))
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(cli.main([*base, "--community-dir", tmp, "--resume", tmp,
                                           "--retry-flagged", "--retry-trial", "t001"]), 0)
            report = (Path(tmp) / "report.html").read_text()
            self.assertIn("<h2>Estimated setting effects</h2>", report)
            self.assertIn("kv", report)
            self.assertIn("Out-of-bounds levels", report)
            self.assertIn("max_context: 262144", report)
            saved = json.loads(summary_path.read_text())
            self.assertEqual(saved["effects"], [saved_analysis])
            self.assertEqual(saved["out_of_bounds"], {"max_context": [262144]})
            self.assertEqual(saved["analysis_use_case"], "single")

    def test_rejected_config_preserves_existing_profile(self):
        with tempfile.TemporaryDirectory() as temp, patch.object(cli, "_validate_config", return_value=False):
            path = Path(temp) / "existing.json"
            path.write_text("previous")
            self.assertIsNone(cli._publish_config("engine", path, {}, "model", make_probe()))
            self.assertEqual(path.read_text(), "previous")
            self.assertEqual(list(Path(temp).iterdir()), [path])

    def test_live_validation_failure_is_not_success(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "probe_system", return_value=make_probe()),
            patch.object(cli, "run_bench_trial", return_value=dict(status="OK", tg_tps=100, context=16384)),
            patch.object(cli, "_validate_config", return_value=False) as validate,
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()),
        ):
            code = cli.main(["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                             "--no-fit-prune", "--out", tmp, "--community-dir", tmp])
            validate.assert_called_once()
            self.assertNotEqual(code, 0)
            for doc in [json.loads(output.getvalue()), json.loads((Path(tmp) / "summary.json").read_text())]:
                self.assertFalse(doc["valid"])
                self.assertIsNone(doc["config_path"])
                self.assertIsNone(doc["recommendation"])

    def test_auto_reference_requires_matching_hardware_and_workload(self):
        match = BaselineMatch(96, "test", "Test", "Q4", "int8", "1x GPU", "single",
                              500, 10000, "", decode_conv_tps=200, early_stop_eligible=True)
        baseline = BaselineSummary("Test", 1, top_matches=[match])
        candidate = dict(gpu_topology="single", max_context=262144, kv="int8")
        self.assertIs(cli._auto_reference(candidate, baseline, make_probe()), match)
        self.assertIs(cli._auto_reference(dict(max_context=262144, kv="int8"), baseline, make_probe()), match)
        for change in [dict(kv="fp16"), dict(gpu_topology="peer"), dict(max_context=16384)]:
            self.assertIsNone(cli._auto_reference(candidate | change, baseline, make_probe()))
        trial = dict(status="OK", fixtures="conv", tg_tps=180, pp_by_depth={"16384": 9000})
        self.assertTrue(cli._meets_reference(trial, match))
        self.assertFalse(cli._meets_reference(trial | {"anomalies": ["clock variation"]}, match))
        for change in [dict(status="OOM"), dict(fixtures="prose"), dict(tg_tps=120),
                       dict(pp_by_depth={"14336": 15000}), dict(pp_by_depth={"16384": 6000})]:
            self.assertFalse(cli._meets_reference(trial | change, match))
        match.similarity = 80
        self.assertIsNone(cli._auto_reference(candidate, baseline, make_probe()))

    def test_auto_stops_only_after_a_passing_local_measurement(self):
        match = BaselineMatch(96, "test", "Test", "Q4", "int8", "1x GPU", "single",
                              500, 1500, "", decode_conv_tps=100)
        with patch.object(cli, "_auto_reference", return_value=match), tempfile.TemporaryDirectory() as tmp:
            report = Path(tmp) / "auto.html"
            calls, doc = self.run_cli("--use-case", "auto", "--no-probe-ceiling", "--html", str(report))
            self.assertEqual(len(calls), 2)
            self.assertTrue(doc["trials"][1]["community_target_met"])
            self.assertIn("Goal: Auto", report.read_text(encoding="utf-8"))
            match.decode_conv_tps = 500
            calls, _ = self.run_cli("--use-case", "auto", "--no-probe-ceiling")
            self.assertEqual(len(calls), 3)

    def test_profile_port_conflict_and_override(self):
        with patch.object(cli.socket, "socket") as factory:
            sock = factory.return_value.__enter__.return_value
            sock.bind.side_effect = [OSError("busy"), None]
            sock.getsockname.return_value = ("127.0.0.1", 51234)
            self.assertEqual(cli._profile_port(), 51234)
            self.assertEqual([call.args[0] for call in sock.bind.call_args_list],
                             [("127.0.0.1", 8080), ("127.0.0.1", 0)])
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            port = listener.getsockname()[1]
            with self.assertRaises(OSError):
                cli._profile_port(port)
            self.assertNotEqual(cli._profile_port(), port)
        self.assertEqual(cli._profile_port(port), port)
        with tempfile.TemporaryDirectory() as tmp, patch.object(cli, "_validate_config", return_value=True):
            path = Path(tmp) / "profile.json"
            cli._publish_config("engine", path, {}, "model", make_probe(), port)
            self.assertEqual(json.loads(path.read_text())["server"]["port"], port)

    def test_vision_is_preserved_in_optimized_candidates(self):
        calls, _ = self.run_cli(vision=True)
        _, preview = self.run_cli(plan=True, vision=True)
        self.assertTrue(calls)
        self.assertEqual(preview["candidates"], calls)
        for cfg in calls:
            self.assertEqual(cfg["vision"], "dynamic")
            self.assertTrue(cfg["media_cache"])

    def test_vision_can_be_disabled(self):
        _, full = self.run_cli("--full", "--no-vision", plan=True, vision=True)
        self.assertNotIn("vision", full["anchor"])
        self.assertNotIn("media_cache", full["anchor"])
        with tempfile.TemporaryDirectory() as tmp:
            cfg = Path(tmp) / "profile.json"
            options = ["--no-vision", "--no-probe-ceiling", "--config-out", str(cfg)]
            calls, _ = self.run_cli(*options, vision=True)
            _, preview = self.run_cli(*options, plan=True, vision=True)
            self.assertTrue(calls)
            self.assertEqual(preview["candidates"], calls)
            for candidate in calls:
                self.assertNotIn("vision", candidate)
                self.assertNotIn("media_cache", candidate)
            saved = json.loads(cfg.read_text())["models"][0]
            self.assertNotIn("vision", saved)
            self.assertNotIn("media-cache", saved)
            saved_with_vision = Path(tmp) / "saved-vision.json"
            saved_with_vision.write_text(json.dumps({
                "version": 2,
                "models": [{"model": str(Path("test.basalt").resolve()), "gpu": "0",
                            "vision": "dynamic", "media-cache": True}],
                "engine": {},
            }))
            compare = ["--compare-config", str(saved_with_vision), "--no-vision", "--no-probe-ceiling",
                       "--config-out", str(Path(tmp) / "winner.json")]
            calls, result = self.run_cli(*compare, vision=True, rates=[100, 150])
            _, preview = self.run_cli(*compare, plan=True, vision=True)
            self.assertTrue(calls)
            self.assertEqual(preview["candidates"], calls)
            self.assertNotIn("vision", calls[0])
            self.assertNotIn("media_cache", calls[0])
            self.assertEqual(calls[1]["vision"], "dynamic")
            self.assertTrue(calls[1]["media_cache"])
            winner = json.loads(Path(result["config_path"]).read_text())["models"][0]
            self.assertEqual(winner["vision"], "dynamic")
            self.assertTrue(winner["media-cache"])
            self.assertIn("Vision dynamic", result["recommendation"]["reason"])
            _, close = self.run_cli(*compare, vision=True, rates=[100, 100.2])
            self.assertIn("Repeat the comparison", close["recommendation"]["reason"])

            compare.remove("--no-vision")
            compare[1] = str(cfg)
            calls, result = self.run_cli(*compare, vision=True, rates=[100, 150])
            self.assertEqual(calls[0]["vision"], "dynamic")
            self.assertNotIn("vision", calls[1])
            self.assertNotIn("media_cache", calls[1])
            self.assertIn("Vision off", result["recommendation"]["reason"])
            calls, instant = self.run_cli("--no-vision", "--instant-config", str(cfg), vision=True)
            self.assertEqual(calls, [])
            self.assertTrue(instant["valid"])
            self.assertNotIn("vision", instant["config"])
            self.assertNotIn("media_cache", instant["config"])
            saved = json.loads(cfg.read_text())["models"][0]
            self.assertNotIn("vision", saved)
            self.assertNotIn("media-cache", saved)

    def test_auto_preview_uses_the_same_start_as_execution(self):
        options = ["--use-case", "auto", "--no-probe-ceiling"]
        _, preview = self.run_cli(*options, plan=True)
        calls, outcome = self.run_cli(*options)
        self.assertEqual(preview["planned_configs"], len(calls))
        for factor in preview["factors"]:
            key = factor["name"]
            self.assertEqual(factor["sampled"], list(dict.fromkeys(c[key] for c in calls if key in c)))
        self.assertEqual(preview["anchor"], calls[0])
        self.assertEqual(preview["fixtures"], outcome["trials"][0]["fixtures"])

    def run_cli(self, *options, fail_first=False, plan=False, vision=False, rates=None, respond=None, expected=0):
        calls = []
        machine = make_probe()
        machine.pack.has_vision = vision

        def measure(_bench, _model, config, _probe, uc, **kwargs):
            calls.append(config)
            if respond is not None:
                return respond(config, len(calls) - 1, uc, **kwargs)
            if fail_first and len(calls) == 1:
                return {"status": "OOM", "tg_tps": 0.0}
            if uc.driver == "server":
                return {"status": "OK", "tg_tps": 100, "agg_tps": 210 + len(calls),
                        "gen_tokens": uc.gen_tokens, "valid_reps": kwargs["reps"],
                        "min_stream_tps": 95, "pp_tps": 0, "fixtures": uc.fixtures, "context": config["max_context"]}
            speed = 80 if config.get("source") == "stock" else 100 + len(calls)
            return {"status": "OK", "tg_tps": rates[len(calls) - 1] if rates else speed,
                    "valid_reps": kwargs["reps"],
                    "fixtures": uc.fixtures, "pp_by_depth": {"16384": 1500},
                    "pp_tps": 1500, "context": config.get("max_context", 8192)}

        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(cli, "probe_system", return_value=machine),
            patch.object(cli, "run_bench_trial", side_effect=measure),
            patch.object(cli, "run_server_trial", side_effect=measure),
            patch.object(cli, "_validate_config", return_value=True),
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()),
        ):
            result = cli.main(["test.basalt", "--json", "--plan-only" if plan else "--run",
                               "--quick", "--use-case", "single", "--no-fit-prune",
                               "--community-dir", tmp, "--out", tmp, *options])
            self.assertEqual(result, expected)
            doc = json.loads(output.getvalue())
            if not plan and not expected:
                self.assertTrue(Path(doc["config_path"]).is_file())
            return calls, doc

    def test_quick_auto_collects_first_and_two_warm_passes(self):
        _, plan = self.run_cli("--use-case", "auto", plan=True)
        _, doc = self.run_cli("--use-case", "auto", "--no-probe-ceiling")
        self.assertEqual(plan["repetitions"], 3)
        self.assertEqual([t["valid_reps"] for t in doc["trials"]], [3, 3, 3])
        _, explicit = self.run_cli("--use-case", "auto", "--reps", "1", plan=True)
        self.assertEqual(explicit["repetitions"], 1)

    def test_legacy_agent_resume_requires_fresh_benchmark(self):
        with tempfile.TemporaryDirectory() as tmp:
            _, result = self.run_cli("--out", tmp, "--use-case", "agents")
            self.assertEqual(result["trials"][0]["gen_tokens"], 128)
            path = Path(tmp) / "trials.jsonl"
            rows = [json.loads(line) for line in path.read_text().splitlines()]
            for row in rows:
                row.pop("gen_tokens", None)
                row.pop("identity", None)
            path.write_text("".join(json.dumps(row) + "\n" for row in rows))
            before = path.read_bytes()
            calls, resumed = self.run_cli("--resume", tmp, "--use-case", "agents", expected=2)
            self.assertFalse(calls)
            self.assertTrue(resumed["incompatible"])
            self.assertEqual(path.read_bytes(), before)

    def test_advanced_log_is_opt_in_and_appends_without_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "forge.log"
            self.run_cli("--out", tmp, plan=True)
            self.assertFalse(path.exists())
            for plan in (True, False):
                self.run_cli("--out", tmp, "--advanced-logging", plan=plan)
            raw = path.read_text(encoding="utf-8")
            events = [json.loads(line)["event"] for line in raw.splitlines()]
            self.assertEqual(events.count("start"), 2)
            self.assertEqual(events.count("exit"), 2)
            for kind in ("probe", "capacity", "plan", "trial_start", "trial_end", "selection"):
                self.assertIn(kind, events)
            self.assertNotIn("test.basalt", raw)
            self.assertNotIn(str(tmp), raw)
            self.assertNotIn("engine_flags", raw)

    def test_diagnostics_failure_does_not_interrupt_plan(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "forge.log").mkdir()
            _, doc = self.run_cli("--out", tmp, "--advanced-logging", plan=True)
            self.assertIn("anchor", doc)

    def test_auto_keeps_longer_context_at_three_percent_boundary(self):
        def pair(anchor, *_):
            return dict(anchor, max_context=16384), [dict(anchor, max_context=65536)], None

        with patch.object(cli, "_quick_plan", side_effect=pair), patch.object(cli, "_engine_default", return_value=None):
            for goal, rate, expected in (("auto", 97, 65536), ("auto", 96.99, 16384),
                                         ("max-context", 80, 65536)):
                with self.subTest(goal=goal, rate=rate):
                    calls, result = self.run_cli(
                        "--use-case", goal, "--no-probe-ceiling", rates=[100, rate, 90])
                    self.assertEqual(result["recommendation"]["selected_context"], expected)
                    if goal == "auto":
                        reason = result["recommendation"]["reason"]
                        self.assertIn("within 3%" if rate == 97 else "more than 3% slower", reason)
                        self.assertIn("65,536", reason)
                        self.assertIn("16,384", reason)
                    if goal == "auto" and rate < 97:
                        self.assertEqual(len(calls), 3)

    def test_auto_keeps_longer_context_within_pass_spread(self):
        def pair(anchor, *_):
            return dict(anchor, max_context=16384), [dict(anchor, max_context=65536)], None

        def respond(config, index, uc, **kwargs):
            return {"status": "OK", "tg_tps": 100 if index == 0 else 93,
                    "spread_pct": 14, "anomalies": [], "fixtures": uc.fixtures,
                    "pp_by_depth": {"16384": 1500}, "pp_tps": 1500,
                    "context": config["max_context"], "valid_reps": kwargs.get("reps", 3)}

        with patch.object(cli, "_quick_plan", side_effect=pair), patch.object(cli, "_engine_default", return_value=None):
            calls, result = self.run_cli("--use-case", "auto", "--no-probe-ceiling",
                                         respond=respond)
        self.assertEqual(len(calls), 2)
        self.assertEqual(result["recommendation"]["selected_context"], 65536)
        reason = result["recommendation"]["reason"]
        self.assertIn("within the measurement spread (14.0%)", reason)
        self.assertIn("7.0% slower", reason)

    def test_auto_rechecks_unstable_longer_context_before_falling_back(self):
        def pair(anchor, *_):
            return dict(anchor, max_context=16384), [dict(anchor, max_context=65536)], None

        def respond(config, index, uc, **kwargs):
            rates = [100, 93, 98]
            return {"status": "OK", "tg_tps": rates[index],
                    "spread_pct": 16 if index == 1 else 3,
                    "anomalies": ["Decode throughput varied by 16.0% across repetitions."] if index == 1 else [],
                    "fixtures": uc.fixtures, "pp_by_depth": {"16384": 1500}, "pp_tps": 1500,
                    "context": config["max_context"], "valid_reps": kwargs.get("reps", 3)}

        with patch.object(cli, "_quick_plan", side_effect=pair), patch.object(cli, "_engine_default", return_value=None):
            calls, result = self.run_cli("--use-case", "auto", "--no-probe-ceiling",
                                         respond=respond)
        self.assertEqual(len(calls), 3)
        self.assertEqual([c["max_context"] for c in calls], [16384, 65536, 65536])
        self.assertEqual(result["recommendation"]["selected_context"], 65536)
        self.assertIn("within 3%", result["recommendation"]["reason"])
        self.assertFalse(any(t.get("anomalies") for t in result["trials"] if t["trial_id"] == "t003"))

    def test_auto_tries_middle_context_when_longer_profile_really_slows(self):
        def pair(anchor, *_):
            return dict(anchor, max_context=16384), [dict(anchor, max_context=65536)], None

        def respond(config, index, uc, **kwargs):
            rates = [100, 90, 90, 99]
            return {"status": "OK", "tg_tps": rates[index],
                    "spread_pct": 16 if index == 1 else 3,
                    "anomalies": ["Decode throughput varied by 16.0% across repetitions."] if index == 1 else [],
                    "fixtures": uc.fixtures, "pp_by_depth": {"16384": 1500}, "pp_tps": 1500,
                    "context": config["max_context"], "valid_reps": kwargs.get("reps", 3)}

        with patch.object(cli, "_quick_plan", side_effect=pair), patch.object(cli, "_engine_default", return_value=None):
            calls, result = self.run_cli("--use-case", "auto", "--no-probe-ceiling",
                                         respond=respond)
        self.assertEqual([c["max_context"] for c in calls], [16384, 65536, 65536, 32768])
        self.assertEqual(result["recommendation"]["selected_context"], 32768)
        reason = result["recommendation"]["reason"]
        self.assertIn("32,768", reason)
        self.assertIn("65,536", reason)
        self.assertIn("more than 3% slower", reason)

    def test_fit_probe_does_not_replace_benchmarked_context(self):
        with patch.object(cli, "probe_context_ceiling", return_value={
            "ceiling_ctx": 501760, "recommended_ctx": 450560, "tg_tps": 50, "measured": True,
        }):
            _, result = self.run_cli("--probe-ceiling", "--pin", "max_context=16384")
        reason = result["recommendation"]["reason"]
        self.assertIn("fit probe reached 501,760", reason)
        self.assertIn("saved limit of 16,384", reason)
        with patch.object(cli, "probe_context_ceiling", return_value={
            "ceiling_ctx": 501760, "recommended_ctx": 501760, "measured": False,
        }):
            _, result = self.run_cli("--probe-ceiling", "--pin", "max_context=16384")
        self.assertNotIn("fit probe reached", result["recommendation"]["reason"])

    def test_explicit_int8_survives_preview_retry_and_publication(self):
        with tempfile.TemporaryDirectory() as tmp:
            cfg = Path(tmp) / "profile.json"
            report = Path(tmp) / "report.html"
            options = ["--min-kv", "int8", "--pin", "kv=int8", "--no-probe-ceiling",
                       "--config-out", str(cfg), "--html", str(report)]
            for goal in ("auto", "single", "max-context", "agents", "multi-user"):
                with self.subTest(goal=goal):
                    args = [*options, "--use-case", goal]
                    _, plan = self.run_cli(*args, plan=True)
                    calls, result = self.run_cli(*args, fail_first=True)
                    self.assertGreater(len(calls), 1)
                    for candidate in [plan["anchor"], *plan["candidates"], *calls]:
                        self.assertEqual(candidate["kv"], "int8")
                    saved = json.loads(cfg.read_text())["models"][0]
                    self.assertEqual(saved["kv"], "int8")
                    self.assertEqual(saved["max-context"], result["recommendation"]["selected_context"])
                    self.assertIn("kv=int8", report.read_text())
                    calls, instant = self.run_cli(*args, "--instant-config", str(cfg))
                    self.assertEqual(calls, [])
                    self.assertEqual(instant["config"]["kv"], "int8")
                    self.assertEqual(json.loads(cfg.read_text())["models"][0]["kv"], "int8")

    def test_retry_explains_flagged_trial_in_ledger_and_result(self):
        flagged = {"trial_id": "t000", "status": "OK", "anomalies": ["Throughput varied by 40%."]}
        written = []
        original = cli.TrialLedger._append

        def capture(ledger, payload):
            written.append(payload)
            original(ledger, payload)

        with patch.object(cli.TrialLedger, "get", return_value=flagged), patch.object(cli.TrialLedger, "_append", capture):
            self.run_cli()
        for event in ("PENDING", "RESULT"):
            row = next(r for r in written if r["event"] == event)
            self.assertIn("Re-measuring t000 as t001", row["retry_reason"])
            self.assertIn("40%", row["retry_reason"])

    def test_untested_pool_only_applies_to_server_goals(self):
        machine = make_probe()
        machine.valid_modes = ["pool"]
        for name in ("single", "max-context"):
            self.assertIn("no supported multi-GPU", cli._untested_placement(machine, USE_CASES[name]))
        for name in ("agents", "multi-user"):
            self.assertIn("Pool mode", cli._untested_placement(machine, USE_CASES[name]))
        machine.valid_modes.append("peer")
        self.assertIn("No second GPU", cli._untested_placement(machine, USE_CASES["single"]))

    def test_unsupported_peer_preview_is_actionable_without_trials(self):
        machine = make_probe()
        machine.valid_modes = []
        machine.mode_plans["peer"] = {"error": "gpu-mode peer: it runs on one card"}
        with patch.object(cli, "probe_system", return_value=machine), contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(cli.main(["test.basalt", "--json", "--plan-only", "--quick", "--use-case",
                                       "single", "--isolate", "gpu"]), 0)
        result = json.loads(output.getvalue())
        self.assertEqual(result["planned_configs"], 0)
        self.assertIn("peer", result["blocked"])
        self.assertIn("it runs on one card. Choose No comparison.", result["blocked"])
        self.assertNotIn("Auto GPU mode", result["blocked"])
        self.assertFalse(result["placement_support"]["peer"])
        self.assertFalse(result["valid"])
        self.assertNotIn("anchor", result)
        with patch.object(probe, "_run_cmd", return_value=(124, "", "timed out")):
            machine.mode_plans["peer"] = probe._run_gpu_plan("basalt", Path("test.basalt"), [])
        with patch.object(cli, "probe_system", return_value=machine), contextlib.redirect_stdout(io.StringIO()) as output:
            cli.main(["test.basalt", "--json", "--plan-only", "--quick", "--use-case", "single", "--isolate", "gpu"])
        result = json.loads(output.getvalue())
        self.assertNotIn("peer", result["placement_support"])
        self.assertIn("Retry", result["blocked"])

    def test_comparison_device_pin_matches_visible_card(self):
        machine = make_probe()
        cfg = dict(gpu_topology="single", kv="int8", max_context=4096)
        doc = cli.config_to_basalt_config(cfg, "test.basalt", machine)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "profile.json"
            path.write_text(json.dumps(doc))
            device = int(doc["models"][0]["gpu"])
            cli._comparison_candidate(path, "test.basalt", cfg, machine, {"gpu_device": device})
            with self.assertRaisesRegex(ValueError, "gpu_device"):
                cli._comparison_candidate(path, "test.basalt", cfg, machine, {"gpu_device": device + 1})

    def test_saved_profile_comparison_matches_preview_and_preserves_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "saved.json"
            source = json.dumps({"version": 2, "models": [{"model": str(Path("test.basalt").resolve()),
                                "gpu": "0,1", "gpu-mode": "peer", "gpu-share": "4,1",
                                "max-context": 1048576, "kv": "int8"}],
                                "engine": {"ram-reserve-mib": 12288, "vram-reserve-mib": 500}})
            path.write_text(source)
            options = ["--compare-config", str(path), "--max-ctx", "4096", "--reps", "3"]
            _, preview = self.run_cli(*options, plan=True)
            calls, doc = self.run_cli(*options, "--config-out", str(Path(tmp) / "winner.json"),
                                      rates=[100, 105, 101, 105, 106, 100])
            self.assertEqual(preview["candidates"], calls[:2])
            self.assertEqual([c["gpu_topology"] for c in calls[2:]], ["single", "peer", "peer", "single"])
            self.assertEqual({c["max_context"] for c in calls}, {4096})
            self.assertEqual({c["ram_reserve_mib"] for c in calls}, {12288})
            self.assertIn("Saved profile selected", doc["recommendation"]["reason"])
            self.assertIn("repetitions per profile: 3", doc["recommendation"]["reason"])
            self.assertEqual(json.loads(Path(doc["config_path"]).read_text())["engine"]["vram-reserve-mib"], 500)
            self.assertEqual(path.read_text(), source)
            with self.assertRaisesRegex(ValueError, "selected model"):
                cli._comparison_candidate(path, "another.basalt", calls[0], make_probe(), {})
            with self.assertRaises(SystemExit):
                self.run_cli(*options, "--config-out", str(path))
            self.assertEqual(path.read_text(), source)
            invalid = json.loads(source)
            invalid["engine"]["unknown-setting"] = 3
            path.write_text(json.dumps(invalid))
            with self.assertRaisesRegex(ValueError, "cannot reproduce"):
                cli._comparison_candidate(path, "test.basalt", calls[0], make_probe(), {})

    def test_plan_matches_quick_pair_and_failed_anchor_retries(self):
        _, plan = self.run_cli(plan=True)
        calls, doc = self.run_cli()
        self.assertEqual(plan["planned_configs"], 3)
        self.assertEqual(plan["fixtures"], "conv")
        self.assertEqual(plan["anchor"], calls[0])
        for option in (["--exhaustive"], ["--reps", "2"], ["--full"]):
            _, wider = self.run_cli(*option, plan=True)
            self.assertEqual(wider["fixtures"], "conv,struct,prose")
        self.assertEqual(len(calls), 3)
        self.assertEqual(len(doc["trials"]), 3)
        self.assertEqual(calls[0]["source"], "stock")
        self.assertNotEqual(calls[1], calls[2])
        calls, doc = self.run_cli(fail_first=True)
        self.assertEqual(len(calls), 3)
        self.assertEqual([t["status"] for t in doc["trials"]], ["OOM", "OK", "OK"])

    def test_stock_close_run_rechecks_in_reverse_and_keeps_stock(self):
        with tempfile.TemporaryDirectory() as tmp:
            calls, outcome = self.run_cli("--out", tmp, rates=[100, 102, 90, 101, 100])
            rows = cli.TrialLedger(tmp).all_results()
            self.assertEqual([r["trial_id"] for r in rows if r.get("retest_pair") == "t004"],
                             ["t004", "t005"])
        self.assertEqual(calls[3:], [calls[1], calls[0]])
        self.assertEqual(outcome["recommendation"]["trial_id"], "t005")
        self.assertIn("Basalt defaults", outcome["recommendation"]["reason"])
        calls, outcome = self.run_cli("--max-runs", "3", rates=[100, 102, 90])
        self.assertEqual(len(calls), 3)
        self.assertEqual(outcome["recommendation"]["trial_id"], "t001")

    def test_retest_stock_failure_preserves_both_originals(self):
        def measure(cfg, index, uc, **kwargs):
            if index == 4:
                return dict(status="OOM", tg_tps=0)
            return dict(status="OK", tg_tps=[100, 102, 90, 103][index], context=8192,
                        fixtures=uc.fixtures, valid_reps=3, pp_tps=100)
        _, doc = self.run_cli(respond=measure)
        self.assertEqual(doc["recommendation"]["trial_id"], "t004")
        self.assertEqual(len({row["config_key"] for row in doc["trials"]}), 5)

    def test_incomplete_stock_service_cannot_win(self):
        def measure(cfg, index, uc, **kwargs):
            return dict(status="OK", tg_tps=100, agg_tps=200, context=8192, valid_reps=3,
                        fixtures=uc.fixtures, pp_tps=0, service=dict(failed=int(index == 0),
                        within_targets=1, attempted=2, unstarted=0, goodput_rps=2 if index == 0 else 1,
                        median_latency_ms=50))
        _, doc = self.run_cli("--workload", "service", respond=measure)
        self.assertNotEqual(doc["recommendation"]["trial_id"], "t001")

    def test_resume_can_reuse_stock_in_last_slot(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(cli.time, "time_ns", return_value=42):
            self.run_cli("--out", tmp, "--community-dir", tmp, rates=[150, 100, 90])
            calls, doc = self.run_cli("--resume", tmp, "--community-dir", tmp, "--max-runs", "1")
            self.assertLessEqual(len(calls), 1)
            self.assertEqual(doc["recommendation"]["trial_id"], "t001")

    def test_server_resume_separates_python_environments(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(cli.time, "time_ns", return_value=42):
            options = ["--community-dir", tmp, "--use-case", "agents", "--max-runs", "3"]
            def measure(cfg, index, uc, **kwargs):
                return dict(status="OK", tg_tps=100, agg_tps=210 + 20 * index, prompt_target=4096,
                            gen_tokens=128, valid_reps=3, fixtures=uc.fixtures, context=8192, pp_tps=0)
            self.run_cli("--out", tmp, *options, respond=measure)
            calls, _ = self.run_cli("--resume", tmp, *options, respond=measure)
            self.assertFalse(calls)
            with patch.object(cli.sys, "executable", "/another/venv/python"):
                calls, doc = self.run_cli("--resume", tmp, *options, respond=measure, expected=2)
            self.assertFalse(calls)
            self.assertTrue(doc["incompatible"])

    def test_stock_preserves_multi_user_anchor_context(self):
        def limit(probe, cfg, parallel, cap):
            return 65536 if cfg.get("kv") else 32768
        with patch.object(cli, "shared_context", side_effect=limit):
            calls, _ = self.run_cli("--use-case", "multi-user", "--max-runs", "2")
        self.assertEqual([cfg["max_context"] for cfg in calls], [65536, 65536])

    def test_placement_loads_consume_retest_budget(self):
        def pair(anchor, *_):
            single = dict(anchor, gpu_topology="single", max_context=4096)
            return single, [dict(single, gpu_topology="peer")], None
        with patch.object(cli, "_quick_plan", side_effect=pair):
            calls, doc = self.run_cli("--max-runs", "7", rates=[100, 101, 110, 100, 101, 101, 100])
        self.assertEqual(len(calls), 7)
        self.assertFalse(doc["trials"][2]["gpu_confirmation"]["confirmed"])

    def test_all_goals_share_one_run_budget(self):
        for limit in (1, 3, 4):
            with self.subTest(limit=limit):
                calls, outcome = self.run_cli("--use-case", "all", "--max-runs", str(limit),
                                              "--no-probe-ceiling")
                self.assertEqual(len(calls), limit)
                self.assertIn(outcome["recommendation"]["trial_id"],
                              [row["trial_id"] for row in outcome["trials"]])

    def test_server_python_error_prevents_launch(self):
        machine = make_probe()
        machine.hardware.python_error = "missing pypdf"
        with (patch.object(cli, "probe_system", return_value=machine),
              patch.object(cli, "run_server_trial") as run,
              contextlib.redirect_stderr(io.StringIO()) as errors,
              contextlib.redirect_stdout(io.StringIO()), self.assertRaises(SystemExit)):
            cli.main(["test.basalt", "--json", "--run", "--quick", "--workload", "chat"])
        self.assertIn("missing pypdf", errors.getvalue())
        run.assert_not_called()

    def test_controlled_gpu_pair_matches_plan_and_only_changes_placement(self):
        options = ["--workload", "prose", "--isolate", "gpu"]
        _, plan = self.run_cli(*options, plan=True)
        calls, doc = self.run_cli(*options)
        self.assertEqual(plan["candidates"], calls[:2])
        self.assertEqual(plan["repetitions"], 3)
        self.assertIn("4 loads", plan["placement_check"])
        self.assertEqual(plan["fixtures"], "prose")
        self.assertEqual([c["gpu_topology"] for c in calls], ["single", "peer", "peer", "single"])
        self.assertEqual(calls[:2], calls[2:][::-1])
        self.assertEqual(*[{k:v for k,v in c.items() if k not in ("gpu_topology", "gpu_share")} for c in calls[:2]])
        self.assertIn("+0.99%", doc["recommendation"]["reason"])
        self.assertEqual(doc["recommendation"]["trial_id"], "t001")
        self.assertIn("did not exceed 3%", doc["recommendation"]["reason"])
        with self.assertRaises(SystemExit):
            self.run_cli(*options, "--pin", "gpu_topology=peer")

    def test_gpu_preference_applies_to_saved_config_and_context_tiebreak(self):
        with tempfile.TemporaryDirectory() as tmp:
            for speed, winner in ((99, "single"), (103, "single"), (103.01, "peer")):
                with self.subTest(speed=speed):
                    path = Path(tmp) / "winner.json"
                    _, doc = self.run_cli("--isolate", "gpu", "--config-out", str(path), rates=[100, speed, speed, 100])
                    saved = json.loads(path.read_text())["models"][0]
                    self.assertEqual(saved.get("gpu-mode", "single"), winner)
                    self.assertEqual(doc["recommendation"]["trial_id"], "t001" if winner == "single" else "t002")

        def pair(anchor, *_):
            return (dict(anchor, gpu_topology="single", max_context=16384),
                    [dict(anchor, gpu_topology="split", max_context=65536)], None)
        with patch.object(cli, "_quick_plan", side_effect=pair), patch.object(cli, "_engine_default", return_value=None):
            _, doc = self.run_cli("--no-probe-ceiling", rates=[100, 102])
            self.assertEqual(doc["recommendation"]["selected_context"], 16384)

    def test_workload_selection_uses_eligible_measurements(self):
        fast = dict(agg_tps=210, ttft_ms=210, headroom_mib=15, pp_by_depth={"8192": 500, "16384": 900},
                    answers=[dict(status="failed")], service=dict(failed=0, unstarted=0, goodput_rps=1,
                    followup_ms=205, followup_cache_pct=25, median_latency_ms=233))
        slow = dict(agg_tps=190, ttft_ms=130, headroom_mib=50, pp_by_depth={"8192": 600},
                    answers=[dict(status="passed")], service=dict(failed=0, unstarted=0, goodput_rps=2,
                    followup_ms=180, followup_cache_pct=15, median_latency_ms=270))
        for name in ("quality", "chat", "service", "followup", "memory", "prefill", "coding", "throughput"):
            winner, _ = cli.workload_pick([fast, slow], "agg_tps", name, fast)
            self.assertIs(winner, fast if name in ("coding", "throughput") else slow, name)
        slow["service"]["failed"] = 1
        self.assertIs(cli.workload_pick([fast, slow], "agg_tps", "service", fast)[0], fast)

    def test_selected_metric_reports_prefill_depth_and_followup_latency(self):
        prefill = dict(
            trial("t004", tg=771.0, pp=26983.8, ctx=65536, config={"kv": "int8", "max_context": 65536}),
            pp_by_depth={"16384": 26983.8, "32768": 26800.0, "65536": 26636.1},
            use_case="max-context", fixtures="conv,struct",
        )
        result = cli.describe_selection(
            prefill, make_probe(), BaselineSummary("model", 0), "",
            candidates=[prefill], objective="tg_tps", workload="prefill",
        )
        self.assertEqual(result["metric_label"], "Prefill @ 65,536 tokens")
        self.assertEqual(result["metric_text"], "26,636.1 t/s")
        self.assertEqual(result["metric_depth"], 65536)
        followup = dict(
            trial("t010", tg=90.0, pp=0.0, ctx=16384, config={"kv": "int8"}),
            agg_tps=646.14, ttft_ms=736.1,
            service={"followup_ms": 558.6, "followup_cache_pct": 75.0, "goodput_rps": 1.0,
                     "failed": 0, "unstarted": 0, "within_targets": 4, "attempted": 4,
                     "median_latency_ms": 700.0},
            use_case="agents", fixtures="conversation",
        )
        result = cli.describe_selection(
            followup, make_probe(), BaselineSummary("model", 0), "",
            candidates=[followup], objective="agg_tps", workload="followup",
        )
        self.assertEqual(result["metric_label"], "Median follow-up")
        self.assertEqual(result["metric_text"], "558.6 ms")

    def test_close_finish_note_uses_measured_spread_and_repeat_reversal(self):
        best = dict(
            trial("t004", tg=771.64, pp=0.0, ctx=1048576, config={"kv": "int8", "suffix_draft": 5}),
            use_case="single", fixtures="conv,struct,prose", spread_pct=0.9,
            valid_reps=3, repeat_tg_tps=771.71, first_tg_tps=771.5,
        )
        other = dict(
            trial("t001", tg=771.11, pp=0.0, ctx=1048576, config={"kv": "int8", "suffix_draft": 3}),
            use_case="single", fixtures="conv,struct,prose", spread_pct=0.8,
            valid_reps=3, repeat_tg_tps=772.52, first_tg_tps=770.0,
        )
        result = cli.describe_selection(
            best, make_probe(1048576), BaselineSummary("model", 0), "",
            candidates=[best, other], objective="tg_tps",
        )
        self.assertEqual(result["confidence"], "High")
        self.assertIn("Close finish", result["close_note"])
        self.assertIn("Both profiles measured consistently", result["close_note"])
        self.assertIn("variation between passes (0.9%)", result["close_note"])
        self.assertIn("repeat medians reverse", result["close_note"])

    def test_gpu_repeat_must_win_in_both_orders(self):
        calls, doc = self.run_cli("--isolate", "gpu", rates=[100, 111, 104, 102])
        self.assertEqual(len(calls), 4)
        self.assertEqual(doc["recommendation"]["trial_id"], "t001")
        self.assertIn("+1.96%", doc["recommendation"]["reason"])
        view = cli.build_result_view(doc["trials"], "tg_tps", probe=make_probe())
        notes = view["trial_notes"]["t002"]
        self.assertTrue(any("Placement check in load order" in n["text"] for n in notes))
        self.assertFalse(doc["trials"][1]["gpu_confirmation"]["confirmed"])
        calls, doc = self.run_cli("--isolate", "gpu", "--max-runs", "3", rates=[100, 110])
        self.assertEqual(len(calls), 2)
        self.assertIn("run limit", doc["recommendation"]["reason"])
        self.assertEqual(doc["recommendation"]["trial_id"], "t001")

    def test_server_confirmation_rejects_invalid_or_mismatched_loads(self):
        uc = USE_CASES["agents"]
        wave = dict(phase="cold", tokens=256, prompt_min=4091, prompt_max=4091, cache_hit_pct=37.8,
                    agg_tps=110)
        first = dict(trial_id="t001", config=dict(gpu_topology="single", max_context=8192),
                     context=8192, agg_tps=100, tg_tps=220, valid_reps=3, status="OK",
                     streams_total=2, gen_tokens=128, waves=[wave] * 3)
        second = dict(first, trial_id="t002", agg_tps=110, tg_tps=140,
                      config=dict(first["config"], gpu_topology="peer"))
        def repeat(**updates):
            results = iter([dict(second, **updates), first])
            with contextlib.redirect_stderr(io.StringIO()):
                return cli._confirm_placement(first, second, uc, make_probe(), lambda *_: next(results),
                                              None, 3, 2, True)
        self.assertTrue(repeat()["confirmed"])  # Aggregate throughput drives the agents decision.
        extended = [dict(wave, agg_tps=speed) for speed in (98, 102, 110, 110, 110)]
        check = repeat(valid_reps=5, waves=extended)
        self.assertEqual(check["runs"][2]["rate"], 102)
        self.assertFalse(check["confirmed"])
        self.assertTrue(repeat(valid_reps=5, waves=[wave] * 5)["confirmed"])
        for changes in (dict(anomalies=["noisy"]), dict(status="TIMEOUT"), dict(valid_reps=1),
                        dict(cached=True), dict(context=16384), dict(streams_total=1),
                        dict(waves=[dict(wave, cache_hit_pct=98)] * 3),
                        dict(waves=[dict(wave, prompt_min=3000)] * 3)):
            with self.subTest(changes=changes):
                evidence = repeat(**changes)
                self.assertFalse(evidence["confirmed"])
                self.assertIn("inconclusive", evidence["reason"])
        fit = SimpleNamespace(check=lambda cfg: FitVerdict(ok=False, verdict="no"))
        evidence = cli._confirm_placement(first, second, uc, make_probe(), self.fail, fit, 3, 2, True)
        self.assertFalse(evidence["confirmed"])
        self.assertIn("fit check", evidence["reason"])

    def test_single_pass_and_unmatched_context_need_fresh_pair(self):
        def pair(anchor, *_):
            return (dict(anchor, gpu_topology="single", max_context=16384, spec=0),
                    [dict(anchor, gpu_topology="peer", max_context=8192, spec=4)], None)
        with patch.object(cli, "_quick_plan", side_effect=pair), patch.object(cli, "_engine_default", return_value=None):
            calls, doc = self.run_cli("--no-probe-ceiling", rates=[100, 110, 102, 111, 112, 104])
        self.assertEqual(len(calls), 6)
        self.assertEqual({c["max_context"] for c in calls[2:]}, {8192})
        self.assertEqual({c["spec"] for c in calls[2:]}, {4})
        evidence = doc["trials"][1]["gpu_confirmation"]
        self.assertTrue(evidence["confirmed"])
        self.assertEqual([r["valid_reps"] for r in evidence["runs"]], [3] * 4)
        self.assertEqual(doc["recommendation"]["trial_id"], "t002")

    def test_gpu_preference_replays_dual_card_agents_trials(self):
        machine = make_probe()
        rows = [dict(trial(mode, tg=1000 - rate, config={"gpu_topology": mode}), agg_tps=rate)
                for mode, rate in (("single", 563.11), ("peer", 566.97), ("split", 296.37))]
        picks = select_picks(rows, "agg_tps", probe=machine)
        self.assertEqual(picks["fastest"]["trial_id"], "peer")
        self.assertEqual(picks["balanced"]["trial_id"], "single")
        for mode in ("peer", "split", "pool"):
            other = dict(rows[1], config={"gpu_topology": mode}, agg_tps=600)
            for noisy in (False, True):
                other["anomalies"] = ["Unstable"] if noisy else []
                eligible, note = cli.profile_candidates([rows[0], other], machine, "agg_tps")
                self.assertNotIn(other, eligible)
                self.assertIn("total t/s", note)
        machine.gpu_plan["memory"]["verdict"] = "ram"
        self.assertEqual(cli.profile_candidates(rows, machine, "agg_tps")[0], rows)
        rows[0]["fit_verdict"] = "fits"
        self.assertEqual(cli.profile_candidates(rows, machine, "agg_tps")[0], [rows[0]])
        rows[0]["fit_verdict"] = "ram"
        self.assertEqual(cli.profile_candidates(rows, make_probe(), "agg_tps")[0], rows)
        self.assertEqual(cli.profile_candidates(rows[1:], make_probe(), "agg_tps")[0], rows[1:])

    def test_single_card_anchor_precedes_community_placement_unless_pinned(self):
        machine = make_probe()
        baseline = BaselineSummary("model", 0)
        baseline.anchor_config["gpu_topology"] = "peer"
        factors = [cli.Factor("gpu_topology", ["peer", "single"])]
        for pins, mode in (({}, "single"), ({"gpu_topology": "peer"}, "peer")):
            cfg = cli._build_anchor(factors, pins, baseline, {}, machine, USE_CASES["agents"], 8192)
            self.assertEqual(cfg["gpu_topology"], mode)

    def test_refinement_changes_one_setting_and_keeps_only_improvements(self):
        from tools.optimize.doe import MainEffect
        base = {"status":"OK", "trial_id":"t001", "tg_tps":100, "context":32768,
                "config":{"spec":8, "max_context":32768, "kv":"int8"}}
        effects = [MainEffect("max_context", {}, 100, 65536), MainEffect("spec", {}, 40, 6),
                   MainEffect("kv", {}, 12, "fp16")]
        for rate in (80, 110):
            def measure(cfg):
                return dict(base, trial_id="t002", tg_tps=rate, config=cfg)
            checks = cli._refine_one_at_a_time([base], effects, "tg_tps", measure, 2)
            self.assertEqual(checks[0]["config"], dict(base["config"], spec=6))
            self.assertEqual(checks[1]["config"], dict(base["config"], kv="fp16", spec=6 if rate > 100 else 8))
            self.assertEqual(len(cli._refine_one_at_a_time([base], effects, "tg_tps", measure, 1)), 1)

    def test_reference_requires_exact_workload_quant_kv_and_placement(self):
        machine = make_probe()
        match = BaselineMatch(98, "test", "Test", machine.pack.quant, "int8", "GPU", "single",
                              900, 5000, "", decode_conv_tps=400, decode_struct_tps=1100,
                              early_stop_eligible=True)
        baseline = BaselineSummary("Test", 1, top_matches=[match])
        cfg = {"kv": "int8", "gpu_topology": "single"}
        def reference(workload, **changes):
            return cli.comparable_reference(baseline, machine, cfg | changes, workload)
        self.assertEqual(reference("conv")["decode_tps"], 400)
        self.assertEqual(reference("struct")["decode_tps"], 1100)
        self.assertIsNone(reference("coding"))
        self.assertIsNone(reference("conv,struct"))
        self.assertIsNone(reference("conv", kv="fp16"))
        self.assertIsNone(reference("conv", gpu_topology="peer"))
        match.quant = "other"
        self.assertIsNone(reference("conv"))

    def test_small_context_cap_is_applied_to_anchor_and_alternatives(self):
        calls, _ = self.run_cli("--max-ctx", "4096")
        self.assertEqual([cfg["max_context"] for cfg in calls], [4096, 4096, 4096])

    def test_sweep_controls_are_respected(self):
        calls, _ = self.run_cli("--max-runs", "1")
        self.assertEqual(len(calls), 1)
        for options in (["--exhaustive"], ["--target-tps", "900"], ["--confirm"],
                        ["--factor", "spec=4,6"]):
            with self.subTest(options=options):
                calls, _ = self.run_cli(*options)
                self.assertGreater(len(calls), 2)

    def test_comparison_ignores_inactive_peer_flags_and_prefers_context(self):
        anchor = {"gpu_topology": "single", "max_context": 16384}
        choices = [dict(anchor, peer_exclusive=True), dict(anchor, spec=6),
                   dict(anchor, max_context=131072)]
        self.assertEqual(cli._quick_candidates(anchor, choices, make_probe(), USE_CASES["single"]),
                         [choices[2], choices[1]])

    def test_quick_extends_draft_and_compares_partial_gpu_residency(self):
        p = make_probe()
        p.gpu_plan["memory"]["largest_context"]["nvfp4"] = {"starts": 262144, "fits": 131072}
        anchor = dict(gpu_topology="single", max_context=16384, drafter="dflash2", spec=8,
                      suffix_draft=3, kv="int8", ple_io="ram")
        long = dict(anchor, max_context=262144, spec=0, drafter="mtp", suffix_draft=5, ple_io="direct")
        args = SimpleNamespace(isolate="", compare_config="", use_case="single", workload="auto")
        shares = {"int8": .377, "nvfp4": .8122}
        fit = SimpleNamespace(check=lambda c: FitVerdict(ok=True, verdict="ram",
                                                          experts_on_gpu_share=shares[c["kv"]]))
        def choose(levels):
            _, choices, _ = cli._quick_plan(anchor, [long], p, USE_CASES["single"], None, args, fit, levels)
            return choices[0]
        expected = dict(anchor, max_context=262144, ple_io="direct")
        self.assertEqual(choose(["int8", "nvfp4"]), dict(expected, kv="nvfp4"))
        self.assertEqual(choose(["int8"]), expected)
        for share in (None, .377, .1):
            shares["nvfp4"] = share
            self.assertEqual(choose(["int8", "nvfp4"]), expected)
        self.assertEqual(long["spec"], 0)

    def test_long_context_retains_recommended_draft_strategy(self):
        anchor = dict(gpu_topology="single", max_context=16384, drafter="dflash2", spec=8)
        longer = dict(anchor, max_context=131072)
        choices = [dict(longer, drafter="mtp", spec=4), dict(longer, spec=4), longer]
        ranked = cli._quick_candidates(anchor, choices, make_probe(), USE_CASES["single"])
        self.assertEqual(ranked[0], longer)


class PrefillClampTests(unittest.TestCase):
    def test_prefill_warning_includes_both_passes(self):
        results = []
        for rep, rate in enumerate((5036, 9646, 70000), 1):
            results.extend([
                {"repetition": rep, "test": "pp14336", "engine_tok_s": rate, "prompt_tokens": 14336},
                {"repetition": rep, "test": "tg conv", "tokens": 100, "decode_ms": 1000},
            ])
        with patch("tools.optimize.drivers.subprocess.run") as run:
            run.return_value = subprocess.CompletedProcess([], 0, json.dumps({"results": results}), "")
            trial = run_bench_trial("bench", "test.basalt", {"max_context": 16384},
                                    make_probe(), USE_CASES["single"], reps=2)
        self.assertEqual(trial["pp_tps"], 7341)
        self.assertNotIn("repeat_pp_by_depth", trial)
        self.assertTrue(any("Rejected 1 prefill" in s for s in trial["anomalies"]))
        self.assertFalse(any("70,000" in s for s in trial["anomalies"]))
        self.assertTrue(any("14,336 tokens varied" in s and "5,036.0, 9,646.0 t/s" in s
                            for s in trial["anomalies"]))

    def test_ceiling_distinguishes_configured_limit_from_measured_fit(self) -> None:
        machine = make_probe()
        with patch("tools.optimize.drivers.run_bench_trial") as bench:
            configured = probe_context_ceiling(
                "bench", "model", {"kv": "fp16", "max_context": 262144},
                machine, USE_CASES["max-context"],
            )
            bench.assert_not_called()
        self.assertFalse(configured["measured"])
        self.assertEqual(configured["ceiling_ctx"], 262144)

        with patch("tools.optimize.drivers.run_bench_trial", return_value={"status": "OK", "tg_tps": 42.0}):
            measured = probe_context_ceiling(
                "bench", "model", {"kv": "fp16", "max_context": 65536},
                machine, USE_CASES["max-context"],
            )
        self.assertTrue(measured["measured"])
        self.assertEqual(measured["tg_tps"], 42.0)

    def test_max_context_trial_reserves_prompt_headroom(self) -> None:
        # Regression: 65,536 context previously asked for a 65,024-token
        # prefill, and the bench prompt template pushed it past the slot.
        self.assertEqual(
            clamped_prefill_depths(USE_CASES["max-context"], 65536),
            [16384, 32768, 63488],
        )
        self.assertEqual(
            clamped_prefill_depths(USE_CASES["max-context"], 262144),
            [16384, 32768, 65536],
        )
        self.assertEqual(clamped_prefill_depths(USE_CASES["single"], 16384), [14336])

    def test_clamped_depths_always_leave_context_margin(self) -> None:
        for use_case in USE_CASES.values():
            for ctx in (4096, 16384, 65536, 131072, 262144):
                for depth in clamped_prefill_depths(use_case, ctx):
                    self.assertGreaterEqual(depth, 512)
                    self.assertLessEqual(depth + 2048, ctx)

    def test_streaming_progress_preserves_json_and_tracks_both_depths(self):
        from tools.optimize.drivers import _live_bench
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stderr(io.StringIO()) as output:
            program = Path(tmp) / "bench.py"
            program.write_text("""import sys
print("basalt-bench: loading 54 / 121 GiB (44%)", file=sys.stderr)
print("  run 1 conv    61.8 tok/s, 756 tokens", file=sys.stderr)
print("  run 1 pp32768 30845 tokens, 3141 t/s engine, 3123 t/s wall", file=sys.stderr)
print("  run 1 pp65536 61665 tokens, 3763 t/s engine, 3756 t/s wall", file=sys.stderr)
print('{"results": []}')
""")
            result = _live_bench([sys.executable, str(program)], 10, "t001", 67584)
        self.assertEqual(json.loads(result.stdout), {"results": []})
        self.assertIn("Loading model 44%", output.getvalue())
        self.assertIn("tg=61.80 pp=3763.00", output.getvalue())
        self.assertIn('depths={"32768":3141.0,"65536":3763.0}', output.getvalue())
        self.assertIn("3756 t/s wall", result.stderr)

    def test_first_and_repeat_rates_do_not_depend_on_row_order(self):
        rows = [{"repetition": i, "test": "tg conv", "tokens": n, "decode_ms": 1000}
                for i, n in [(2, 80), (1, 50), (3, 90)]]
        rows.extend({"repetition": i, "test": "pp16384", "engine_tok_s": n, "prompt_tokens": 16384}
                    for i, n in [(2, 40900), (1, 31000), (3, 40700)])
        with patch("tools.optimize.drivers.subprocess.run") as run:
            run.return_value = subprocess.CompletedProcess([], 0, json.dumps({"results": rows}), "")
            result = run_bench_trial("bench", "model", {}, make_probe(), USE_CASES["single"], reps=3)
        self.assertEqual(result["first_tg_tps"], 50)
        self.assertEqual(result["repeat_tg_tps"], 85)
        self.assertEqual(result["tg_tps"], 80)
        self.assertEqual(result["first_pp_by_depth"], {"16384": 31000})
        self.assertEqual(result["repeat_pp_by_depth"], {"16384": 40800})
        self.assertEqual(result["pp_tps"], 40700)
        self.assertFalse(any("Prefill" in note for note in result["anomalies"]))

    def test_bench_command_uses_clamped_depths(self) -> None:
        stdout = json.dumps({"engine_info": {"spill_bytes": "52409671680", "spill_experts": "4720"},
                             "results": [
            {"repetition": 1, "test": "pp16384", "engine_tok_s": 1000.0,
             "prompt_tokens": 16000, "wall_s": 16.0},
            {"repetition": 1, "test": "tg conv", "tokens": 100, "decode_ms": 1000.0},
        ]})
        with patch("tools.optimize.drivers.subprocess.run") as run:
            run.return_value = subprocess.CompletedProcess([], 0, stdout, "")
            cfg = {
                "gpu_topology": "single",
                "kv": "fp16",
                "max_context": 65536,
                "spec": 4,
                "suffix_draft": 0,
                "vram_reserve_mib": 300,
                "ple_io": "ram",
                "prefill_cpu_share": 0.0,
                "prefill": "auto",
                "pool_affinity": "auto",
                "adapt_every": 4,
                "adapt_swaps": 96,
            }
            result = run_bench_trial(
                "fake-bench",
                "/tmp/test.basalt",
                cfg,
                make_probe(),
                USE_CASES["max-context"],
                timeout_s=10,
            )
            self.assertEqual(result["status"], "OK")
            self.assertEqual(result["spill_bytes"], 52409671680)
            self.assertEqual(result["spill_experts"], 4720)
            self.assertIn("Missing 1 of 1 prefill measurements at 63,488 tokens.", result["anomalies"])
            args = run.call_args.args[0]
            self.assertEqual(args[args.index("-p") + 1], "16384,32768,63488")
            self.assertIn("--max-context", args)
            self.assertEqual(args[args.index("--max-context") + 1], "65536")
            self.assertEqual(result["fixtures"], "conv,struct")
            small = run_bench_trial(
                "fake-bench", "/tmp/test.basalt", dict(cfg, max_context=4096),
                make_probe(), USE_CASES["single"],
            )
            self.assertEqual(small["fixtures"], "conv,prose")
            args = run.call_args.args[0]
            self.assertEqual(args[args.index("-t") + 1], "conv,prose")
            self.assertEqual(args[args.index("-p") + 1], "2048")


class MeasurementTests(unittest.TestCase):
    def test_stream_overlap_uses_first_token_arrival_and_earliest_finish(self):
        from tools.optimize.drivers import _stream_timing
        a = dict(finished_at=15, wall_s=5, ttft_s=1)
        b = dict(finished_at=19, wall_s=8, ttft_s=2)
        self.assertEqual(_stream_timing([a, b]), dict(first_token_gap_ms=2000, decode_overlap_ms=2000))
        b["ttft_s"] = 5
        self.assertEqual(_stream_timing([a, b])["decode_overlap_ms"], 0)
        self.assertEqual(_stream_timing([a]), {})
        self.assertEqual(_stream_timing([a, dict(b, ttft_s=0)]), {})

    def test_engine_metrics_keep_only_known_series_and_dimensions(self):
        from tools.optimize.engine_metrics import parse_metrics, interval, stream_timings
        baseline = parse_metrics("""
basalt_request_slots{model_name="private"} 2
basalt_requests_waiting_peak{model_name="private"} 7
basalt_request_queue_time_seconds_bucket{model_name="private",le="0.1"} 1
basalt_request_queue_time_seconds_count{model_name="private"} 4
basalt_request_queue_time_seconds_sum{model_name="private"} 1
basalt_kv_refused_total{model_name="private",reason="grow"} 1
basalt_queue_refused_total{reason="full"} 2
basalt_decode_gaps_over_bar_total{model_name="private",cause="cpu_offload"} 3
basalt_gpu_memory_part_bytes{gpu="1",name="private",part="kv"} 4096
basalt_gpu_expert_slots{model_name="private",gpu="1"} 120
basalt_unknown{secret="private"} 1234
basalt_queue_refused_total{reason="private"} 900
basalt_ram_experts_bytes NaN
""")
        self.assertNotIn("private", json.dumps(baseline))
        self.assertEqual(baseline["gpu"]["1"], {"gpu_kv_bytes": 4096, "gpu_expert_slots": 120})
        self.assertEqual(baseline["server_peaks"], {"requests_waiting_peak": 7})
        self.assertEqual(baseline["gauges"], {"request_slots": 2})
        after = parse_metrics("""
basalt_request_queue_time_seconds_count 6
basalt_request_queue_time_seconds_sum 1.25
basalt_request_queue_time_seconds_bucket{le="0.1"} 2
basalt_kv_refused_total{reason="grow"} 2
basalt_queue_refused_total{reason="full"} 2
basalt_decode_gaps_over_bar_total{cause="cpu_offload"} 5
basalt_preemptions_total 12
""")
        change = interval(baseline, after)
        self.assertEqual(change["queue_mean_ms"], 125)
        self.assertEqual(change["queue_seconds_le"], {"0.1": 1})
        self.assertEqual(change["counters"]["kv_refused_total_grow"], 1)
        self.assertEqual(change["counters"]["queue_refused_total_full"], 0)
        self.assertEqual(change["counters"]["decode_gaps_over_bar_total_cpu_offload"], 2)
        self.assertNotIn("preemptions_total", change["counters"])
        self.assertEqual(interval(after, baseline), {"counter_reset": True})
        self.assertEqual(stream_timings({"read_ms": 2.5, "draft_n": "private", "secret": 3,
                                         "predicted_ms": float("inf")}), {"read_ms": 2.5})
        with self.assertRaises(ValueError):
            parse_metrics('basalt_request_slots{model_name="a"} 2\nbasalt_request_slots{model_name="b"} 2')

    def test_metrics_are_opt_in_and_stop_after_failure(self):
        from tools.optimize import diagnostics
        from tools.optimize.engine_metrics import EngineMetrics
        from unittest.mock import Mock
        request = Mock(side_effect=TimeoutError("private"))
        EngineMetrics(1, float("inf"), request).sample("baseline", 0)
        request.assert_not_called()
        with tempfile.TemporaryDirectory() as folder:
            with diagnostics.session(folder):
                metrics = EngineMetrics(1, float("inf"), request)
                metrics.sample("baseline", 0)
                metrics.sample("cold", 1)
                EngineMetrics(1, 0, request).sample("baseline", 0)
            request.assert_called_once()
            log = (Path(folder) / "forge.log").read_text()
            self.assertNotIn("private", log)
            self.assertIn("metrics_unavailable", log)
            self.assertIn("deadline", log)

    def test_peer_expert_coverage_uses_host_complement(self):
        from tools.optimize.factors import FitCache
        cache = FitCache("engine", "model", make_probe())
        cards = [dict(role="main", experts=dict(count=100, share=1)),
                 dict(role="peer", experts=dict(count=30, share=.3))]
        memory = dict(cards=cards, experts=dict(total=100), host=dict(experts=0))
        def check():
            response = SimpleNamespace(returncode=0, stdout=json.dumps(dict(memory=memory)))
            with patch("tools.optimize.factors.subprocess.run", return_value=response):
                return cache._run_plan([])
        result = check()
        self.assertEqual(result.experts_on_gpu_share, 1.0)
        self.assertEqual(result.placements[0]["cards"][1]["expert_slots"], 30)
        memory["host"]["experts"] = 20
        self.assertEqual(check().experts_on_gpu_share, .8)
        del memory["host"]
        self.assertIsNone(check().experts_on_gpu_share)

    def test_stream_requires_text_normal_finish_usage_and_done(self):
        from tools.optimize import drivers
        import time
        def read(events):
            start = time.monotonic()
            return drivers._read_stream(events, start, start + 1, 8)

        content = b'data: {"choices":[{"delta":{"content":"ok"}}]}'
        finish = b'data: {"choices":[{"delta":{},"finish_reason":"length"}]}'
        usage = b'data: {"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":8}}'
        done = b'data: [DONE]'
        valid = [content, finish, usage, done]
        self.assertEqual(read([b": ping", b"", *valid])["tokens"], 8)
        for events in [
            *(valid[:i] + valid[i+1:] for i in range(len(valid))),
            [content, b'data: {"error":{"message":"failed"}}', finish, usage, done],
            [content, finish, usage, usage, done],
            [content, finish, content, usage, done],
            [content, finish.replace(b"length", b"error"), usage, done],
            [content, finish, usage.replace(b":8", b":9"), done],
            [content, finish, usage.replace(b":8", b":true"), done],
            [b"data: {", *valid], [b'data: {"choices":[null]}', *valid],
        ]:
            with self.subTest(events=events), self.assertRaises((ValueError, RuntimeError)):
                read(events)

    def test_keepalives_cannot_extend_stream_deadline(self):
        import threading
        import time
        from tools.optimize import drivers
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            listener.settimeout(2)
            def trickle():
                with listener.accept()[0] as client, contextlib.suppress(OSError):
                    client.recv(4096)
                    client.sendall(b"HTTP/1.0 200 OK\r\n\r\n")
                    for _ in range(150):
                        client.sendall(b":")  # No newline to release the SSE reader.
                        time.sleep(.02)
            thread = threading.Thread(target=trickle, daemon=True)
            thread.start()
            start = time.monotonic()
            with self.assertRaises(TimeoutError):
                drivers.stream_chat(listener.getsockname()[1], "test", [], 8, "test", start + .25)
            self.assertLess(time.monotonic() - start, 2)
            thread.join(1)
            self.assertFalse(thread.is_alive())

    def test_calibration_counts_template_and_preserves_shared_prefix(self):
        from tools.optimize import drivers
        @contextlib.contextmanager
        def endpoint(port, path, deadline, payload):
            if path == "/apply-template":
                reply = {"prompt": "template" * 10 + "".join(m["content"] for m in payload["messages"])}
            else:
                self.assertEqual(path, "/tokenize")
                reply = {"tokens": [1] * (len(payload["content"]) // 6)}
            yield io.BytesIO(json.dumps(reply).encode())
        with patch.object(drivers, "_response", endpoint):
            lengths = drivers._calibrate(1, "test", 4096, .75, True, True, 1)
        a, b = [drivers._build_messages(4096, .75, i, i, True, True, lengths) for i in range(2)]
        self.assertEqual(a[0], b[0])
        self.assertNotEqual(a[1], b[1])
        self.assertAlmostEqual((80 + sum(len(m["content"]) for m in a)) / 6, 4096, delta=41)

    def test_replayed_prompts_do_not_enter_server_score(self):
        from tools.optimize import drivers
        from unittest.mock import MagicMock
        health, models = MagicMock(status=200), MagicMock(status=200)
        health.read.return_value = b'{"loaded":true}'
        models.read.return_value = b'{"data":[{"id":"test"}]}'
        def response(cached):
            row = MagicMock(status=200)
            usage = {"completion_tokens": 5 if cached == 100 else 3, "prompt_tokens": 100,
                     "prompt_tokens_details": {"cached_tokens": cached}}
            row.__iter__.return_value = [
                b'data: {"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}',
                b"data: " + json.dumps({"usage": usage, "choices": []}).encode(), b"data: [DONE]"]
            return row
        with (patch.object(drivers, "_spawn_server") as spawn,
              patch.object(drivers, "_noisy", return_value=False),
              patch.object(drivers.diagnostics, "batch_power", return_value={}) as power,
              patch.object(drivers, "_kill_pg"),
              patch.object(drivers.http.client, "HTTPConnection") as http):
            spawn.return_value.poll.return_value = None
            conn = http.return_value
            conn.getresponse.side_effect = [health, models, response(0), response(25), response(100)]
            result = drivers.run_server_trial("engine", "model", {}, make_probe(),
                                              USE_CASES["agents"], parallel=1, reps=2, calibrate=False)
        self.assertEqual(result["status"], "OK", result)
        waves = result["waves"]
        self.assertEqual([w["phase"] for w in waves], ["cold", "warm", "replay"])
        self.assertEqual([w["tokens"] for w in waves], [3, 3, 5])
        self.assertEqual([tokens for _, _, tokens in power.call_args.args[2]], [3, 3])
        self.assertTrue(all(w["wall_s"] > 0 and w["finish_gap_ms"] == 0 for w in waves))
        self.assertEqual(result["cache_hit_pct"], 12.5)
        self.assertEqual(result["valid_reps"], 2)
        prompts = [json.loads(c.args[2])["messages"] for c in conn.request.call_args_list if c.args[0] == "POST"]
        self.assertNotEqual(prompts[0], prompts[1])
        self.assertEqual(prompts[1], prompts[2])
        self.assertEqual(waves[0]["completion_max"], 3)
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        folder = directory.name
        with (drivers.diagnostics.session(folder),
              patch.object(drivers, "_spawn_server") as spawn,
              patch.object(drivers, "_kill_pg"),
              patch.object(drivers, "_calibrate", side_effect=RuntimeError("unavailable")),
              patch.object(drivers.http.client, "HTTPConnection") as http):
            spawn.return_value.poll.return_value = None
            truncated = MagicMock(status=200)
            truncated.__iter__.return_value = [b'data: {"choices":[{"delta":{"content":"private text"}}]}']
            http.return_value.getresponse.side_effect = [health, models, MagicMock(status=404), response(0), truncated]
            result = drivers.run_server_trial("engine", "model", {}, make_probe(),
                                              USE_CASES["agents"], parallel=1, reps=1)
        self.assertEqual(result["status"], "OK")
        self.assertFalse(result["prompt_calibrated"])
        self.assertEqual(result["valid_reps"], 1)
        self.assertIn("Prompt replay unavailable.", result["anomalies"])
        log = (Path(folder) / "forge.log").read_text()
        self.assertNotIn("private text", log)
        failure = next(e for e in map(json.loads, log.splitlines()) if e["event"] == "stream_failure")
        self.assertIn("ttft_s", failure)
        self.assertTrue(any("5%" in warning for warning in result["anomalies"]))

    def test_noisy_benchmark_keeps_initial_samples_and_rechecks_once(self):
        def batch(rates):
            rows = [dict(test="tg conv", tokens=rate, decode_ms=1000, repetition=i)
                    for i, rate in enumerate(rates, 1)]
            return subprocess.CompletedProcess([], 0, json.dumps({"results": rows}), "")
        with patch("tools.optimize.drivers.subprocess.run", side_effect=[batch([80, 100, 150]), batch([110, 115])]) as run:
            result = run_bench_trial("bench", "pack", {}, make_probe(), USE_CASES["single"], reps=3)
        self.assertEqual(run.call_count, 2)
        self.assertEqual(result["extra_reps"], 2)
        self.assertEqual(result["valid_reps"], 5)
        self.assertEqual(result["tg_tps"], 110)

    def test_bench_retry_requires_matching_disk_spill(self):
        def batch(info, rates):
            rows = []
            for rep, rate in enumerate(rates, 1):
                rows.extend(dict(test="tg " + fixture, repetition=rep, tokens=rate,
                                 decode_ms=1000, windows=10)
                            for fixture in ("conv", "struct", "prose"))
                rows.append(dict(test="pp16384", repetition=rep, prompt_tokens=16384,
                                 engine_tok_s=rate * 100))
            return subprocess.CompletedProcess([], 0, json.dumps(dict(engine_info=info, results=rows)), "")

        def measure(first, retry, rates=(98, 100, 104), returncode=0):
            follow = batch(retry, [110, 110])
            follow.returncode = returncode
            loads = [batch(first, rates), follow]
            with patch("tools.optimize.drivers.subprocess.run", side_effect=loads) as run:
                row = run_bench_trial("bench", "pack", {}, make_probe(), USE_CASES["single"],
                                      reps=3, contender_tps=100, repeat_close=True)
            self.assertEqual(run.call_count, 2)
            return row

        original = dict(spill_experts="20", spill_bytes="4096")
        for retry, field in ((dict(original, spill_experts=10), "spill_experts 20 vs 10"),
                             (dict(original, spill_bytes=0), "spill_bytes 4096 vs 0"),
                             (dict(spill_experts=20), "spill_bytes 4096 vs unknown")):
            with self.subTest(retry=retry):
                row = measure(original, retry)
                self.assertEqual((row["valid_reps"], row["extra_reps"]), (3, 0))
                self.assertEqual((row["tg_tps"], row["pp_tps"], row["windows"]), (100, 10000, 90))
                self.assertEqual(row["spill_experts"], 20)
                self.assertIn(field, " ".join(row["anomalies"]))
                self.assertNotIn("repeat_reason", row)

        # A noisy trial can retry even when its median is outside the close-result margin.
        noisy = measure({}, dict(spill_experts=0), (80, 106, 150))
        self.assertEqual((noisy["valid_reps"], noisy["tg_tps"]), (3, 106))
        self.assertIn("spill_experts unknown vs 0", " ".join(noisy["anomalies"]))

        matched = measure(original, dict(spill_experts=20, spill_bytes=4096, ram_experts_mib=128))
        self.assertEqual((matched["valid_reps"], matched["extra_reps"], matched["tg_tps"]), (5, 2, 104))
        self.assertEqual(matched["anomalies"], [])

        failed = measure(original, original, returncode=1)
        self.assertEqual((failed["valid_reps"], failed["extra_reps"], failed["tg_tps"]), (3, 0, 100))
        self.assertIn("could not be completed", " ".join(failed["anomalies"]))

    def test_noisy_decode_retry_does_not_flag_steady_prefill(self):
        def batch(rates, prefill, start_rep=1):
            rows = [dict(test="tg conv", tokens=rate, decode_ms=1000, repetition=start_rep + i)
                    for i, rate in enumerate(rates)]
            rows.extend(dict(test="pp14336", engine_tok_s=rate, prompt_tokens=14336,
                             repetition=start_rep + i) for i, rate in enumerate(prefill))
            return subprocess.CompletedProcess([], 0, json.dumps({"results": rows}), "")
        first = batch([80, 100, 150], [5399.6, 11244.2, 11252.9])
        second = batch([110, 115], [5532.6, 11279.0])
        with patch("tools.optimize.drivers.subprocess.run", side_effect=[first, second]) as run:
            result = run_bench_trial("bench", "pack", {"max_context": 16384},
                                     make_probe(), USE_CASES["single"], reps=3)
        self.assertEqual(run.call_count, 2)
        self.assertEqual(result["extra_reps"], 2)
        self.assertEqual(result["first_pp_by_depth"], {"14336": 5399.6})
        self.assertEqual(result["repeat_pp_by_depth"], {"14336": 11252.9})
        self.assertFalse(any("Prefill at" in note for note in result["anomalies"]))

    def test_first_batch_and_later_outliers_keep_the_same_score_but_explain_the_spread(self):
        from tools.optimize.drivers import _batch_diagnostics
        for index, later in ((0, "0.0%"), (1, "40.2%")):
            rates = [217.2] * 5
            rates[index] = 129.9
            median, spread, rejected, _ = validate_measurements([
                dict(tps=r, tokens=220, wall_s=1.) for r in rates])
            self.assertEqual((median, spread, rejected), (217.2, 40.2, 0))
            warnings, warmup = _batch_diagnostics(rates, spread, True)
            self.assertIsNone(warmup)
            self.assertEqual(len(warnings), 1)
            self.assertIn(f"spread of {later}", warnings[0])
        self.assertEqual(_batch_diagnostics([200.] * 3, 0., False), (["Prompt replay unavailable."], None))
        waves = [dict(phase=phase, cache_hit_pct=hit) for phase, hit in
                 (("cold", 0), ("warm", 70), ("warm", 81), ("replay", 100))]
        note = _batch_diagnostics([14.6, 25.9, 26.4], 45.6, True, waves)[0][0]
        self.assertIn("first batch reused 0.0%", note)
        self.assertIn("median of 75.5%", note)
        waves[0]["cache_hit_pct"] = None
        self.assertNotIn("reused", _batch_diagnostics([14.6, 25.9, 26.4], 45.6, True, waves)[0][0])

    def test_warmup_requires_consistent_later_batches_and_cache_evidence(self):
        from tools.optimize.drivers import _batch_diagnostics
        rates = [14.63, 25.91, 26.38, 24.80, 25.18]
        waves = [dict(phase="cold", cache_hit_pct=0)] + [
            dict(phase="warm", cache_hit_pct=75.5) for _ in rates[1:]]
        replay = dict(phase="replay", cache_hit_pct=99.8)
        warnings, note = _batch_diagnostics(rates, 46.7, True, waves + [replay])
        self.assertEqual(warnings, [])
        self.assertIn("46.7%", note)
        self.assertIn("6.2%", note)
        row = dict(trial("t1", config={"gpu_topology": "split"}), valid_reps=5, warmup_note=note)
        result = cli.describe_selection(row, make_probe(), BaselineSummary("model", 0), "")
        self.assertEqual(result["confidence"], "Medium")
        self.assertIn(note, result["reason"])
        row.update(waves=waves, ram_experts_mib=47420)
        result = cli.describe_selection(row, make_probe(), BaselineSummary("model", 0), "")
        self.assertNotIn(note, result["reason"])
        self.assertIn("46.3 GiB", result["memory_note"])
        self.assertEqual(_batch_diagnostics(rates, 46.7, False, waves)[0], ["Prompt replay unavailable."])
        self.assertIsNone(_batch_diagnostics(rates[:-1] + [18.0], 46.7, True, waves)[1])
        for hit in (None, 75.5):
            waves[0]["cache_hit_pct"] = hit
            self.assertIsNone(_batch_diagnostics(rates, 46.7, True, waves)[1])

    def test_retry_and_display_agree_at_noise_boundary(self):
        from tools.optimize.drivers import _noisy
        for low in (170., 169.99999999999997, 169.96, 169.8):
            rates = [low, 200., 200.]
            _, spread, _, _ = validate_measurements([
                dict(tps=r, tokens=200, wall_s=1.) for r in rates])
            self.assertEqual(_noisy(rates), spread > 15, rates)

    def test_validate_measurements_returns_median_and_spread(self) -> None:
        median, spread, rejected, reason = validate_measurements(
            [
                {"tps": 100.0, "tokens": 100.0, "wall_s": 1.0},
                {"tps": 110.0, "tokens": 110.0, "wall_s": 1.1},
                {"tps": 105.0, "tokens": 105.0, "wall_s": 1.05},
            ]
        )
        self.assertEqual(median, 105.0)
        self.assertEqual(spread, 9.5)
        self.assertEqual(rejected, 0)
        self.assertEqual(reason, "")

    def test_validate_measurements_rejects_implausible_samples(self) -> None:
        median, spread, rejected, reason = validate_measurements(
            [
                {"tps": 0.0, "tokens": 0.0, "wall_s": 1.0},
                {"tps": 3000.0, "tokens": 3000.0, "wall_s": 1.0},
                {"tps": 500.0, "tokens": 1.0, "wall_s": 1.0},
            ]
        )
        self.assertEqual(median, 0.0)
        self.assertEqual(spread, 0.0)
        self.assertEqual(rejected, 3)
        self.assertIn("wall-clock", reason)

    def test_decode_rate_removes_first_token_from_decode(self) -> None:
        tps, decode_s = decode_rate(257, 0.5, 2.5)
        self.assertAlmostEqual(decode_s, 2.0)
        self.assertAlmostEqual(tps, 128.0)
        tps, decode_s = decode_rate(256, 0.2, 4.2)
        self.assertAlmostEqual(decode_s, 4.0)
        self.assertAlmostEqual(tps, 63.75)
        tps, _ = decode_rate(1, 0.5, 2.0)
        self.assertEqual(tps, 0.0)

    def test_html_report_shows_ttft_column(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.html"
            row = trial("t1", tg=50.0, pp=0.0, ctx=65536, config={"kv": "int8"})
            row["ttft_ms"] = 123.4
            write_html_report(
                path,
                make_probe(),
                BaselineSummary(model="Test", total_rows_for_model=0),
                [row],
                [],
            )
            doc = path.read_text(encoding="utf-8")
            self.assertIn("<th>TTFT ms</th>", doc)
            self.assertIn("123.4", doc)

    def test_terminal_report_omits_single_point_frontier_and_unmeasured_aggregate(self):
        def render(rows):
            return format_terminal_report(
                make_probe(),
                BaselineSummary(model="Test", total_rows_for_model=0),
                rows, [], [], {},
                engine_bin="basalt-optimize", model_path="/tmp/test.basalt",
            )
        row = trial("t1", pp=0, config={"kv": "int8"})
        row["agg_tps"] = 0.0
        text = render([row])
        self.assertNotIn("Pareto frontier", text)
        self.assertNotIn("agg=", text)
        other = trial("t2", tg=120.0, pp=0, ctx=32768, config={"kv": "int8"})
        self.assertIn("Pareto frontier", render([row, other]))

    def render_report(self, rows, effects=None, *, metric_key="tg_tps", ram_mib=131072):
        machine = make_probe()
        machine.hardware.ram_total_mib = ram_mib
        with tempfile.TemporaryDirectory() as tmp:
            path = write_html_report(Path(tmp) / "report.html", machine,
                                     BaselineSummary(model="Test", total_rows_for_model=0),
                                     rows, effects or [], metric_key=metric_key)
            return path.read_text(encoding="utf-8")

    def test_html_report_leads_with_selected_prefill_and_followup_metrics(self):
        prefill = dict(
            trial("t004", tg=771.0, pp=26983.8, ctx=65536, config={"kv": "int8", "max_context": 65536}),
            pp_by_depth={"16384": 26983.8, "32768": 26800.0, "65536": 26636.1},
            use_case="max-context", fixtures="conv,struct",
        )
        rec = cli.describe_selection(
            prefill, make_probe(), BaselineSummary("Test", 0), "",
            candidates=[prefill], objective="tg_tps", workload="prefill",
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.html"
            write_html_report(
                path, make_probe(), BaselineSummary("Test", 0), [prefill], [],
                metric_key="tg_tps", recommendation=rec,
                view=build_result_view([prefill], "tg_tps", rec, probe=make_probe()),
            )
            doc = path.read_text(encoding="utf-8")
        self.assertIn("Prefill @ 65,536 tokens", doc)
        self.assertIn("26,636.1 t/s", doc)
        followup = dict(
            trial("t010", tg=90.0, pp=0.0, ctx=16384, config={"kv": "int8"}),
            agg_tps=646.14, ttft_ms=736.1,
            service={"followup_ms": 558.6, "followup_cache_pct": 75.0, "goodput_rps": 1.0,
                     "failed": 0, "unstarted": 0, "within_targets": 4, "attempted": 4,
                     "median_latency_ms": 700.0},
            use_case="agents", fixtures="conversation",
        )
        rec = cli.describe_selection(
            followup, make_probe(), BaselineSummary("Test", 0), "",
            candidates=[followup], objective="agg_tps", workload="followup",
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.html"
            write_html_report(
                path, make_probe(), BaselineSummary("Test", 0), [followup], [],
                metric_key="agg_tps", recommendation=rec,
                view=build_result_view([followup], "agg_tps", rec, probe=make_probe()),
            )
            doc = path.read_text(encoding="utf-8")
        self.assertIn("Median follow-up", doc)
        self.assertIn("558.6 ms", doc)
        self.assertIn("Total t/s", doc)

    def test_quick_report_omits_empty_analysis_and_unmeasured_aggregate(self):
        doc = self.render_report([trial("t1", pp=0, config={"kv": "int8"})], ram_mib=128700)
        self.assertNotIn("<svg", doc)
        self.assertNotIn("trade-offs</h2>", doc)
        self.assertNotIn("<th>Total t/s</th>", doc)
        self.assertIn("<td>100.0</td><td>65,536</td>", doc)
        self.assertNotIn("<th>Prefill t/s</th>", doc)
        self.assertNotIn("<th>TTFT ms</th>", doc)
        self.assertIn("RAM: 126 GiB", doc)
        self.assertIn("not the prompt depth", doc)
        self.assertIn("Verify profile measures it separately", doc)
        self.assertIn("kv=int8<details>", doc)

    def test_server_report_labels_total_and_per_stream_measurements(self):
        row = trial("t1", tg=42, pp=0)
        row.update(agg_tps=168, ttft_ms=123.4)
        row["waves"] = [dict(phase="warm", agg_tps=168, tg_tps=42, ttft_ms=123.4,
                             cache_hit_pct=None, queue_mean_ms=62.5, queue_samples=4,
                             preemptions=1, preempted_s=0.125)]
        doc = self.render_report([row], metric_key="agg_tps")
        self.assertIn("queue wait averaged 62.5 ms across 4 requests", doc)
        self.assertIn("Basalt recorded 1 preemption.", doc)
        self.assertIn("0.125 s preempted", doc)
        self.assertIn("<th>Decode / stream t/s</th><th>Total t/s</th>", doc)
        self.assertIn("<td>42.0</td><td>168.0</td><td>123.4</td>", doc)
        self.assertNotIn("<th>Prefill t/s</th>", doc)
        self.assertNotIn("Experts on disk (GiB)", doc)
        self.assertIn("How to read the measurements", doc)
        self.assertIn("Measurements and notes", self.render_report([dict(row, anomalies=["Noisy"])]))

    def test_result_view_shares_picks_warnings_notes_and_labels(self) -> None:
        clean = trial("t1", tg=120.0, pp=0.0, ctx=65536, config={"kv": "int8"})
        flagged = trial("t2", tg=200.0, pp=0.0, ctx=32768, config={"kv": "fp8"})
        flagged["anomalies"] = ["Throughput varied by 40%."]
        flagged["retry_reason"] = "Re-measuring t0 as t2. Noisy"
        view = build_result_view([clean, flagged], metric_key="tg_tps", use_case="multi-user")
        self.assertEqual(view["labels"]["goal"], "Multi-user")
        self.assertEqual(view["picks"]["fastest"]["trial_id"], "t2")
        self.assertIn("Throughput varied by 40%.", view["picks"]["fastest"]["warnings"])
        self.assertNotIn("Re-measuring t0 as t2. Noisy", view["picks"]["fastest"]["warnings"])
        self.assertTrue(view["trial_notes"]["t2"][0]["warning"])
        self.assertIn({"text": "Re-measure of t0.", "warning": False}, view["trial_notes"]["t2"])
        doc = self.render_report([clean, flagged])
        self.assertIn("Trial picks", doc)
        self.assertIn("Fastest · t2", doc)
        self.assertIn("Throughput varied by 40%.", doc)
        self.assertIn("Re-measure of t0.", doc)

    def test_retry_targets_only_include_flagged_trials(self) -> None:
        clean = trial("t1", tg=100.0, pp=0.0, ctx=16384, config={"kv": "int8"})
        flagged = trial("t2", tg=200.0, pp=0.0, ctx=16384, config={"kv": "fp8"})
        flagged["anomalies"] = ["Noisy"]
        malformed = trial("t3", tg=150.0, pp=0.0, ctx=16384, config={"kv": "fp16"})
        malformed["anomalies"] = "Noisy"
        self.assertEqual(
            [t["trial_id"] for t in select_retry_targets([clean, flagged, malformed])],
            ["t2", "t3"],
        )
        self.assertEqual(select_retry_targets([clean, flagged], only_ids=["t1"]), [])
        self.assertEqual(
            [t["trial_id"] for t in select_retry_targets([clean, flagged], only_ids=["t2"])],
            ["t2"],
        )
        args = cli._build_parser().parse_args(
            ["--run", "--resume", "/tmp/run", "--retry-flagged", "--retry-trial", "t002"]
        )
        self.assertTrue(args.retry_flagged)
        self.assertEqual(args.retry_trial, ["t002"])

    def test_replaced_trials_link_to_their_rerun_and_are_not_retried(self) -> None:
        old = trial("t1", tg=100.0, pp=0.0, ctx=16384, config={"kv": "int8"})
        old["anomalies"] = ["Noisy"]
        new = trial("t2", tg=110.0, pp=0.0, ctx=16384, config={"kv": "int8"})
        new["retry_reason"] = "Re-measuring t1 as t2. Noisy"
        view = build_result_view([old, new], metric_key="tg_tps", use_case="single")
        self.assertIn("Replaced by t2.", [note["text"] for note in view["trial_notes"]["t1"]])
        self.assertEqual([t["trial_id"] for t in select_retry_targets([old, new])], [])
        stopped = trial("t0", status="STOPPED", tg=0.0, pp=0.0, ctx=16384, config={"kv": "int8"})
        rerun = trial("t3", tg=110.0, pp=0.0, ctx=16384, config={"kv": "int8"})
        rerun["retry_reason"] = "Re-run of t0 as t3. The earlier trial stopped before it finished."
        doc = self.render_report([stopped, rerun])
        self.assertIn("Replaced by t3.", doc)
        self.assertIn("Re-run of t0. The earlier trial stopped before it finished.", doc)

    def test_report_uses_multi_user_label_and_shows_retry_reason(self) -> None:
        row = trial("t2", tg=50.0, pp=0.0, ctx=65536, config={"kv": "int8"})
        row.update(use_case="multi-user", fixtures="conversation",
                   retry_reason="Re-measuring t1 as t2. Throughput varied by 40%.")
        doc = self.render_report([row])
        self.assertIn("Multi-user · Conversation prompts", doc)
        self.assertIn("Re-measure of t1.", doc)
        missing = trial("t3", tg=50.0, pp=0.0, ctx=65536, config={"kv": "int8"})
        missing.update(use_case="multi-user")
        doc = self.render_report([missing])
        self.assertNotIn("— prompts", doc)
        self.assertIn("Multi-user", doc)

    def test_report_rejected_trials_have_no_rates_and_escape_text(self):
        rows = []
        for status in ("ERROR", "SKIP_PRED"):
            row = trial(status, status=status, tg=10, pp=20, config={"kv": "<unsafe>"})
            row.update(agg_tps=40, ttft_ms=30, error="<failure & reason>")
            rows.append(row)
        doc = self.render_report(rows)
        self.assertEqual(doc.count("<td>—</td><td>—</td><td>65,536</td>"), 2)
        self.assertNotIn("<th>TTFT ms</th>", doc)
        self.assertNotIn("<th>Prefill t/s</th>", doc)
        self.assertIn("&lt;failure &amp; reason&gt;", doc)
        self.assertIn("kv=&lt;unsafe&gt;", doc)
        self.assertNotIn("<unsafe>", doc)

    def test_chart_compares_only_successful_matching_workloads(self):
        from tools.optimize.report import _speed_charts
        rows = [dict(trial("<fast>", tg=120), fixtures="conv"),
                dict(trial("saved", tg=90), fixtures="conv"),
                dict(trial("other", tg=800), fixtures="prose"),
                dict(trial("bad", tg=400, status="ERROR"), fixtures="conv")]
        chart = _speed_charts(rows, "saved", "tg_tps")
        self.assertIn("25.0% slower than &lt;fast&gt;", chart)
        self.assertIn("width:75.000%", chart)
        self.assertEqual(chart.count('class="bar"'), 2)
        self.assertIn("33.3% faster", _speed_charts(rows, "<fast>", "tg_tps"))
        for row, rate in zip(rows[:2], [400, 500]):
            row.update(use_case="multi-user", agg_tps=rate)
        chart = _speed_charts(rows, "saved", "tg_tps")
        self.assertIn("Total throughput", chart)
        self.assertIn("25.0% faster", chart)

    def test_gap_uses_matching_decode_measurement(self):
        from tools.optimize.report import _reference_gap
        row = dict(trial("t1", tg=206.8), fixtures="conv",
                   reference={"decode_tps": 330.4, "fixtures": "conv"})
        self.assertIn("37.4% below", _reference_gap(row))
        self.assertIn("engine versions", _reference_gap(row))
        for change in [dict(status="ERROR"), dict(fixtures="prose"), dict(waves=[{}]), dict(tg_tps=0)]:
            self.assertFalse(_reference_gap(row | change))

    def test_report_keeps_meaningful_frontier_and_effects(self):
        from tools.optimize.doe import MainEffect
        effect = MainEffect("kv", {"int8": 100, "fp16": 50}, 50, "int8")
        doc = self.render_report([trial("fast", tg=100, ctx=16384),
                                  trial("long", tg=50, ctx=65536)], [effect])
        self.assertIn("<h2>Context / throughput trade-offs</h2>", doc)
        self.assertIn("<h2>Estimated setting effects</h2>", doc)
        self.assertIn("<svg", doc)

    def test_failure_classification(self) -> None:
        self.assertEqual(_classify_failure(1, "CUDA error: out of memory"), "OOM")
        self.assertEqual(_classify_failure(1, "model does not fit"), "OOM")
        self.assertEqual(_classify_failure(-9, "killed"), "SIGNAL")
        self.assertEqual(_classify_failure(2, "context overflow"), "ERROR")

    def test_build_messages_uses_shared_prefix_for_agents(self) -> None:
        messages = _build_messages(4096, 0.75, 2)
        self.assertEqual([m["role"] for m in messages], ["system", "user"])
        self.assertIn("Stream 2", messages[1]["content"])
        plain = _build_messages(1024, 0.0, 0)
        self.assertEqual([m["role"] for m in plain], ["user"])
        next_batch = _build_messages(4096, 0.75, 2, 1)
        self.assertEqual(messages[0], next_batch[0])
        self.assertNotEqual(messages[1], next_batch[1])
        self.assertEqual(len(messages[1]["content"]), len(next_batch[1]["content"]))
        self.assertEqual(next_batch, _build_messages(4096, 0.75, 2, 1))
        self.assertIn("regression tests", _build_messages(1024, 0, 0, coding=True)[0]["content"])
        self.assertEqual(USE_CASES["agents"].gen_tokens, 128)
        detailed = _build_messages(4096, 0.75, 2, detailed=True)
        self.assertEqual(messages[0], detailed[0])
        self.assertEqual(len(messages[1]["content"]), len(detailed[1]["content"]))
        self.assertIn("twenty invariants", detailed[1]["content"])
        self.assertIn("concise bullet points", messages[1]["content"])


class FactorTests(unittest.TestCase):
    def test_server_metrics_are_optional_and_only_record_placement(self):
        from tools.optimize import drivers
        for payload, expected in [
            (b'{"engine":{"ram_experts_mib":47420,"spill_bytes":-2,"other":1}}', {"ram_experts_mib":47420}),
            (b'{"engine":null}', {}), (b'not JSON', {}),
        ]:
            with patch.object(drivers, "_response", return_value=io.BytesIO(payload)):
                self.assertEqual(drivers._server_placement(123, float("inf")), expected)
        with patch.object(drivers, "_response", side_effect=TimeoutError):
            self.assertEqual(drivers._server_placement(123, float("inf")), {})

    def test_memory_context_respects_reserve_cap_and_pins(self):
        probe = make_probe()
        anchor = dict(kv="int8", ple_io="direct")
        def check(cfg):
            self.assertEqual(cfg["ple_io"], "ram")
            ctx = cfg["max_context"]
            host = dict(total=ctx * 1024**2, available=10240 * 1024**2, ple_mode="ram")
            return FitVerdict(ok=True, verdict="ram", memory=dict(host=host, context=ctx, kv=cfg["kv"]))
        fit = SimpleNamespace(check=check)
        factors = [Factor("kv", ["fp16", "int8"])]
        estimate = memory_context(probe, anchor, factors, {}, 0, fit)
        self.assertEqual((estimate["tokens"], estimate["kv"]), (8192, "int8"))
        capped = memory_context(probe, anchor, factors, {"kv":"fp16"}, 7500, fit)
        self.assertEqual((capped["tokens"], capped["kv"]), (7500, "fp16"))
        for pins in ({"ple_io":"direct"}, {"max_context":16384}, {"ram_reserve_mib":10240}):
            self.assertIn("reason", memory_context(probe, anchor, factors, pins, 0, fit))

    def test_memory_context_does_not_guess_on_missing_or_disk_backed_plans(self):
        probe = make_probe()
        host = dict(total=100, available=100 * 1024**3, ple_mode="ram")
        for mem in ({}, {"host":host, "spill_bytes":1}, {"host":dict(host, ple_mode="direct")}):
            def check(cfg):
                return FitVerdict(ok=True, verdict="fits", memory=dict(mem, context=cfg["max_context"], kv="int8"))
            estimate = memory_context(probe, {"kv":"int8"}, [], {}, 0, SimpleNamespace(check=check))
            self.assertIn("reason", estimate)

    def test_two_level_design_samples_both_preferred_formats(self):
        machine = make_probe()
        machine.gpu_plan["kv"]["supported"] = ["fp16", "int8", "fp8", "nvfp4"]
        machine.gpu_plan["memory"]["largest_context"]["nvfp4"] = {"starts": 524288, "fits": 262144}
        baseline = BaselineSummary("", 0)
        for name, expected in [("single", "int8"), ("max-context", "nvfp4"), ("agents", "nvfp4")]:
            goal = USE_CASES[name]
            cfg = cli.recommend_instant_config(machine, baseline, goal)
            factors = cli.build_factor_space(machine, baseline, goal)
            anchor = cli._build_anchor(factors, {}, baseline, cfg, machine, goal, 0)
            self.assertEqual(anchor["kv"], expected)
            _, design = cli.select_orthogonal_array(factors, max_levels=2, defaults=anchor)
            self.assertEqual({c["kv"] for c in design}, {"int8", "nvfp4"})

    def test_instant_fit_retries_nvfp4_and_respects_fixed_kv(self):
        machine = make_probe()
        machine.gpu_plan["kv"]["supported"] = ["fp16", "int8", "fp8", "nvfp4"]
        fit = SimpleNamespace(check=lambda cfg: FitVerdict(ok=cfg["kv"] == "nvfp4", verdict="test"))
        args = (machine, BaselineSummary("", 0), USE_CASES["single"])
        self.assertEqual(cli.recommend_instant_config(*args, fit_cache=fit)["kv"], "nvfp4")
        with self.assertRaisesRegex(RuntimeError, "no fitting config"):
            cli.recommend_instant_config(*args, fit_cache=fit, pins={"kv": "int8"})

    def test_preferred_kv_respects_support_quality_and_community_hints(self):
        machine = make_probe()
        baseline = BaselineSummary("", 0, recommended_kv="fp16", anchor_config={"kv": "fp16"})
        goal = USE_CASES["single"]
        for formats, floor, expected in [
            (["fp16", "nvfp4", "int8"], "auto", "int8"),
            (["fp16", "nvfp4"], "auto", "nvfp4"),
            (["fp16", "nvfp4"], "near-lossless", "fp16"),
            (["int8"], "auto", "int8"),
            (["fp16", "fp8"], "auto", "fp16"),
        ]:
            with self.subTest(formats=formats, floor=floor):
                machine.gpu_plan["kv"]["supported"] = formats
                cfg = cli.recommend_instant_config(machine, baseline, goal, min_kv=floor)
                factors = cli.build_factor_space(machine, baseline, goal, min_kv=floor)
                anchor = cli._build_anchor(factors, {}, baseline, cfg, machine, goal, 0)
                self.assertEqual(cfg["kv"], expected)
                self.assertEqual(anchor["kv"], expected)
        machine.gpu_plan["kv"]["supported"] = ["nvfp4"]
        with self.assertRaisesRegex(ValueError, "no near-lossless"):
            cli.build_factor_space(machine, baseline, goal, min_kv="near-lossless")

    def test_zero_single_card_limit_explains_expert_placement(self):
        machine = make_probe()
        machine.mode_plans["peer"] = {"memory": {"largest_context": {"int8": {"fits": 65536}}}}
        best = trial("first", config={"gpu_topology": "peer", "kv": "int8"})
        result = cli.describe_selection(best, machine, BaselineSummary("", 0), "")
        self.assertIn("experts don’t fit on one card", result["reason"])
        self.assertNotIn("limit of 0", result["reason"])

    def test_max_context_uses_selected_cards_and_respects_caps_and_pins(self):
        machine = make_probe()
        machine.profile.vram_tier = "mid"
        machine.mode_plans["peer"] = {"memory": {"largest_context": {
            "fp16": {"starts": 131072, "fits": 32768},
            "int8": {"starts": 65536, "fits": 65536},
        }}}
        baseline = BaselineSummary("", 0, recommended_kv="fp16")
        goal = USE_CASES["max-context"]
        for cap, forced, expected in [(0, None, "fp16"), (65536, None, "int8"),
                                      (32768, None, "int8"), (65536, "fp16", "fp16")]:
            with self.subTest(cap=cap, forced=forced):
                pins = {"gpu_topology": "peer"}
                if forced:
                    pins["kv"] = forced
                cfg = cli.recommend_instant_config(machine, baseline, goal, max_ctx_cap=cap, pins=pins)
                factors = cli.build_factor_space(machine, baseline, goal, max_ctx_cap=cap, pins=pins)
                anchor = cli._build_anchor(factors, pins, baseline, cfg, machine, goal, cap)
                for choice in (cfg, anchor):
                    self.assertEqual(choice["kv"], expected)
                    self.assertEqual(choice["max_context"], cap or 131072)
                    self.assertEqual(choice["gpu_topology"], "peer")

    def test_engine_flags_and_basalt_config_match_config(self) -> None:
        probe = make_probe()
        cfg = {
            "gpu_topology": "single",
            "gpu_share": "1,1",
            "kv": "fp16",
            "max_context": 65536,
            "spec": 4,
            "suffix_draft": 0,
            "vram_reserve_mib": 300,
            "ple_io": "ram",
            "prefill_cpu_share": 0.0,
            "prefill": "auto",
            "pool_affinity": "auto",
            "pool_workers": 0,
            "adapt_every": 4,
            "adapt_swaps": 96,
        }
        flags = config_to_engine_flags(cfg, probe)
        self.assertEqual(
            flags,
            [
                "--gpu", "0",
                "--kv", "fp16",
                "--max-context", "65536",
                "--spec", "4",
                "--suffix-draft", "0",
                "--ple-io", "ram",
                "--vram-reserve-mib", "300",
                "--prefill-cpu-share", "0.0",
                "--prefill", "auto",
                "--pool-affinity", "auto",
                "--adapt-every", "4",
                "--adapt-swaps", "96",
            ],
        )
        doc = config_to_basalt_config(cfg, "/tmp/test.basalt", probe)
        self.assertEqual(doc["version"], 2)
        entry = doc["models"][0]
        self.assertEqual(entry["model"], "/tmp/test.basalt")
        self.assertEqual(entry["max-context"], 65536)
        self.assertEqual(entry["kv"], "fp16")
        self.assertEqual(doc["engine"]["vram-reserve-mib"], 300)

    def test_automatic_worker_count_differs_from_explicit_auto(self):
        p = make_probe()
        p.flag_specs["pool-affinity"] = {"default": "auto"}
        p.gpu_plan["memory"].update(verdict="ram", experts={"total": 384})
        baseline = BaselineSummary(model="", total_rows_for_model=0)
        uc = USE_CASES["single"]
        factors = cli.build_factor_space(p, baseline, uc)
        anchor = cli._build_anchor(factors, {}, baseline, {}, p, uc, 4096)
        self.assertEqual(anchor["pool_affinity"], "default")
        self.assertNotIn("--pool-affinity", config_to_engine_flags(anchor, p))
        self.assertNotIn("pool-affinity", config_to_basalt_config(anchor, "test", p)["engine"])
        pinned = dict(anchor, pool_affinity="auto")
        self.assertIn("--pool-affinity", config_to_engine_flags(pinned, p))
        self.assertEqual(config_to_basalt_config(pinned, "test", p)["engine"]["pool-affinity"], "auto")

    def test_peer_flags_and_constrained_kv(self) -> None:
        probe = make_probe()
        cfg = {
            "gpu_topology": "peer",
            "gpu_share": "4,1",
            "kv": "k8v4",
            "kv_resident": 20480,
            "max_context": 131072,
            "no_prompt_split": True,
            "spec": 8,
            "suffix_draft": 3,
        }
        flags = config_to_engine_flags(cfg, probe)
        self.assertEqual(flags[:6], ["--gpu", "0,1", "--gpu-mode", "peer", "--gpu-share", "4,1"])
        self.assertNotIn("--kv-resident", flags)
        self.assertIn("--no-prompt-split", flags)
        server_flags = config_to_server_flags(cfg, probe)
        self.assertEqual(server_flags[:6], flags[:6])

    def test_gpu_mode_pin_respects_goal_and_overrides_slow_link_preference(self):
        machine = make_probe()
        machine.hardware.gpus[1].h2d_gbps = 5.0
        machine.valid_modes.append("pool")
        baseline = BaselineSummary("", 0)
        def modes(goal, mode):
            factors = cli.build_factor_space(machine, baseline, USE_CASES[goal], pins={"gpu_topology": mode})
            return next(f.levels for f in factors if f.name == "gpu_topology")
        self.assertEqual(modes("single", "split"), ["split"])
        self.assertEqual(modes("agents", "pool"), ["pool"])
        with self.assertRaisesRegex(ValueError, "GPU mode pool"):
            modes("single", "pool")
        machine.valid_modes.clear()
        with self.assertRaisesRegex(ValueError, "GPU mode peer"):
            modes("agents", "peer")

    def test_resolve_model_max_context_and_kv_filter(self) -> None:
        probe = make_probe(context_length=131072)
        self.assertEqual(resolve_model_max_context(probe), 131072)
        self.assertEqual(resolve_model_max_context(probe, 65536), 65536)
        self.assertEqual(
            _filter_kv_levels(probe, "int8", False, use_case_name="single", model_max=131072),
            ["fp16", "int8"],
        )
        self.assertEqual(
            _filter_kv_levels(probe, "fp16", False, use_case_name="single", model_max=131072),
            ["fp16"],
        )

    def test_config_key_is_stable(self) -> None:
        first = config_key({"config": {"a": 1, "b": [2, 3]}, "context": {"x": True}})
        second = config_key({"context": {"x": True}, "config": {"b": [2, 3], "a": 1}})
        third = config_key({"config": {"a": 2, "b": [2, 3]}, "context": {"x": True}})
        self.assertEqual(first, second)
        self.assertNotEqual(first, third)
        self.assertEqual(len(first), 12)


class DesignOfExperimentsTests(unittest.TestCase):
    def test_all_orthogonal_arrays_are_orthogonal(self) -> None:
        for name, ((_, max_cols), builder) in ARRAYS.items():
            arr = builder()
            self.assertTrue(verify_orthogonality(arr), name)
            self.assertEqual(arr.shape[1], max_cols, name)

    def test_orthogonal_array_maps_to_unique_configs(self) -> None:
        factors = [
            Factor("a", ["x", "y"]),
            Factor("b", [1, 2]),
            Factor("c", [False, True]),
        ]
        name, configs = select_orthogonal_array(factors)
        self.assertEqual(name, "L4")
        self.assertEqual(len(configs), 4)
        self.assertEqual(len({json.dumps(c, sort_keys=True) for c in configs}), 4)
        self.assertTrue(verify_mapped_orthogonality(factors, configs))
        single_name, single = select_orthogonal_array([Factor("a", ["x"])])
        self.assertEqual(single_name, "SINGLE")
        self.assertEqual(single, [{"a": "x"}])

    def test_taguchi_effects_find_stronger_level(self) -> None:
        factors = [Factor("a", ["x", "y"]), Factor("b", ["p", "q"])]
        trials = [
            trial("t1", tg=100.0, config={"a": "x", "b": "p"}),
            trial("t2", tg=100.0, config={"a": "x", "b": "q"}),
            trial("t3", tg=200.0, config={"a": "y", "b": "p"}),
            trial("t4", tg=200.0, config={"a": "y", "b": "q"}),
        ]
        effects, predicted = taguchi_main_effects(factors, trials)
        self.assertEqual(predicted["a"], "y")
        by_factor = {e.factor: e for e in effects}
        self.assertGreater(by_factor["a"].delta, by_factor["b"].delta)

    def test_out_of_bounds_pareto_and_targets(self) -> None:
        factors = [Factor("a", [1, 2]), Factor("b", ["x", "y"])]
        failed = [
            trial("f1", status="OOM", config={"a": 2, "b": "x"}),
            trial("f2", status="OOM", config={"a": 2, "b": "y"}),
        ]
        self.assertEqual(detect_out_of_bounds(factors, failed), {"a": [2]})

        trials = [
            trial("low", tg=200.0, ctx=65536),
            trial("mid", tg=150.0, ctx=131072),
            trial("bad", status="ERROR", tg=999.0, ctx=262144),
            trial("dominated", tg=100.0, ctx=65536),
        ]
        frontier = pareto_frontier(trials)
        self.assertEqual([t["trial_id"] for t in frontier], ["low", "mid"])
        self.assertTrue(meets_targets(trials[0], target_tps=150.0, target_ctx=65536))
        self.assertFalse(meets_targets(trials[0], target_tps=250.0))
        self.assertFalse(meets_targets(trials[2], target_tps=1.0))


class ReportAndSelectionTests(unittest.TestCase):
    def test_select_picks_fastest_balanced_and_max_context(self) -> None:
        trials = [
            trial("fast", tg=200.0, ctx=32768),
            trial("balanced", tg=180.0, ctx=131072),
            trial("long", tg=90.0, ctx=262144),
            trial("failed", status="ERROR", tg=999.0, ctx=262144),
        ]
        picks = select_picks(trials, metric_key="tg_tps")
        self.assertEqual(picks["fastest"]["trial_id"], "fast")
        self.assertEqual(picks["balanced"]["trial_id"], "fast")
        self.assertEqual(picks["max_context"]["trial_id"], "long")
        empty = select_picks([trial("bad", status="ERROR")], metric_key="tg_tps")
        self.assertEqual(empty, {"fastest": None, "balanced": None, "max_context": None})

    def test_select_picks_prefers_clean_remeasurement_of_same_config(self) -> None:
        flagged = trial("flagged", tg=200.0, ctx=16384, config={"kv": "int8"})
        flagged["anomalies"] = ["Throughput varied by 40%."]
        clean = trial("clean", tg=180.0, ctx=16384, config={"kv": "int8"})
        other = trial("other-flagged", tg=150.0, ctx=8192, config={"kv": "fp16"})
        other["anomalies"] = ["Noisy"]
        only = trial("only-flagged", tg=100.0, ctx=32768, config={"kv": "fp8"})
        only["anomalies"] = ["Noisy"]
        picks = select_picks([flagged, clean, other, only], metric_key="tg_tps")
        self.assertEqual(picks["fastest"]["trial_id"], "clean")
        self.assertEqual(picks["balanced"]["trial_id"], "clean")
        self.assertEqual(picks["max_context"]["trial_id"], "only-flagged")

    def test_select_picks_keeps_flagged_trial_when_clean_duplicate_has_no_score(self) -> None:
        flagged = trial("flagged", tg=200.0, ctx=16384, config={"kv": "int8"})
        flagged["anomalies"] = ["Noisy"]
        zero = trial("zero", tg=0.0, ctx=16384, config={"kv": "int8"})
        picks = select_picks([flagged, zero], metric_key="tg_tps")
        self.assertEqual(picks["fastest"]["trial_id"], "flagged")
        flagged_string = trial("flagged-string", tg=200.0, ctx=16384, config={"kv": "fp8"})
        flagged_string["anomalies"] = "Noisy"
        clean = trial("clean", tg=180.0, ctx=16384, config={"kv": "fp8"})
        picks = select_picks([flagged_string, clean], metric_key="tg_tps")
        self.assertEqual(picks["fastest"]["trial_id"], "clean")

    def test_baseline_helpers(self) -> None:
        self.assertEqual(_norm_slug("Qwen3.8-Flash-Next"), "qwen38flashnext")
        self.assertEqual(_quant_tier("Q6_K_XL"), "q56")
        self.assertEqual(_quant_tier("NVFP4"), "fp4")
        self.assertEqual(_quant_tier("Q8_0"), "8bit")
        self.assertEqual(
            _parse_engine_args("--gpu 0,1 --kv int8 --no-prompt-split"),
            {"--gpu": "0,1", "--kv": "int8"},
        )
        baseline = BaselineSummary(
            model="Test",
            total_rows_for_model=1,
            expected_decode_tps=200.0,
            expected_prefill_16k_tps=4000.0,
        )
        comparison = compare_to_baseline(100.0, 2000.0, baseline)
        self.assertEqual(comparison["tg_pct"], 50.0)
        self.assertEqual(comparison["pp_pct"], 50.0)


class ProbeAndLedgerTests(unittest.TestCase):
    def test_embedded_and_separate_vision(self):
        with tempfile.NamedTemporaryFile() as f, patch.object(probe, "ModelFile") as model:
            for arch, keys, sections, expected in (
                ("mistral5", {"mistral5.vision.block_count": 30}, ["gguf"], True),
                ("mistral5", {"mistral5.block_count": 30}, ["gguf"], False),
                ("qwen4", {}, ["vision/mmproj"], True),
            ):
                kv = {"general.architecture": arch, **keys}
                model.return_value.read.return_value = json.dumps({"gguf_kv": kv}).encode()
                model.return_value.names.return_value = sections
                self.assertEqual(probe._probe_pack(Path(f.name)).has_vision, expected)

    def test_drafter_sections(self):
        with tempfile.NamedTemporaryFile() as f, patch.object(probe, "ModelFile") as model, \
                patch.object(probe, "_iter_expert_layout", return_value=[]), \
                patch.object(probe, "_detect_quant", return_value="test"):
            model.return_value.read.return_value = b'{}'
            for section in ("dspark/gguf", "dspark", "mtp/experts"):
                model.return_value.names.return_value = [section]
                info = probe._probe_pack(Path(f.name))
                self.assertTrue(info.has_drafter)
                self.assertEqual(info.has_dspark, section.startswith("dspark"))
            model.return_value.read.return_value = b'{"dspark":{"source":"mtp"}}'
            model.return_value.names.return_value = ["gguf"]
            info = probe._probe_pack(Path(f.name))
            self.assertTrue(info.has_dspark and info.has_drafter)
            self.assertEqual(info.drafter_label, "DSpark")

    def test_alternate_table_plans_keep_gpu_topology(self):
        sample = make_probe()
        def plan(engine, path, args):
            ram = "--ple-io" in args
            total = (200 if "peer" in args else 160) if ram else 80
            return {"memory": {"host": {"ple_mode": "ram" if ram else "direct", "total": total << 30}}}

        with (
            patch.object(probe, "_probe_hardware", return_value=sample.hardware),
            patch.object(probe, "_probe_pack", return_value=sample.pack),
            patch.object(probe, "_run_cmd", return_value=(0, "--ple-io", "")),
            patch.object(probe, "_run_gpu_plan", side_effect=plan),
        ):
            result = probe.probe_system("test.basalt", "engine", "bench", "device", ".")
        self.assertEqual(result.mode_plans["peer"]["ple_hosts"]["ram"]["total"], 200 << 30)
        self.assertEqual(result.gpu_plan["ple_hosts"]["ram"]["total"], 160 << 30)
        self.assertEqual(result.gpu_plan["ple_hosts"]["direct"]["total"], 80 << 30)

    def test_pool_checks_reuse_the_primary_plan(self):
        sample = make_probe()
        with (
            patch.object(probe, "_probe_hardware", return_value=sample.hardware),
            patch.object(probe, "_probe_pack", return_value=sample.pack),
            patch.object(probe, "_run_cmd", return_value=(0, "--spec", "")),
            patch.object(probe, "_run_gpu_plan", return_value=sample.gpu_plan) as plan,
        ):
            result = probe.probe_system("test.basalt", "engine", "bench", "device", ".")
        self.assertTrue(result.pool_eligible)
        self.assertEqual(result.supported_flags, ["--spec"])
        self.assertEqual(plan.call_count, 4)
        self.assertEqual(sum(c.args[2] == ["--gpu", "0"] for c in plan.call_args_list), 1)

    def test_probe_context_helpers(self) -> None:
        probe = make_probe()
        plan = {
            "memory": {
                "largest_context": {
                    "fp16": {"starts": 262144, "fits": 0},
                    "int8": {"starts": 524288, "fits": 0},
                }
            }
        }
        self.assertEqual(get_largest_context(plan)["fp16"]["starts"], 262144)
        self.assertEqual(
            get_largest_context({"largest_context": {"fp16": {"starts": 1}}}),
            {"fp16": {"starts": 1}},
        )

        hardware = HardwareInfo()
        with patch.dict(os.environ, {"CUDA_VISIBLE_DEVICES": "0,1"}):
            parse_nvidia_smi_csv(
                "0, Test GPU, 24576, 20000, 4, 16, 450, 570.86\n"
                "1, Test GPU 2, 8192, 7000, 4, 8, 130, 570.86\n",
                hardware,
            )
        self.assertEqual(len(hardware.gpus), 2)
        self.assertEqual(hardware.driver, "570.86")
        self.assertEqual(hardware.gpus[0].pcie, "4.0 x16")
        self.assertEqual(hardware.gpus[1].power_limit_w, 130.0)

    def test_failed_summary_write_preserves_previous_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            ledger = TrialLedger(tmp)
            path = ledger.save_json("summary.json", {"complete": True})
            with self.assertRaises(TypeError):
                ledger.save_json("summary.json", {"incomplete": object()})
            self.assertEqual(json.loads(path.read_text()), {"complete": True})
            self.assertEqual(list(Path(tmp).iterdir()), [path])

    def test_ledger_records_pick_snapshots_without_changing_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            ledger = TrialLedger(tmp)
            ledger.record_result({"trial_id": "t1", "config_key": "k1", "status": "OK", "tg_tps": 100})
            picks = {"fastest": {"trial_id": "t1", "title": "Fastest", "warnings": []}}
            ledger.record_picks("single", "tg_tps", picks)
            self.assertEqual([r["trial_id"] for r in TrialLedger(tmp).all_results()], ["t1"])
            lines = (Path(tmp) / "trials.jsonl").read_text(encoding="utf-8").splitlines()
            self.assertEqual(json.loads(lines[-1])["event"], "PICKS")
            self.assertEqual(json.loads(lines[-1])["picks"], picks)

    def test_resume_after_torn_record_keeps_next_pending_event(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "trials.jsonl"
            path.write_bytes(b'{"event":"RES')
            TrialLedger(tmp).record_pending("t002", "second", {})
            self.assertEqual(TrialLedger(tmp).get("second")["status"], "CRASHED_PREV")

    def test_bad_ledger_rows_do_not_hide_good_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "trials.jsonl"
            path.write_bytes(b'null\n[]\n{"event":"RESULT","config_key":"bad"}\n')
            ledger = TrialLedger(tmp)
            ledger.record_result(dict(trial_id="t003", config_key="valid", status="OK", tg_tps=100))
            self.assertEqual([r["trial_id"] for r in TrialLedger(tmp).all_results()], ["t003"])

    def test_ledger_resumes_results_and_marks_unfinished_trials(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ledger = TrialLedger(root)
            ledger.record_pending("t1", "key-1", {"max_context": 65536})
            ledger.record_result(
                {
                    "trial_id": "t1",
                    "config_key": "key-1",
                    "config": {"max_context": 65536},
                    "status": "OK",
                    "tg_tps": 100.0,
                }
            )
            self.assertEqual(ledger.get("key-1")["status"], "OK")
            saved = ledger.save_json("summary.json", {"trials": ledger.all_results()})
            self.assertEqual(json.loads(saved.read_text())["trials"][0]["status"], "OK")

            reopened = TrialLedger(root)
            self.assertEqual(reopened.get("key-1")["status"], "OK")
            reopened.record_pending("t2", "key-2", {"max_context": 131072})
            recovered = TrialLedger(root)
            self.assertEqual(recovered.get("key-2")["status"], "CRASHED_PREV")
            with (root / "trials.jsonl").open("a", encoding="utf-8") as handle:
                handle.write("not json\n")
            self.assertEqual(len(TrialLedger(root).all_results()), 2)


if __name__ == "__main__":
    unittest.main()
