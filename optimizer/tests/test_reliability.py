import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import test_optimizer as fixtures
from tools.optimize import cli, checks, drivers, report
from tools.optimize.publication import Publication
from tools.optimize.state import TrialLedger


class Reliability(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.machine = fixtures.make_probe()
        self.machine.hardware.engine_version = "0.10.0"
        self.loads = []

    def run_goal(self, goal, rates=(), stop=None, resume=(), expected=0, validated=True):
        self.loads.clear()

        def measure(_bin, _model, cfg, probe, uc, **kw):
            i = len(self.loads)
            self.loads.append(cfg)
            if i == stop:
                return dict(status="ERROR", error="RAM critical (1022 MiB free)", tg_tps=0)
            row = dict(status="OK", tg_tps=100+i, agg_tps=200+i, fixtures=uc.fixtures,
                       context=cfg["max_context"], pp_tps=1500, valid_reps=3)
            if goal == "service":
                row["service"] = dict(failed=0, unstarted=0, median_latency_ms=50, attempted=2, within_targets=0,
                                      goodput_rps=rates[i] if rates else 0)
            if goal == "quality":
                row["answers"] = [dict(name="Arithmetic", status="unavailable")]
            return row

        args = ["test.basalt", "--json", "--run", "--quick", "--use-case", "single",
                "--no-fit-prune", "--no-probe-ceiling", "--community-dir", str(self.root),
                "--workload", goal, "--resume" if resume else "--out", str(self.root), *resume]
        with (patch.object(cli, "probe_system", return_value=self.machine),
              patch.object(cli, "MeasurementCache", return_value=Mock(
                  fingerprint="stable", enabled=False, **{"get.return_value": None})),
              patch.object(cli, "run_bench_trial", side_effect=measure),
              patch.object(cli, "run_server_trial", side_effect=measure),
              patch.object(cli, "_validate_config", return_value=validated),
              contextlib.redirect_stdout(io.StringIO()) as output,
              contextlib.redirect_stderr(io.StringIO()) as errors):
            self.assertEqual(cli.main(args), expected, errors.getvalue())
        return json.loads(output.getvalue())

    def test_zero_loses_to_stock(self):
        doc = self.run_goal("service", [1, 0, 0])
        self.assertEqual(doc["recommendation"]["trial_id"], "t001")
        self.assertNotEqual(doc["recommendation"]["confidence"], "High")

    def test_stop_before_retest(self):
        self.assertIn("RAM critical", self.run_goal("auto", stop=2, expected=1)["error"])
        self.assertEqual(len(self.loads), 3)

    def test_stop_inside_retest(self):
        self.run_goal("auto", stop=3, expected=1)
        self.assertEqual(len(self.loads), 4)
        self.assertIn("RAM critical", TrialLedger(self.root).all_results()[-1]["error"])

    def test_declined_and_failed_fallback(self):
        self.run_goal("quality")
        old = {p: p.read_bytes() for p in self.root.iterdir()}
        doc = self.run_goal("quality", resume=["--accept-speed-fallback"], validated=False, expected=1)
        self.assertTrue(doc["publication_failed"])
        self.assertEqual(old, {p: p.read_bytes() for p in self.root.iterdir()})
        self.machine.hardware.engine_version = "0.12.0"
        self.run_goal("quality", resume=["--accept-speed-fallback"], expected=2)
        self.assertFalse(self.loads)
        self.assertFalse((self.root / "basalt_config.json").exists())

    def test_upgrade(self):
        self.run_goal("auto")
        old = (self.root / "probe.json").read_bytes()
        self.machine.hardware.engine_version = "0.12.0"
        self.run_goal("auto", resume=["--retry-flagged"], expected=2)
        self.assertFalse(self.loads)
        self.assertEqual(old, (self.root / "probe.json").read_bytes())

    def test_report_only(self):
        for goal in ("quality", "service"):
            self.root = self.root / goal
            self.root.mkdir()
            config = self.root / "basalt_config.json"
            config.write_text("previous")
            doc = self.run_goal(goal)
            self.assertFalse(doc["valid"])
            self.assertEqual(config.read_text(), "previous")
            self.assertFalse(doc["fallback"]["accepted"])
            saved = self.run_goal(goal, resume=["--accept-speed-fallback"])
            self.assertTrue(saved["valid"])
            self.assertTrue(saved["fallback"]["accepted"])
            self.assertIn("Selected for speed", saved["recommendation"]["reason"])
            self.assertIn("Saved for speed", (self.root / "report.html").read_text())
            self.assertFalse(self.loads)

    def test_rollback_after_each_replace(self):
        ledger = TrialLedger(self.root)
        pub = Publication(ledger, self.root / "basalt_config.json", self.root / "report.html")
        for file in pub.paths.values():
            file.write_text("old")
        replace = Path.replace
        for target in pub.paths.values():
            failed = []
            def fail_once(path, dest):
                if dest == target and not failed:
                    failed.append(dest)
                    raise OSError("disk error")
                return replace(path, dest)
            for key in ("config", "html"):
                pub.stage(key).write_text("new")
            with patch.object(Path, "replace", fail_once), self.assertRaises(OSError):
                pub.commit(dict(valid=True), {}, {})
            self.assertTrue(all(f.read_text() == "old" for f in pub.paths.values()))
            self.assertFalse(pub.marker.exists())

    def test_interrupted_recovery(self):
        ledger = TrialLedger(self.root)
        pub = Publication(ledger, self.root / "basalt_config.json", self.root / "report.html")
        config = pub.paths["config"]
        config.write_text("old")
        pub.stage("config").write_text("new")
        pub.stage("html").write_text("report")
        replace = Path.replace
        def interrupt(path, dest):
            if dest == pub.paths["html"]:
                raise OSError("interrupted")
            return replace(path, dest)
        with patch.object(Path, "replace", interrupt), patch.object(pub, "recover"), self.assertRaises(OSError):
            pub.commit(dict(valid=True), {}, {})
        self.assertEqual(config.read_text(), "new")
        Publication(ledger,config,pub.paths["html"]).recover()
        self.assertEqual(config.read_text(), "old")
        self.assertFalse(pub.marker.exists())

    def test_report_write_failure(self):
        self.run_goal("auto")
        old = {p: p.read_bytes() for p in self.root.iterdir() if p.suffix in (".html", ".json")}
        with patch.object(cli, "write_html_report", side_effect=OSError("disk error")):
            self.run_goal("auto", expected=1)
        self.assertEqual(old, {p: p.read_bytes() for p in old})

    def test_context_probe_stops_immediately(self):
        with (patch.object(drivers, "run_bench_trial", return_value=dict(status="ERROR", error="RAM ran out")) as run,
              self.assertRaises(drivers.HostMemoryStop)):
            drivers.probe_context_ceiling("bench", "model", {"max_context": 2048},
                                          self.machine, cli.USE_CASES["single"])
        run.assert_called_once()

    def test_service_repeats(self):
        for rates, expected in (([0, 0, 1], None), ([0, 0, 0], None), ([2, 1, 3], 100), ([1], None)):
            stages = [[dict(goodput_rps=rate, attempted=2, failed=0, unstarted=0)] for rate in rates]
            with patch.object(checks, "sustained", side_effect=stages) as run:
                service = checks.measure_service(0, "model", 1, SimpleNamespace(), None, float("inf"), len(rates))
            self.assertEqual(run.call_count, len(rates))
            self.assertEqual(service["goodput_spread_pct"], expected)
            self.assertEqual(service["goodput_rps"], sorted(rates)[len(rates)//2])
        with self.assertRaises(TimeoutError):
            checks.measure_service(0, "model", 1, SimpleNamespace(), None, 0, 3)

    def test_service_margin_and_zero(self):
        goal = cli.USE_CASES["single"]
        def trial(rate):
            return dict(status="OK", spread_pct=92, tg_tps=100,
                        service=dict(goodput_rps=rate, failed=0, unstarted=0))
        for left,right in [(0,1),(1,0)]:
            winner,_ = cli._stock_decision(trial(left), trial(right), goal, "service", self.fail)
            self.assertEqual(winner["service"]["goodput_rps"], 1)
        self.assertEqual(cli._stock_gap(trial(1), trial(1.1), goal, "service")[1], 3)
        self.assertFalse(cli._completed(dict(trial(0), service=dict(failed=0, unstarted=0)), "service"))

    def test_partial_quality(self):
        fast = dict(tg_tps=200, answers=[dict(name="one",status="failed"),dict(name="two",status="passed")])
        slow = dict(tg_tps=50, answers=[dict(name="one",status="passed"),dict(name="two",status="unavailable")])
        self.assertIs(report.workload_pick([fast,slow], "tg_tps", "quality", fast)[0], slow)

    def test_numeric(self):
        for text in ("37,000", "37%", "37e5", "37 or 38", "37, actually 38"):
            self.assertFalse(checks._leading_expected("Arithmetic", text), text)
