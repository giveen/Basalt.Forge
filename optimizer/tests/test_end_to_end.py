"""Run the whole optimizer the way Forge does, against a fake Basalt engine."""
import contextlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

OPTIMIZER = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(OPTIMIZER), str(Path(__file__).parent)]

import fake_engine  # noqa: E402

# The two trials of a real Quick run of this model with Basalt v0.11.0.
FIRST, SECOND = fake_engine.RECORDED["trials"]
STOCK = dict(FIRST, decode=75.0)


class EndToEnd(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="forge test ")
        self.addCleanup(tmp.cleanup)
        # Every path has a space, as in "C:\Users\First Last".
        self.basalt = Path(tmp.name).resolve() / "Basalt install"
        self.run_dir = self.basalt.parent / "Forge runs" / "run 1"
        self.profile = self.run_dir / "basalt_config.json"

    def start(self, *extra, mode="--quick", action="--run"):
        # The arguments Forge passes for a Single stream Quick run. The binaries
        # are named because the fake engine is a .cmd on Windows. The empty community
        # folder keeps new community results from changing the plan.
        return subprocess.Popen(
            [sys.executable, str(OPTIMIZER / "run_optimizer.py"),
             "--basalt-root", str(self.basalt), "--model", str(self.model), "--json", action,
             "--out", str(self.run_dir), "--config-out", str(self.profile),
             "--html", str(self.run_dir / "report.html"), "--use-case", "single", mode, "--no-vision",
             "--engine-bin", str(self.engine), "--bench-bin", str(self.bench),
             "--community-dir", str(self.basalt), *extra],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
            env={**os.environ, "PYTHONUTF8": "1"}, start_new_session=True)

    def install(self, *runs):
        self.engine, self.bench, self.model = fake_engine.install(self.basalt, runs)

    def finish(self, process):
        try:
            stdout, stderr = process.communicate(timeout=60)
        except subprocess.TimeoutExpired:
            self.stop(process)
            raise
        self.assertTrue(stdout, stderr)
        return process.returncode, json.loads(stdout), stderr

    def stop(self, process):
        """Stop the run and everything it started, as Forge's Stop button does."""
        if os.name == "nt":
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
        else:
            with contextlib.suppress(ProcessLookupError):  # it already ended
                os.killpg(process.pid, signal.SIGTERM)
        process.communicate(timeout=10)

    def trials(self):
        """The latest result of each trial, by id."""
        rows = map(json.loads, (self.run_dir / "trials.jsonl").read_text(encoding="utf-8").splitlines())
        return {row["trial_id"]: row for row in rows if row["event"] == "RESULT"}

    def test_full_preview_prices_profiles_without_benchmarking(self):
        self.install()
        code, outcome, stderr = self.finish(self.start(mode="--full", action="--plan-only"))
        self.assertEqual(code, 0, stderr)
        self.assertEqual(outcome["capabilities"]["arch"], "gemma4")
        rows = outcome["memory_previews"]
        self.assertIn("cards", rows[0])
        self.assertEqual(rows[0]["context"], outcome["anchor"]["max_context"])
        self.assertGreater(len(rows), 1)
        self.assertLessEqual(len(rows), 10)
        self.assertEqual(fake_engine.benchmarks(self.basalt), [])
        self.assertFalse(self.profile.exists())

    def test_close_full_trials_repeat_within_the_run_limit(self):
        self.install(*[FIRST] * 8)
        code, outcome, stderr = self.finish(self.start("--max-runs", "3", "--pin", "max_context=32768",
                                                      "--no-probe-ceiling", mode="--full"))
        self.assertEqual(code, 0, stderr)
        ok = [t for t in outcome["trials"] if t["status"] == "OK"]
        self.assertLessEqual(len({t["trial_id"] for t in ok}), 3)
        self.assertEqual(ok[0]["decode_mean_ci95"], [round(FIRST["decode"], 2)] * 2)
        self.assertEqual(ok[0]["tokens_per_window"], 1.98)
        self.assertTrue(any(t["config"].get("spec") == 0 for t in ok))
        self.assertTrue(any(t.get("repeat_reason") == "Close decode rates" and t["valid_reps"] == 5 for t in ok))

    def test_quick_run_saves_the_profile_it_measured(self):
        self.install(STOCK, FIRST, SECOND)
        code, outcome, stderr = self.finish(self.start())
        self.assertEqual(code, 0, stderr)
        self.assertTrue(outcome["valid"])
        self.assertEqual([(t["status"], t["tg_tps"], t["pp_tps"]) for t in outcome["trials"]],
                         [("OK", t["decode"], t["prefill"]) for t in (STOCK, FIRST, SECOND)])
        saved = json.loads(self.profile.read_text(encoding="utf-8"))["models"][0]
        self.assertEqual(saved["model"], str(self.model))
        self.assertEqual((saved["kv"], saved["max-context"]), ("fp8", 180224))
        self.assertNotIn("--kv", fake_engine.benchmarks(self.basalt)[0])
        measured = fake_engine.benchmarks(self.basalt)[2]
        for flag in ("kv", "max-context", "spec", "suffix-draft"):
            self.assertEqual(str(saved[flag]), fake_engine.value(measured, f"--{flag}"), flag)
        self.assertTrue((self.run_dir / "report.html").is_file())

    def test_resume_after_stop_keeps_the_finished_trial(self):
        self.install(STOCK, {"hang": True})
        process = self.start()
        try:
            deadline = time.monotonic() + 30
            while len(fake_engine.benchmarks(self.basalt)) < 2:
                self.assertIsNone(process.poll(), "the run ended early")
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.05)
        finally:
            self.stop(process)
        self.assertEqual(list(self.trials()), ["t001"])
        self.assertFalse(self.profile.exists())

        fake_engine.script(self.basalt, [FIRST, SECOND])
        code, outcome, stderr = self.finish(self.start("--resume", str(self.run_dir)))
        self.assertEqual(code, 0, stderr)
        self.assertEqual(len(fake_engine.benchmarks(self.basalt)), 2, "the finished stock trial is reused")
        trials = self.trials()
        self.assertEqual({tid: t["status"] for tid, t in trials.items()},
                         {"t001": "OK", "t002": "STOPPED", "t003": "OK", "t004": "OK"})
        self.assertIn("Re-run of t002", trials["t003"]["retry_reason"])
        self.assertEqual({t["trial_id"] for t in outcome["trials"]}, {"t001", "t003", "t004"})
        self.assertTrue(self.profile.is_file())

    def test_engine_failure_is_reported_and_the_run_can_be_resumed(self):
        self.install(*[{"exit": 1, "stderr": "basalt-bench: error: the engine did not start\nshutdown complete"}] * 4)
        code, outcome, stderr = self.finish(self.start())
        self.assertEqual(code, 1, stderr)
        self.assertFalse(outcome["valid"])
        self.assertIn("the engine did not start", outcome["error"])
        self.assertFalse(self.profile.exists())

        # Once the engine works again, the same run can be resumed.
        fake_engine.script(self.basalt, [STOCK, FIRST, SECOND])
        code, outcome, stderr = self.finish(self.start("--resume", str(self.run_dir)))
        self.assertEqual(code, 0, stderr)
        self.assertTrue(outcome["valid"])
        self.assertEqual({t["status"] for t in outcome["trials"]}, {"OK"})
        self.assertTrue(self.profile.is_file())

    def test_out_of_memory_keeps_the_profile_that_worked(self):
        self.install(FIRST, *[{"exit": 1, "stderr": "basalt-bench: error: CUDA out of memory"}] * 3)
        code, outcome, stderr = self.finish(self.start())
        self.assertEqual(code, 0, stderr)
        statuses = [t["status"] for t in outcome["trials"]]
        self.assertEqual(statuses[:2], ["OK", "OOM"])
        saved = json.loads(self.profile.read_text(encoding="utf-8"))["models"][0]
        self.assertEqual(saved["max-context"], outcome["trials"][0]["context"])


if __name__ == "__main__":
    unittest.main()
