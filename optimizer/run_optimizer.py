"""Run the bundled basalt-optimize package from its extracted folder."""
import importlib.util
import sys
from pathlib import Path


def _basalt_root(argv):
    for index, arg in enumerate(argv):
        if arg == "--basalt-root" and index + 1 < len(argv):
            return Path(argv[index + 1])
        if arg.startswith("--basalt-root="):
            return Path(arg.split("=", 1)[1])
    return None


def _use_basalt_model_file():
    root = _basalt_root(sys.argv[1:])
    if root is None:
        return
    model_file = root / "tools" / "model_file.py"
    if not model_file.is_file():
        return
    spec = importlib.util.spec_from_file_location("tools.model_file", model_file)
    if spec is None or spec.loader is None:
        return
    import tools

    module = importlib.util.module_from_spec(spec)
    sys.modules["tools.model_file"] = module
    setattr(tools, "model_file", module)
    spec.loader.exec_module(module)


_use_basalt_model_file()

if __name__ == "__main__" and sys.argv[1:2] in (["--scan-vision"], ["--scan-metadata"]):
    import json
    from tools.optimize.probe import scan_metadata, scan_vision

    scan = scan_metadata if sys.argv[1] == "--scan-metadata" else scan_vision
    print(json.dumps([scan(path) for path in json.load(sys.stdin)]))
    sys.exit(0)

from tools.optimize.cli import main

if __name__ == "__main__":
    import signal
    from tools.optimize.drivers import watch_forge

    watch_forge()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    sys.exit(main())
