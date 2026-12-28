"""CPU-only checks for capability-aware previews and adaptive Full runs."""
import io
import json
import subprocess
import unittest
from unittest.mock import Mock, patch

from test_optimizer import make_probe
from tools.optimize import checks, cli, diagnostics, drivers, factors, report
from tools.optimize.baselines import BaselineSummary


class PlanningTests(unittest.TestCase):
    def setUp(self):
        self.probe = make_probe()
        self.probe.profile.vram_tier = "mid"
        self.baseline = BaselineSummary("", 0)
        self.goal = factors.USE_CASES["single"]

    def levels(self, **kwargs):
        return {f.name: f.levels for f in factors.build_factor_space(
            self.probe, self.baseline, self.goal, **kwargs)}

    def test_workload_uses_supported_single_change(self):
        anchor = dict(kv="int8", max_context=8192, prompt_cache=6, suffix_draft=3)
        factors_list = [factors.Factor("prompt_cache", [0, 6, 12]), factors.Factor("suffix_draft", [0, 3, 5])]
        def candidate(goal, levels=("int8", "fp16")):
            return cli._workload_challenger(anchor, factors_list, levels, self.probe, self.goal, goal)
        self.assertEqual(candidate("conv"), dict(anchor, kv="fp16"))
        self.assertIsNone(candidate("conv", ["int8"]))
        self.assertEqual(candidate("chat"), dict(anchor, prompt_cache=12))
        self.assertEqual(candidate("coding"), dict(anchor, suffix_draft=5))

    def test_close_finish_matches_distinct_settings_and_retest_pair(self):
        saved = dict(status="OK", trial_id="t005", config={"source": "stock"},
                     config_key="reload", agg_tps=633.87, spread_pct=2)
        first = dict(saved, trial_id="t001", config_key="original", agg_tps=637.41)
        tuned = dict(saved, trial_id="t004", config={"spec": 4}, agg_tps=626.62)
        self.assertFalse(report.close_finish_note(saved, [first], "agg_tps"))
        note = report.close_finish_note(saved, [first, tuned, saved], "agg_tps")
        self.assertIn("t004", note)
        self.assertIn("1.14% gap", note)
        earlier = dict(tuned, trial_id="t003", agg_tps=632)
        saved["retest_pair"] = tuned["retest_pair"] = "t004"
        self.assertEqual(report.close_finish_note(saved, [earlier, first, tuned], "agg_tps"), note)

    def test_followup_margin_uses_only_successful_second_replies(self):
        sample = dict(ok=True, turn=1, ttft_s=.01, wall_s=.39, tokens=10, tps=25)
        rows = [sample, dict(sample, wall_s=.41), dict(sample, turn=0, wall_s=2),
                dict(sample, ok=False, wall_s=3)]
        service = checks.service_summary(1, rows, 6, 2, 10, 4)
        self.assertEqual(service["followup_ms"], 400)
        self.assertEqual(service["followup_spread_pct"], 5)
        base = dict(service=service, spread_pct=22.5)
        tuned = dict(service=dict(followup_ms=380, followup_spread_pct=1), spread_pct=20.7)
        self.assertEqual(cli._stock_gap(base, tuned, self.goal, "followup")[1], 5)
        del service["followup_spread_pct"]
        self.assertEqual(cli._stock_gap(base, tuned, self.goal, "followup")[1], 3)

    def test_stock_decision_uses_workload_and_measured_variation(self):
        base = dict(status="OK", context=8192, tg_tps=100, ttft_ms=100, pp_by_depth={"6144": 1000})
        tuned = dict(base, tg_tps=200, ttft_ms=130, pp_by_depth={"6144": 800})
        again = Mock(return_value=None)
        for workload in ("chat", "prefill"):
            self.assertIs(cli._stock_decision(base, tuned, self.goal, workload, again)[0], base)
        self.assertIs(cli._stock_decision(base, tuned, self.goal, "conv", again)[0], tuned)
        again.assert_not_called()
        noisy = dict(tuned, anomalies=["unstable"])
        self.assertIs(cli._stock_decision(base, noisy, self.goal, "conv", again)[0], base)
        again.assert_called_once_with(noisy, base)
        self.assertIsNone(cli._stock_gap(base, dict(tuned, context=2048), self.goal, "conv"))
        self.assertIsNone(cli._stock_gap({}, {}, self.goal, "conv"))
        self.assertIsNone(cli._stock_gap(base, tuned, self.goal, "service"))
        close = dict(base, tg_tps=102)
        again.return_value = (dict(close, tg_tps=108), base)
        self.assertIs(cli._stock_decision(base, close, self.goal, "conv", again)[0], again.return_value[0])
        again.return_value = (dict(close, status="FAIL"), base)
        self.assertIs(cli._stock_decision(base, close, self.goal, "conv", again)[0], base)

    def test_spark_probe_with_missing_nvml_memory(self):
        from tools.optimize import probe
        doc = dict(gpus=[dict(name="NVIDIA GB10", arch="12.1", vram_mib=None)],
                   ram=dict(total_mib=122880, available_mib=102400))
        replies = [(0, "v1", ""), (0, json.dumps(doc), ""), (0, "0, NVIDIA GB10, N/A, N/A, N/A, N/A, N/A, 580", "")]
        with patch.object(probe, "_run_cmd", side_effect=replies), patch.object(
                probe, "_detect_os_name", return_value="Linux"), patch.object(
                probe, "_cgroup_memory_limits", return_value=(96 << 30, 80 << 30)), patch.object(
                probe.sys, "platform", "linux"):
            hw = probe._probe_hardware("basalt", "", "")
        self.assertTrue(hw.unified_memory)
        self.assertEqual(hw.gpus[0].free_vram_mib, 81920)
        self.assertEqual(probe.classify_hardware(hw).total_vram_gib, 96)
        self.assertEqual(hw.gpus[0].power_limit_w, 0)
        hw.gpus[0].name, hw.gpus[0].arch = "RTX 5090", "12.0"
        probe._shared_memory(hw)
        self.assertFalse(hw.unified_memory)

    def test_spark_strategy_honors_pins(self):
        p = self.probe
        p.hardware.unified_memory = True
        p.hardware.gpus = p.hardware.gpus[:1]
        p.pack.has_ple = True
        p.valid_modes = []
        levels = self.levels()
        self.assertNotIn("ple_io", levels)
        self.assertNotIn("ple_row_cache", levels)
        self.assertEqual(levels["ram_reserve_mib"], [4096])
        self.assertIn("Spark", factors.capabilities(p)["strategy"][0])
        cfg = factors.recommend_instant_config(p, self.baseline, self.goal)
        self.assertNotIn("ple_io", cfg)
        pins = dict(ple_io="direct", ram_reserve_mib=1024)
        cfg = factors.recommend_instant_config(p, self.baseline, self.goal, pins=pins)
        for key, value in pins.items():
            self.assertEqual(cfg[key], value)

    def test_shared_fit_counts_host_device_and_both_reserves_once(self):
        p = self.probe
        p.hardware.unified_memory = True
        p.hardware.gpus = p.hardware.gpus[:1]
        p.hardware.ram_available_mib = 80 * 1024
        mem = dict(cards=[dict(used=60 << 30, reserve=1 << 30, free=2 << 30)],
                   host=dict(total=16 << 30, available=90 << 30))
        fit = factors.FitCache("fake", "pack", p)
        fit._run_plan = Mock(side_effect=lambda flags: factors.FitVerdict(True, "fits", memory=mem))
        cfg = dict(ram_reserve_mib=4096)
        result = fit.check(cfg)
        self.assertFalse(result.ok)
        self.assertEqual(result.free_vram_min_mib, -1024)
        row = cli._memory_previews(p, fit, cfg, [], [])[0]
        self.assertEqual(row["shared"]["remaining"], -(1 << 30))
        self.assertTrue(fit.check(dict(ram_reserve_mib=3072)).ok)
        zero = dict(ram_reserve_mib=0, vram_reserve_mib=0)
        self.assertIn("--ram-reserve-mib", fit.footprint_flags_for(zero, p))
        saved = factors.config_to_basalt_config(zero, "pack", p)
        self.assertEqual(saved["engine"]["ram-reserve-mib"], 0)
        self.assertEqual(saved["engine"]["vram-reserve-mib"], 0)
        self.assertIsNone(factors.shared_budget(p.hardware, {"cards": [{}]}, cfg))
        p.hardware.os_name = "Windows"
        self.assertIsNone(factors.shared_budget(p.hardware, mem, cfg))

    def test_reserve_validation_and_legacy_retries(self):
        for name in factors.RESERVES:
            with self.assertRaises(ValueError):
                self.levels(pins={name: -4096})
            with self.assertRaises(ValueError):
                self.levels(factor_overrides={name: [0, -1]})
            row = dict(config={name: 0}, engine_flags=[])
            self.assertFalse(cli._reserve_settings_match(row))
            row["engine_flags"] = ["--" + name.replace("_", "-"), "0"]
            self.assertTrue(cli._reserve_settings_match(row))
        self.assertTrue(cli._reserve_settings_match({"config": {"kv": "int8"}}))

    def test_incomplete_shared_fit_is_unconfirmed(self):
        p = self.probe
        p.hardware.unified_memory = True
        fit = factors.FitCache("fake", "pack", p)
        fit._run_plan = Mock(return_value=factors.FitVerdict(True, "fits", memory={"cards": [{}]}))
        verdict = fit.check({})
        self.assertFalse(verdict.ok)
        self.assertEqual(verdict.verdict, "unknown")
        self.assertIn("combined", verdict.why)
        with self.assertRaises(ValueError):
            factors.shared_budget(p.hardware, {}, {"ram_reserve_mib": -4096})

    def test_spark_context_search_respects_shared_headroom(self):
        p = self.probe
        p.hardware.unified_memory = True
        p.hardware.gpus = p.hardware.gpus[:1]
        fit = factors.FitCache("fake", "pack", p)

        def plan(flags):
            ctx = int(flags[flags.index("--max-context") + 1])
            self.assertEqual(flags[flags.index("--ram-reserve-mib") + 1], "4096")
            return factors.FitVerdict(True, "ram", memory=dict(
                cards=[dict(used=ctx << 20, reserve=1 << 30)],
                host=dict(total=3 << 30, available=16 << 30, ple_mode="ram"),
                context=ctx, kv="int8"))

        fit._run_plan = plan
        estimate = factors.memory_context(p, {"kv": "int8"}, [], {}, 16384, fit)
        self.assertEqual(estimate["tokens"], 8192)

    def test_pack_formats_and_dfly(self):
        from pathlib import Path
        from tools.optimize import probe
        self.assertEqual([probe._expert_label(i) for i in (204, 208, 212, 213, 227)],
                         ["STQ 3 bpw", "STQ 3.5 bpw", "STQ 4 bpw", "STQ 1 bpw", "STQ 4 bpw"])
        self.assertEqual(probe._detect_quant(None, {}, Path("pack"), [(14, 13, 14, 100)]), "Q6_K / Q5_K")
        self.assertEqual(probe._drafter_label({"dfly2": {"logit_correction_rank": 128}}, []), "DFly2.1")
        self.assertEqual(probe._drafter_label({}, ["dspark/gguf"]), "DSpark")
        self.assertEqual(probe._drafter_label({"assistant": {"source": "gemma4"}}, ["gguf"]), "Gemma Assistant")
        self.assertEqual(probe._drafter_label({"drafter": {"dir": "assistant"}}, ["gguf"]), "Drafter")
        self.assertEqual(probe._drafter_label({"dspark": {"source": "mtp"}}, ["gguf"]), "DSpark")
        self.assertEqual(probe._drafter_label({"dspark": {"source": "mtp"}}, ["dspark"]), "DSpark")
        self.assertEqual(probe._drafter_label({"dspark": {}, "assistant": None}, ["gguf"]), "")

    def test_adaptive_window_and_control(self):
        anchor = dict(status="OK", config=dict(spec=6), drafted=100, acceptance_pct=85)
        levels = [factors.Factor("spec", [4, 6, 8])]
        def windows(pins):
            return [c["spec"] for c in cli._controlled_trials(anchor, levels, self.probe, pins, True)]
        self.assertEqual(windows({}), [0, 8])
        anchor["acceptance_pct"] = 40
        self.assertEqual(windows({}), [0, 4])
        self.assertFalse(windows({"spec": 6}))
        anchor.update(context=4096, fixtures="conv", tg_tps=120, trial_id="t1")
        off = dict(anchor, config=dict(spec=0), tg_tps=100, trial_id="t2")
        self.assertIn("+20.0%", report._spec_comparison(anchor, [off]))
        self.assertFalse(report._spec_comparison(anchor, [dict(off, context=8192)]))

    def test_card_order_reaches_plan_benchmark_and_saved_profile(self):
        self.probe.profile.peer_gpus = "0,1"
        anchor = dict(status="OK", config=dict(gpu_topology="single"))
        levels = [factors.Factor("gpu_topology", ["single", "peer"]),
                  factors.Factor("gpu_share", ["auto", "2,1"])]
        choices = list(cli._controlled_trials(anchor, levels, self.probe, {}, False))
        self.assertEqual(len(choices), 3)
        reverse = choices[1]
        for flags in (factors.config_to_engine_flags(reverse, self.probe),
                      factors.FitCache.footprint_flags_for(reverse, self.probe)):
            self.assertEqual(flags[flags.index("--gpu") + 1], "1,0")
        saved = factors.config_to_basalt_config(reverse, "model", self.probe)
        self.assertEqual(saved["models"][0]["gpu"], "1,0")
        self.assertEqual(choices[2]["gpu_share"], "2,1")
        self.assertFalse(list(cli._controlled_trials(anchor, levels, self.probe, {}, True)))

    def test_reversed_profiles_round_trip_and_require_confirmed_fit(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "saved.json"
            for mode in ("peer", "split"):
                setattr(self.probe.profile, mode + "_gpus", "0,1")
                cfg = dict(gpu_topology=mode, gpu_order="reverse", max_context=4096)
                doc = factors.config_to_basalt_config(cfg, "test.basalt", self.probe)
                path.write_text(json.dumps(doc))
                _, saved = cli._comparison_candidate(path, "test.basalt", cfg, self.probe, {})
                self.assertEqual(saved["gpu_order"], "reverse")
                self.assertEqual(factors.config_to_basalt_config(saved, "test.basalt", self.probe), doc)
                fit = Mock()
                fit.check.return_value = factors.FitVerdict(True, "unknown")
                self.assertFalse(cli._trial_fit(fit, saved).ok)
                self.assertFalse(cli._trial_fit(None, saved).ok)
                fit.check.return_value = factors.FitVerdict(True, "ram")
                self.assertTrue(cli._trial_fit(fit, saved).ok)
            ledger = cli.TrialLedger(Path(tmp))
            ledger.record_pending("t1", "key", cfg)
            ledger.record_result(dict(trial_id="t1", config_key="key", config=cfg, status="OK"))
            events = [json.loads(line)["event"] for line in ledger.ledger_path.read_text().splitlines()]
            self.assertEqual(events, ["ORDERED_PENDING", "ORDERED_RESULT"])
            self.assertEqual(cli.TrialLedger(Path(tmp)).get("key")["config"], cfg)

    def test_registry_and_binary_must_agree(self):
        self.probe.flag_specs["spec"] = {"models": ["deepseek41"]}
        self.probe.supported_flags = ["--kv", "--spec"]
        self.assertNotIn("spec", self.levels())
        self.assertIn("spec", factors.capabilities(self.probe)["unavailable"])
        with self.assertRaisesRegex(ValueError, "spec is unavailable"):
            self.levels(pins={"spec": 4})
        self.probe.pack.arch = "deepseek41"
        self.assertIn("spec", self.levels())
        self.probe.supported_flags.remove("--spec")
        self.assertNotIn("spec", self.levels())

    def test_residency_depends_on_pack_and_installed_build(self):
        self.probe.flag_specs["kv-resident"] = {"value": "N|host|auto"}
        for arch, choices in [("mistral5", [0, "host"]), ("museglimmer", [0, "host", "auto"])]:
            self.probe.pack.arch = arch
            self.assertEqual(self.levels()["kv_resident"], choices)
            for value in choices[1:]:
                cfg = {"kv_resident": value}
                flags = factors.config_to_engine_flags(cfg, self.probe)
                self.assertEqual(flags[flags.index("--kv-resident") + 1], value)
                self.assertEqual(factors.config_to_basalt_config(cfg, "a", self.probe)["engine"]["kv-resident"], value)
            with self.assertRaises(ValueError):
                self.levels(pins={"kv_resident": 20480})
        self.probe.flag_specs["kv-resident"] = {"value": "N", "models": ["qwen35"]}
        self.assertNotIn("kv_resident", self.levels())

    def test_fixed_and_experimental_formats(self):
        self.probe.gpu_plan["kv"].update(supported=["int8", "k8v5"], experimental=["k8v5"])
        with self.assertRaises(ValueError):
            self.levels(factor_overrides={"kv": ["k8v5"]})
        self.assertEqual(self.levels(pins={"kv": "k8v5"}, include_experimental=True)["kv"], ["k8v5"])

    def test_model_specific_windows_and_priority(self):
        for arch, default, levels in [("mistral5", 4, [2, 3, 4]), ("hy4flash", 6, [2, 4, 6]),
                                      ("qwen35", 16, [8, 12, 16])]:
            self.probe.pack.arch = arch
            self.probe.gpu_plan["spec"] = default
            self.assertEqual(self.levels()["spec"], levels)
        self.probe.pack.arch = "deepseek41"
        names = list(self.levels())
        self.assertLess(names.index("draft_experts"), names.index("gpu_share"))

    def test_preview_uses_exact_values_and_rejects_mismatched_estimates(self):
        fit = Mock()
        mem = {"context": 8192, "kv": "int8", "cards": [{"visible": 1, "used": 42}]}
        fit.check.return_value = factors.FitVerdict(True, "fits", memory=mem)
        anchor = {"max_context": 8192, "kv": "int8"}
        rows = cli._memory_previews(self.probe, fit, anchor, [], [
            factors.Factor("max_context", [8192, 16384]), factors.Factor("kv", ["int8", "fp16"])])
        self.assertEqual(rows[0]["cards"], mem["cards"])
        self.assertEqual([r["verdict"] for r in rows], ["fits", "unknown", "unknown"])
        self.assertNotIn("cards", rows[1])
        self.assertEqual(fit.check.call_count, 3)
        self.assertFalse(cli._memory_previews(self.probe, None, anchor, [], []))

    def test_server_energy_integrates_only_scored_windows(self):
        log = diagnostics._Log(io.StringIO())
        self.probe.hardware.gpus[0].smi_index = 1
        self.probe.hardware.gpus[1].smi_index = 0
        peer = {"gpu_topology": "peer"}
        log.power = [(0, {0: 10, 1: 10}), (1.1, {0: 50, 1: 50}), (1.2, {0: 999}),
                     (1.5, {0: 200, 1: 100}), (2, {0: 999, 1: 999}),
                     (3.25, {0: 100, 1: 100}), (3.5, {0: 999, 1: 999})]
        with patch.object(diagnostics, "_current") as current:
            current.get.return_value = log
            windows = [(1, 1.75, 90), (3, 3.5, 50)]
            result = diagnostics.batch_power(self.probe, peer, windows)
            # 10 + 80 + 75 J during the first batch, then 100 J.
            self.assertEqual(result, dict(gpu_joules=265, power_tokens=140, power_samples=3,
                                          mean_gpu_w=212, peak_gpu_w=300, tokens_per_joule=0.5283))
            log.power[5] = (3.25, {0: 100})
            sparse = diagnostics.batch_power(self.probe, peer, windows)
            self.assertIn("Too few", sparse["power_note"])
            self.assertNotIn("tokens_per_joule", sparse)

    def test_efficiency_counts_only_complete_samples_for_active_cards(self):
        log = diagnostics._Log(io.StringIO())
        self.probe.hardware.gpus[0].smi_index = 1
        self.probe.hardware.gpus[1].smi_index = 0
        log.power = [(0, {1: 10, 0: 20}), (2, {1: 200, 0: 100}), (3, {0: 50}), (4, {0: 100, 1: 400})]
        with patch.object(diagnostics, "_current") as current:
            current.get.return_value = log
            result = {"status": "OK", "tg_tps": 150}
            peer = {"gpu_topology": "peer"}
            self.assertEqual(diagnostics.power_metrics(self.probe, {}, 1, result)["tokens_per_joule"], 0.5)
            self.assertEqual(diagnostics.power_metrics(self.probe, peer, 1, dict(result, agg_tps=200)),
                             dict(mean_gpu_w=400, peak_gpu_w=500, power_samples=2, tokens_per_joule=0.5))
            self.assertFalse(diagnostics.power_metrics(self.probe, peer, 3, result))
            self.probe.hardware.gpus[0].smi_index = -1
            self.assertFalse(diagnostics.power_metrics(self.probe, peer, 1, result))

    def test_thermal_reason_and_legacy_driver_fallback(self):
        log = diagnostics._Log(io.StringIO())
        def read(cmd, **kwargs):
            if "thermal" in cmd[2] and not log.thermal_events:
                return "0,10,20,95,4,1320,240,94,Active,Not Active"
            log.stop.set()
            return "0,10,20,95,4,1320,240,85"
        log.scoring.set()
        with patch.object(log.stop, "wait", return_value=False) as wait, patch.object(subprocess, "check_output", side_effect=read):
            log.sample([0])
        wait.assert_called_with(0.2)
        self.assertEqual(log.thermal_events, {0: 1})
        self.probe.hardware.gpus[0].smi_index = 1
        self.probe.hardware.gpus[1].smi_index = 0
        with patch.object(diagnostics, "_current") as current:
            current.get.return_value = log
            self.assertEqual(diagnostics.thermal_count(self.probe, {}), 0)
            self.assertEqual(diagnostics.thermal_count(self.probe, {"gpu_topology": "peer"}), 1)
        log.stop.clear()
        with patch.object(subprocess, "check_output", side_effect=[subprocess.CalledProcessError(1, "smi"),
                                                                  FileNotFoundError()]) as check:
            log.sample([0])
        self.assertNotIn("thermal", check.call_args.args[0][2])

    def test_close_repeats_keep_all_samples_within_budget(self):
        def batch(n):
            rows = [dict(test="tg conv", tokens=100, decode_ms=1000, repetition=i + 1) for i in range(n)]
            return subprocess.CompletedProcess([], 0, json.dumps({"results": rows}), "")
        for incumbent, expected in [(99, 5), (120, 3), (0, 3)]:
            with patch.object(subprocess, "run", side_effect=[batch(3), batch(2)]):
                r = drivers.run_bench_trial("bench", "a", {}, self.probe, self.goal, reps=3,
                                            repeat_close=True, contender_tps=incumbent)
                self.assertEqual(r["valid_reps"], expected)

    def test_only_repeated_controlled_losses_prune(self):
        knobs = [factors.Factor("spec", [4, 8])]
        rows = [dict(status="OK", valid_reps=3, spread_pct=2, tg_tps=rate, config=dict(spec=spec, kv=kv))
                for kv in ["int8", "fp16"] for spec, rate in [(4, 100), (8, 80)]]
        self.assertEqual(cli._screen_levels(knobs, rows, "tg_tps")[0].levels, [4])
        rows[-1]["anomalies"] = ["thermal"]
        self.assertEqual(cli._screen_levels(knobs, rows, "tg_tps")[0].levels, [4, 8])

    def test_comparison_requires_matching_workloads(self):
        single = dict(status="OK", trial_id="t1", fixtures="conv", context=4096, tg_tps=100,
                      pp_by_depth={"2048": 100}, config={"kv": "fp8"},
                      fit_placements=[dict(total_experts=10, host_experts=6)])
        peer = dict(single, trial_id="t2", tg_tps=120, pp_by_depth={"2048": 90},
                    config={"kv": "fp8", "gpu_topology": "peer"},
                    fit_placements=[dict(total_experts=10, host_experts=2)])
        note = report._placement_comparison(peer, [single, peer])
        for part in ("+20.0% decode", "-10.0% prefill", "40% to 80%"):
            self.assertIn(part, note)
        for change in (dict(context=2048), dict(fixtures="prose"), dict(config={"kv": "int8"}),
                       dict(cached=True), dict(anomalies=["clock"])):
            self.assertFalse(report._placement_comparison(peer, [single | change]))
