import base64
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import verify_profile as verify
from tools.optimize import checks


class VerifyTests(unittest.TestCase):
    def test_timeout_does_not_end_gpu_sampling(self):
        from subprocess import TimeoutExpired
        from unittest.mock import Mock
        log = checks.diagnostics._Log(io.StringIO())
        log.write = Mock()
        log.stop = Mock()
        log.scoring.wait = Mock()
        log.stop.is_set.side_effect = [False, False, True]
        with patch.object(checks.diagnostics.subprocess, "check_output",
                          side_effect=[TimeoutExpired("nvidia-smi", 2), "0, 1, 2, 3, 4, 5, 6, 7"]):
            checks.diagnostics._Log.sample(log, [0])
        self.assertEqual([c.args[0] for c in log.write.call_args_list], ["gpu_unavailable", "gpu"])
        log.scoring.wait.assert_called_with(2)

    def test_baseline_preserves_source_and_grades_only_matched_fixtures(self):
        document = {"models": [{"kv": "int8", "route-tail-skip": 6}], "engine": {"route-prior": .1}}
        report = dict(model="same", quality=[dict(name="a", status="failed", prompt_tokens=80),
                                             dict(name="b", status="passed", prompt_tokens=23)])
        def baseline(args, path, baseline):
            self.assertTrue(baseline)
            self.assertEqual(json.loads(path.read_text()), {"models": [{"kv": "int8"}], "engine": {}})
            return dict(model="same", quality=[dict(name="a", status="passed", prompt_tokens=80),
                                               dict(name="b", status="failed", prompt_tokens=22)])
        with tempfile.TemporaryDirectory() as tmp, patch.object(verify, "_run_profile", side_effect=baseline):
            original = Path(tmp) / "config.json"
            source = json.dumps(document)
            original.write_text(source)
            verify._compare_quality(None, original, document, report)
            self.assertEqual(original.read_text(), source)
            self.assertEqual(list(Path(tmp).iterdir()), [original])
        self.assertEqual([r["comparison"] for r in report["quality"]], ["regression", "inconclusive"])
        self.assertEqual(report["quality"][1]["baseline"], "unavailable")

    def test_expected_reasoning_answers_are_exact(self):
        for response in ("**37**.", "__37__", "`37`", "```text\n37\n```"):
            self.assertTrue(checks._evaluate("Arithmetic", dict(content=response)))
            self.assertFalse(checks._evaluate("Arithmetic", dict(content=response), strict=True))
        for response in ("-37", "37.5", "37 or 38", "37 jars"):
            self.assertFalse(checks._evaluate("Arithmetic", dict(content=response)))
        for name, text in [("Ordering", "Mira"), ("Arithmetic", "37"), ("Code reading", "30"),
                           ("Conversation update", "lime 27"), ("Sampled calculation", "121")]:
            self.assertTrue(checks._evaluate(name, dict(content=text)))
            self.assertFalse(checks._evaluate(name, dict(content="wrong " + text)))

    def test_extended_service_reuses_only_the_actual_visible_reply(self):
        from types import SimpleNamespace
        from unittest.mock import Mock
        sessions = {}

        def stream(port, model, messages, cap, session, deadline, *, output):
            if len(messages) == 1:
                self.assertNotIn(session, sessions)
                sessions[session] = "private " + session
            else:
                self.assertEqual(messages[1], dict(role="assistant", content=sessions[session]))
                self.assertEqual(messages[2]["role"], "user")
            output.append(sessions[session])
            return dict(tokens=20, ttft_s=.2, wall_s=1, tps=23)

        args = SimpleNamespace(conversations=4, duration=0, stage_timeout=10, ttft_target=.2, latency_target=1)
        with patch.object(checks, "stream_chat", side_effect=stream):
            report = checks.sustained(1, "model", 2, args, Mock())
        self.assertEqual([s["concurrency"] for s in report], [1, 2])
        self.assertEqual([s["within_targets"] for s in report], [8, 8])
        self.assertEqual([s["followups"] for s in report], [4, 4])
        self.assertNotIn("private", json.dumps(report))
        with patch.object(checks, "stream_chat", side_effect=TimeoutError()):
            failed = checks.sustained(1, "model", 2, args, Mock())
        self.assertEqual(len(failed), 1)
        self.assertEqual(failed[0]["failed"], 1)
        self.assertEqual(failed[0]["unstarted"], 7)
        self.assertIsNone(failed[0]["median_ttft_ms"])

    def test_goodput_excludes_errors_and_both_types_of_latency_miss(self):
        first = dict(ok=True, turn=0, tokens=10, ttft_s=.1, wall_s=1, tps=10)
        rows = [first, dict(first, ttft_s=.5), dict(first, wall_s=4, tps=2), dict(ok=False)]
        result = checks.service_summary(2, rows, 5, .2, 2, 4)
        self.assertEqual(result["goodput_rps"], .2)
        self.assertEqual(result["aggregate_tps"], 6)
        self.assertEqual(result["failure_pct"], 25)
        self.assertEqual(result["worst_tps"], 2)

    def test_answer_checks_keep_failures_separate_and_do_not_expose_text(self):
        def answer(text, finish="stop"):
            return {"choices": [{"message": {"content": text}, "finish_reason": finish}],
                    "usage": {"prompt_tokens": 7898}}
        replies = [answer('{"bin":42,"zone":"east"}'), RuntimeError("private"),
                   answer("unexpected"), answer("37"), answer("Mira"), answer("30"), answer("lime 27"),
                   answer("121"), answer("RED BLUE")]
        with (patch.object(checks, "_post", side_effect=replies),
              patch.object(checks, "_retrieval", return_value="private")):
            results = checks.quality_checks(1, "model", 8192, verify._image_prompt())
        self.assertEqual([r["status"] for r in results], ["passed", "unavailable", "failed"] + ["passed"] * 6)
        self.assertNotIn("private", json.dumps(results))
        self.assertEqual(results[2]["reply"], "unexpected")
        call = dict(name="lookup_bin", arguments='{"zone":"east","bin":42}')
        msg = dict(tool_calls=[dict(function=call)])
        self.assertTrue(checks._evaluate("Tool arguments", msg))
        call["name"] = "other"
        self.assertFalse(checks._evaluate("Tool arguments", msg))
        self.assertFalse(checks._evaluate("Image colors", {"content": "blue red"}))
        self.assertFalse(checks._evaluate("Structured output", {"content": '{"bin":42.0,"zone":"east"}'}))

    def test_right_answer_with_explanation_is_separate_and_not_a_review_failure(self):
        def answer(text, finish="stop"):
            return {"choices": [{"message": {"content": text}, "finish_reason": finish}],
                    "usage": {"prompt_tokens": 7898}}
        replies = [answer('{"bin":42,"zone":"east"}'),
                   {"choices": [{"message": {"tool_calls": [{"function": {
                       "name": "lookup_bin", "arguments": '{"bin":42,"zone":"east"}'}}]},
                       "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 7898}},
                   answer("734195"),
                   answer("37 because 48 - 11 = 37."),
                   answer("Mira arrived first because Luca arrived after Mira."),
                   answer("30 because 0+1+4+9+16 = 30.", "length"),
                   answer("lime 27 (18 plus nine)."),
                   answer("121"),
                   answer("red blue, left then right.")]
        with (patch.object(checks, "_post", side_effect=replies),
              patch.object(checks, "_retrieval", return_value="cobalt crate")):
            results = checks.quality_checks(1, "model", 8192, verify._image_prompt())
        by_name = {r["name"]: r for r in results}
        self.assertTrue(all(r["status"] == "passed" for r in results))
        self.assertEqual(by_name["Arithmetic"]["reason"], "Right answer with extra text")
        self.assertTrue(by_name["Arithmetic"]["extra_text"])
        self.assertEqual(by_name["Ordering"]["reason"], "Right answer with extra text")
        self.assertEqual(by_name["Code reading"]["reason"],
                         "Right answer with extra text; cut off at the token limit")
        self.assertIn("because", by_name["Code reading"]["reply"])
        self.assertTrue(by_name["Conversation update"]["extra_text"])
        self.assertTrue(by_name["Image colors"]["extra_text"])
        self.assertFalse(checks._leading_expected("Ordering", "The answer is Mira."))
        self.assertFalse(checks._leading_expected("Code reading", "25 because 30? No."))
        self.assertFalse(checks._leading_expected("Code reading", "300"))
        self.assertTrue(checks._leading_expected("Code reading", "**30** because the sum is 30."))

    def check_profile(self, model, fail_image=False, extended=False):
        def measure(_port, _model, name, prompt, **kwargs):
            if name == "Image":
                url = prompt[0]["image_url"]["url"]
                prefix, data = url.split(",", 1)
                self.assertEqual(prefix, "data:image/png;base64")
                self.assertTrue(base64.b64decode(data, validate=True).startswith(b"\x89PNG\r\n\x1a\n"))
                self.assertEqual(prompt[1]["type"], "text")
                if fail_image:
                    raise RuntimeError("Image input unavailable")
            return {"name": name}

        with (tempfile.TemporaryDirectory() as tmp,
              patch.object(verify.signal, "signal"),
              patch.object(verify, "_free_port", return_value=1234),
              patch.object(verify, "watch_forge"),
              patch.object(verify, "_spawn_server") as spawn,
              patch.object(verify, "_kill_pg") as stop,
              patch.object(verify, "_wait_ready"),
              patch.object(verify, "_model_id", return_value="demo"),
              patch.object(verify, "_warmup"),
              patch.object(verify, "_response") as scrape,
              patch.object(verify, "_stream_prompt", side_effect=measure),
              contextlib.redirect_stdout(io.StringIO()) as out):
            binary = Path(tmp) / "bin" / ("basalt.exe" if sys.platform == "win32" else "basalt")
            binary.parent.mkdir()
            binary.touch()
            config = Path(tmp) / "profile.json"
            config.write_text(json.dumps({"models": [model]}), encoding="utf-8")
            scrape.return_value.__enter__.return_value.read.return_value = b"basalt_request_slots 1"
            args = ["--basalt-root", tmp, "--config", str(config), "--log-dir", tmp]
            if extended:
                args.extend(["--sustained", "--quality"])
            rc = verify.main(args)
            logged = (Path(tmp) / "forge.log").read_text(encoding="utf-8")
            events = [json.loads(line) for line in logged.splitlines()]
            self.assertEqual(events[0]["mode"], "verify")
            self.assertEqual(events[-1]["code"], rc)
            self.assertEqual(next(e["name"] for e in events if e["event"] == "verify_prompt"), "Code")
            phases = [e["phase"] for e in events if e["event"] == "engine_metrics"]
            expected = ["baseline", "Code", "Prose", "Chat"]
            if model.get("vision") == "dynamic":
                expected.append("Image")
            if extended:
                expected.append("quality")
            self.assertEqual(phases, expected)
            self.assertNotIn("data:image", logged)
            self.assertNotIn("profile.json", logged)
            stop.assert_called_once_with(spawn.return_value)
            self.assertEqual(rc, int(fail_image))
            return json.loads(out.getvalue())

    def test_extended_flags_and_review_status(self):
        with (patch.object(verify, "sustained", return_value=[dict(attempted=2, unstarted=0, within_targets=1)]) as run,
              patch.object(verify, "quality_checks", return_value=[dict(status="passed")]) as grade):
            self.assertNotIn("service", self.check_profile({}))
            run.assert_not_called()
            grade.assert_not_called()
            result = self.check_profile({"max-running": 2, "max-context": 8192}, extended=True)
            self.assertTrue(result["ok"])
            self.assertTrue(result["needs_review"])
            self.assertEqual(run.call_args.args[2], 2)
            self.assertEqual(grade.call_args.args[2:], (8192, None))

    def test_image_only_for_vision_profiles(self):
        for model in ({}, {"vision": "off"}, {"vision": "dynamic"}):
            result = self.check_profile(model)
            names = ["Code", "Prose", "Chat"]
            if model.get("vision") == "dynamic":
                names.append("Image")
            self.assertEqual([p["name"] for p in result["prompts"]], names)

    def test_image_failure_fails_the_check(self):
        result = self.check_profile({"vision": "dynamic"}, fail_image=True)
        self.assertFalse(result["ok"])
        self.assertIn("Image check failed", result["error"])
