"""CPU-only regressions for persisted Basalt Forge measurements."""
import json
import contextlib
import io
import sys
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from tools.model_file import HEADER_BYTES, build_header
from tools.optimize.factors import USE_CASES
from tools.optimize.probe import GpuInfo, HardwareInfo, PackInfo, ProbeResult
from tools.optimize.state import MeasurementCache
from tools.optimize import cli


class MeasurementCacheTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.folder = self.root / "cache"
        self.engine = self.root / "engine"
        self.bench = self.root / "bench"
        self.fixture = self.root / "data/bench/test/conv.ids"
        self.fixture.parent.mkdir(parents=True)
        for p in (self.engine, self.bench, self.fixture):
            p.write_bytes(b"original")
        self.model = self.root / "pack-01.basalt"
        self.shard = self.root / "pack-02.basalt"
        size = HEADER_BYTES + 1
        self.model.write_bytes(build_header(0, 1, b"x"*32, size, [], [size]) + b"x")
        self.shard.write_bytes(build_header(1, 1, b"x"*32, size, []) + b"x")
        hw = HardwareInfo(driver="test", gpus=[GpuInfo(0, "test", "arch", 16384)])
        self.probe = ProbeResult(hw, PackInfo(str(self.model)), [], {}, {}, [], False)
        self.uc = USE_CASES["single"]
        self.result = dict(status="OK", tg_tps=123, pp_tps=4321, elapsed_s=12, context=16384)

    def cache(self, enabled=True):
        return MeasurementCache(self.folder, self.root, self.engine, self.bench,
                                self.model, self.probe, enabled=enabled)

    def test_cli_reuses_only_after_current_fit_check(self):
        from test_optimizer import make_probe
        def run(name):
            with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
                status = cli.main([str(self.model), "--basalt-root", str(self.root),
                                   "--engine-bin", str(self.engine), "--bench-bin", str(self.bench),
                                   "--json", "--run", "--quick", "--use-case", "single",
                                   "--reuse-measurements", "--max-runs", "1", "--out", str(self.root / name)])
                return status, json.loads(out.getvalue())
        with (
            patch.object(cli, "probe_system", return_value=make_probe()),
            patch.object(cli, "_validate_config", return_value=True),
            patch.object(cli.FitCache, "check") as fit,
            patch.object(cli, "run_bench_trial", return_value=self.result) as bench,
        ):
            fit.return_value.ok = True
            fit.return_value.verdict = "fits"
            fit.return_value.placements = [{"total_experts": 10, "host_experts": 0}]
            fit.return_value.experts_on_gpu_share = 1.0
            fit.return_value.host_ram_mib = 512
            self.assertFalse(run("first")[1]["recommendation"]["cached"])
            fit.return_value.verdict = "ram"
            _, second = run("second")
            self.assertTrue(second["recommendation"]["cached"])
            self.assertEqual(second["trials"][0]["fit_verdict"], "ram")
            self.assertEqual(second["trials"][0]["fit_placements"][0]["host_experts"], 0)
            self.assertEqual(second["trials"][0]["experts_on_gpu_share"], 1.0)
            bench.assert_called_once()
            fit.return_value.ok = False
            fit.return_value.why = "no free memory"
            code, doc = run("third")
            self.assertEqual(code, 1)
            self.assertEqual(doc["trials"][0]["status"], "SKIP_PRED")
            self.assertIn("no free memory", doc["error"])
            self.assertTrue(doc["trials"][0]["config"])
            self.assertEqual(fit.call_count, 3)
            bench.assert_called_once()

    def test_opt_in_and_repeat(self):
        cache = self.cache(False)
        cache.put("a", self.uc, self.result)
        self.assertFalse(self.folder.exists())
        self.assertTrue(cache.fingerprint)
        self.assertEqual(cache.fingerprint, self.cache().fingerprint)
        self.cache().put("a", self.uc, self.result)
        self.assertIsNone(cache.get("a", self.uc))
        hit = self.cache().get("a", self.uc)
        self.assertTrue(hit["cached"])
        self.assertEqual(hit["elapsed_s"], 0)
        self.assertEqual(hit["measured_elapsed_s"], 12)
        self.assertEqual(hit["tg_tps"], 123)

    def test_files_change_during_run_or_between_runs(self):
        for p in (self.engine, self.bench, self.fixture, self.model, self.shard):
            with self.subTest(path=p):
                cache = self.cache()
                cache.put("a", self.uc, self.result)
                p.write_bytes(p.read_bytes() + b"y")
                self.assertIsNone(cache.get("a", self.uc))
                self.assertIsNone(self.cache().get("a", self.uc))
        self.shard.unlink()
        self.assertIsNone(self.cache().fingerprint)

    def test_options_and_machine_identity(self):
        cache = self.cache()
        cache.put("a", self.uc, self.result)
        self.assertIsNone(cache.get("b", self.uc))
        self.assertIsNone(cache.get("a", replace(self.uc, fixtures="conv")))
        self.probe.hardware.ram_gbps = 100
        self.assertEqual(cache.fingerprint, self.cache().fingerprint)
        self.probe.hardware.driver = "new"
        self.assertIsNone(self.cache().get("a", self.uc))
        self.probe.hardware.driver = "test"
        self.probe.hardware.gpus[0].power_limit_w = 100
        self.assertIsNone(self.cache().get("a", self.uc))

    def test_expiry_is_measured_from_live_trial(self):
        cache = self.cache()
        with patch("tools.optimize.state.time.time", return_value=1000):
            cache.put("a", self.uc, self.result)
        with patch("tools.optimize.state.time.time", return_value=1001):
            cache.put("a", self.uc, cache.get("a", self.uc))
        for when in (999, 1000 + cache.TTL):
            with patch("tools.optimize.state.time.time", return_value=when):
                self.assertIsNone(cache.get("a", self.uc))

    def test_server_requires_complete_waves(self):
        cache = self.cache()
        uc = USE_CASES["agents"]
        trial = dict(self.result, pp_tps=0, agg_tps=400, streams_ok=3, streams_total=4)
        cache.put("a", uc, trial)
        self.assertIsNone(cache.get("a", uc))
        trial["streams_ok"] = 4
        cache.put("a", uc, trial)
        self.assertEqual(cache.get("a", uc)["agg_tps"], 400)
        self.assertIsNone(cache.get("a", replace(uc, parallel=8)))

    def test_invalid_results_and_partial_writes(self):
        cache = self.cache()
        for change in ({"status": "OOM"}, {"tg_tps": float("nan")}, {"pp_tps": 0}):
            cache.put("a", self.uc, {**self.result, **change})
            self.assertIsNone(cache.get("a", self.uc))
        cache.put("a", self.uc, self.result)
        path, = self.folder.iterdir()
        with patch.object(Path, "replace", side_effect=OSError("disk full")):
            cache.put("a", self.uc, dict(self.result, tg_tps=777))
        self.assertEqual(cache.get("a", self.uc)["tg_tps"], 123)
        self.assertEqual(list(self.folder.iterdir()), [path])
        doc = json.loads(path.read_bytes())
        doc["result"]["tg_tps"] = 888
        path.write_text(json.dumps(doc))
        self.assertIsNone(cache.get("a", self.uc))
        path.write_bytes(b'{"result":')
        self.assertIsNone(cache.get("a", self.uc))
