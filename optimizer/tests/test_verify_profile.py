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


class VerifyTests(unittest.TestCase):
    def check_profile(self, model, fail_image=False):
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
              patch.object(verify, "_stream_prompt", side_effect=measure),
              contextlib.redirect_stdout(io.StringIO()) as out):
            binary = Path(tmp) / "bin" / ("basalt.exe" if sys.platform == "win32" else "basalt")
            binary.parent.mkdir()
            binary.touch()
            config = Path(tmp) / "profile.json"
            config.write_text(json.dumps({"models": [model]}), encoding="utf-8")
            rc = verify.main(["--basalt-root", tmp, "--config", str(config), "--log-dir", tmp])
            logged = (Path(tmp) / "forge.log").read_text(encoding="utf-8")
            events = [json.loads(line) for line in logged.splitlines()]
            self.assertEqual(events[0]["mode"], "verify")
            self.assertEqual(events[-1]["code"], rc)
            self.assertEqual(events[2]["name"], "Code")
            self.assertNotIn("data:image", logged)
            self.assertNotIn("profile.json", logged)
            stop.assert_called_once_with(spawn.return_value)
            self.assertEqual(rc, int(fail_image))
            return json.loads(out.getvalue())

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
