"""Recoverable publication. The evidence ledger is append-only and independent."""
import base64
import hashlib
import json
import os
import tempfile
from pathlib import Path


class Publication:
    def __init__(self, ledger, config, html):
        self.ledger = ledger
        self.marker = ledger.out_dir / ".forge-publishing.json"
        self.paths = dict(config=Path(config), html=Path(html),
                          probe=ledger.out_dir / "probe.json", baseline=ledger.out_dir / "baseline.json",
                          summary=ledger.out_dir / "summary.json")
        reserved = {ledger.ledger_path.resolve(), self.marker.resolve()}
        destinations = {p.resolve() for p in self.paths.values()}
        if len(destinations) != len(self.paths) or destinations & reserved:
            raise ValueError("Choose separate output paths for the profile and reports.")
        self.staged = {}

    def matches_report(self, summary):
        return all(summary.get("artifacts", {}).get(key) == hashlib.sha256(self.paths[key].read_bytes()).hexdigest()
                   for key in ("probe", "baseline", "html"))

    def recover(self):
        if self.marker.exists():
            backups = json.loads(self.marker.read_text(encoding="utf-8"))
            for key, item in backups.items():
                if key not in self.paths or str(self.paths[key].absolute()) != item["path"]:
                    raise ValueError("Restore using the original output options.")
            for key, item in backups.items():
                target = self.paths[key]
                if item["data"] is None:
                    target.unlink(missing_ok=True)
                else:
                    tmp = self.stage(key)
                    tmp.write_bytes(base64.b64decode(item["data"], validate=True))
                    tmp.replace(target)
            self.marker.unlink()
            self.staged.clear()

    def stage(self, key):
        path = self.paths[key]
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=path.parent, suffix=path.suffix, delete=False) as f:
            self.staged[key] = Path(f.name)
        return self.staged[key]

    def close(self):
        for tmp in self.staged.values():
            tmp.unlink(missing_ok=True)
        self.staged.clear()

    def commit(self, summary, probe, baseline):
        for key, value in (("probe", probe), ("baseline", baseline)):
            if value is not None:
                self.ledger.save_json(self.stage(key).absolute(), value)
        summary["artifacts"] = {}
        for key in ("probe", "baseline", "config", "html"):
            if key == "config" and not summary["valid"]:
                continue
            file = self.staged.get(key, self.paths[key])
            summary["artifacts"][key] = hashlib.sha256(file.read_bytes()).hexdigest()
        self.ledger.save_json(self.stage("summary").absolute(), summary)
        backups = {}
        for key, tmp in self.staged.items():
            path = self.paths[key]
            with tmp.open("rb+") as f:
                os.fsync(f.fileno())
            backups[key] = dict(path=str(path.absolute()), data=(
                base64.b64encode(path.read_bytes()).decode() if path.exists() else None))
        self.ledger.save_json(self.marker.absolute(), backups)
        try:
            for key, tmp in self.staged.items():
                tmp.replace(self.paths[key])
            self.marker.unlink()
        except BaseException:
            self.close()
            self.recover()
            raise
