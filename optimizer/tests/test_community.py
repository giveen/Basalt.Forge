"""CPU-only regressions for community ranking and the Quick reference gate."""
import io
import json
import sys
import tarfile
import tempfile
import unittest
from datetime import date
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from refresh_community import compact, refresh, supported_version
from tools.optimize.baselines import SNAPSHOT, community_source, load_community_runs, match_baseline
from tools.optimize.probe import GpuInfo, HardwareInfo, PackInfo, ProbeResult, classify_hardware


class CommunityTests(unittest.TestCase):
    def test_committed_snapshot_contains_only_supported_engines(self):
        rows = SNAPSHOT.read_text(encoding="utf-8").splitlines()
        self.assertTrue(rows)
        self.assertEqual(len(rows), int(SNAPSHOT.with_suffix(".info").read_text(encoding="utf-8").split()[0]))
        for row in rows:
            self.assertIsNotNone(compact(row))

    def test_community_version_floor(self):
        for version in ("0.10.0", "v0.10.0", "0.10.0+build.1", "0.10.1", "0.12.0", "1.0.0"):
            with self.subTest(version=version):
                self.assertTrue(supported_version(version))
        for version in ("0.9.99", "v0.10.0-rc.1", "0.10", "0.11.bad", "unknown", None, 1):
            with self.subTest(version=version):
                self.assertIsNone(compact(json.dumps(self.row | {"engine_version": version})))
        self.assertIsNone(compact(json.dumps({"model": "test", "gpus": [self.card]})))

    def test_release_archive_uses_snapshot_unless_overridden(self):
        source = community_source(self.root, None)
        self.assertEqual(Path(source), SNAPSHOT)
        rows = load_community_runs(source)
        self.assertTrue(rows)
        self.assertTrue(all(r["model"] and r["gpus"] for r in rows))
        self.assertEqual(community_source(self.root, str(self.root)), str(self.root))
        local = self.root / "docs/community"
        (local / "runs").mkdir(parents=True)
        self.assertEqual(community_source(self.root, None), str(local))

    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        (self.root / "runs").mkdir()
        hw = HardwareInfo(
            ram_total_mib=247 * 1024, ram_gbps=72, engine_version="0.11.0",
            gpus=[GpuInfo(0, "RTX 5090", "12.0", 32607, power_limit_w=475),
                  GpuInfo(1, "RTX 5060 Ti", "12.0", 8151)],
        )
        self.probe = ProbeResult(
            hw, PackInfo("test.basalt", model="Inkling-2-Mini", quant="NVFP4"),
            [], {}, {"kv": {"supported": ["int8", "fp16"]}}, ["peer"], False,
            profile=classify_hardware(hw),
        )
        self.card = {"name": "RTX 5090", "vram_gib": 32, "power_w": 475}
        self.row = {
            "model": "Inkling-2-Mini", "quant": "NVFP4", "kv": "int8",
            "submitter": "one", "date": "2026-12-11", "preset": "community-1",
            "engine_version": "0.10.0", "gpus": [self.card], "os": "Linux",
            "ram_gib": 247, "ram_gbps": 72.3, "decode_tps": 616.2,
            "decode_conv_tps": 377.7, "prefill_16k_tps": 18469.6,
            "engine_args": "--gpu 0 --max-context 63233 --kv int8",
        }

    def match(self, *changes, mode=""):
        for i, change in enumerate(changes):
            (self.root / "runs" / f"{i}.json").write_text(json.dumps(self.row | change), encoding="utf-8")
        return match_baseline(self.probe, self.root, gpu_mode_filter=mode, today=date(2026, 12, 16))

    def test_refresh_counts_only_current_runs_and_preserves_cache_on_empty_update(self):
        cache = self.root / "community.cache"

        def download(versions):
            commit = {"sha": "a" * 40, "commit": {"committer": {"date": "2027-01-01"}}}
            data = io.BytesIO()
            with tarfile.open(fileobj=data, mode="w:gz") as archive:
                for i, version in enumerate(versions):
                    record = json.dumps(self.row | {"engine_version": version}).encode()
                    entry = tarfile.TarInfo(f"basalt/docs/community/runs/model/{i}.json")
                    entry.size = len(record)
                    archive.addfile(entry, io.BytesIO(record))
            data.seek(0)
            with patch("refresh_community.urlopen", side_effect=[io.BytesIO(json.dumps(commit).encode()), data]):
                return refresh(cache)

        self.assertTrue(download(["0.9.0", None, "0.10.0"]).startswith("1 records"))
        saved = cache.read_bytes()
        header, record = saved.splitlines()
        self.assertEqual(json.loads(record)["engine_version"], "0.10.0")
        with self.assertRaisesRegex(ValueError, "No supported"):
            download(["0.9.0", None])
        self.assertEqual(cache.read_bytes(), saved)

    def test_refresh_cache_and_fallback(self):
        cache = self.root / "community.cache"
        with patch("tools.optimize.baselines.UPDATED", cache):
            cache.write_text("1 records\n" + compact(json.dumps(self.row)) + "\n")
            self.assertEqual(load_community_runs(community_source(self.root, None))[0]["model"], self.row["model"])
            old = json.dumps(self.row | {"engine_version": "0.9.0"})
            cache.write_text("2 records\n" + old + "\n" + compact(json.dumps(self.row)) + "\n")
            self.assertEqual([r["engine_version"] for r in load_community_runs(cache)], ["0.10.0"])
            cache.write_text("1 records\n" + old + "\n")
            self.assertEqual(load_community_runs(cache), load_community_runs(SNAPSHOT))
            cache.write_text("corrupted\n")
            self.assertEqual(load_community_runs(cache), load_community_runs(SNAPSHOT))
            with self.assertRaises(ValueError):
                compact('{"model":"abc","gpus":[42]}')

    def test_mismatched_drafter_cannot_skip_measurements(self):
        self.probe.pack.drafter_label = "DFlash2"
        row = self.match({"engine_args": self.row["engine_args"] + " --drafter mtp"}).top_matches[0]
        self.assertIn("different drafter", row.eligibility_reasons)
        self.assertFalse(row.early_stop_eligible)

    def test_bitrate_spelling_and_unknown_bitrate(self):
        self.probe.pack.quant = "STQ 4 bpw"
        self.assertTrue(self.match({"quant": "stq-4.0bpw"}).top_matches[0].early_stop_eligible)
        for label in ("STQ 3.5 bpw", "STQ"):
            self.assertFalse(self.match({"quant": label}).top_matches[0].early_stop_eligible)

    def test_padded_unknown_formats_are_not_targets(self):
        for label in ("STQ", "MIXED"):
            self.probe.pack.quant = label
            self.assertFalse(self.match({"quant": " " + label + " "}).top_matches[0].early_stop_eligible)

    def test_one_close_source_is_eligible(self):
        match = self.match({}).top_matches[0]
        self.assertTrue(match.early_stop_eligible)
        self.assertEqual((match.confidence, match.independent_sources), ("medium", 1))
        self.assertLessEqual(match.similarity, 100)

    def test_deepseek_storage_label_requires_matching_engine_argument(self):
        self.probe.pack.arch = "deepseek41"
        self.probe.pack.model = self.row["model"] = "DeepSeek-V4.1-Flash"
        self.probe.gpu_plan["kv"]["supported"] = ["fp8", "fp16"]
        self.row["kv"] = "fp8+fp4"
        match = self.match({"engine_args": "--gpu 0 --kv fp8"}).top_matches[0]
        self.assertEqual(match.kv, "fp8")
        self.assertTrue(match.early_stop_eligible)
        self.assertFalse(self.match({"engine_args": "--kv fp16"}).top_matches[0].early_stop_eligible)

    def test_single_card_score_ignores_idle_cards(self):
        self.probe.hardware.gpus[1].vram_mib = 32768
        self.probe.profile.total_vram_gib = 64
        auto = self.match({}).top_matches[0]
        self.assertTrue(auto.early_stop_eligible)
        self.probe.hardware.gpus.pop()
        self.probe.profile = classify_hardware(self.probe.hardware)
        self.assertEqual(auto.similarity, self.match({}).top_matches[0].similarity)

    def test_old_or_unversioned_local_runs_cannot_influence_defaults(self):
        summary = self.match({"engine_version": "0.9.0", "decode_tps": 9999},
                             {"engine_version": None}, {"submitter": "current"})
        self.assertEqual(summary.total_rows_for_model, 1)
        self.assertEqual([m.submitter for m in summary.top_matches], ["current"])

    def test_incomparable_rows_remain_hints(self):
        for change in [
            {"date": "2026-01-01"}, {"date": "2026-12-17"}, {"date": None},
            {"engine_args": "--gpu 0,1 --kv int8"}, {"engine_args": "--gpu 0 --kv fp16"},
            {"kv": "invalid", "engine_args": "--gpu 0 --kv invalid"},
            {"preset": "custom"}, {"submitter": ""}, {"os": "Windows"},
            {"quant": "MXFP4"}, {"engine_version": "0.13.0"}, {"engine_version": "1.8.0"},
            {"decode_conv_tps": "NaN"}, {"prefill_16k_tps": "inf"},
            {"decode_tps": []}, {"gpus": [self.card | {"name": "RTX 5090 Laptop"}]},
            {"gpus": [self.card | {"vram_gib": 24}]}, {"gpus": [self.card | {"power_w": 200}]},
        ]:
            with self.subTest(change=change):
                match = self.match(change).top_matches[0]
                self.assertFalse(match.early_stop_eligible)
                self.assertTrue(match.eligibility_reasons)
                self.assertEqual(match.confidence, "low")

    def test_repeated_submissions_have_one_vote_and_conflicts_disable_stopping(self):
        duplicate = {"submitter": "ONE", "date": "2026-12-10", "decode_conv_tps": 1}
        summary = self.match({}, duplicate, {"submitter": "two"})
        self.assertEqual(summary.total_rows_for_model, 3)
        self.assertEqual(len(summary.top_matches), 2)
        for match in summary.top_matches:
            self.assertEqual((match.confidence, match.independent_sources), ("high", 2))
        conflict = self.match({}, duplicate, {"submitter": "two", "prefill_16k_tps": 2000})
        self.assertTrue(all(not m.early_stop_eligible for m in conflict.top_matches))

    def test_one_outlier_cannot_set_or_veto_a_corroborated_target(self):
        result = self.match({"decode_conv_tps": 1}, {"submitter": "two"},
                            {"submitter": "three", "decode_conv_tps": 395})
        self.assertEqual([m.confidence for m in result.top_matches], ["high", "high", "low"])
        self.assertEqual(result.top_matches[-1].submitter, "one")
        self.assertFalse(result.top_matches[-1].early_stop_eligible)

    def test_unknown_local_version_disables_early_stop(self):
        self.probe.hardware.engine_version = ""
        self.assertFalse(self.match({}).top_matches[0].early_stop_eligible)

    def test_multi_gpu_requires_every_card_to_match(self):
        peer = {"engine_args": "--gpu 0,1 --gpu-mode peer --kv int8"}
        secondary = {"name": "RTX 5060 Ti", "vram_gib": 8}
        for name, expected in [("RTX 5060 Ti", True), ("RTX 5060", False)]:
            result = self.match(peer | {"gpus": [self.card, secondary | {"name": name}]}, mode="peer")
            self.assertEqual(result.top_matches[0].early_stop_eligible, expected)

    def test_bad_files_do_not_hide_a_valid_run(self):
        (self.root / "runs" / "bad.json").write_bytes(b"\xff")
        result = self.match({"gpus": [None]}, {}, {"model": "another pack"})
        self.assertEqual(result.total_rows_for_model, 1)
        self.assertTrue(result.top_matches[0].early_stop_eligible)
