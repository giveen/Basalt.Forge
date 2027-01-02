"""Refresh the offline baseline snapshot from a Basalt checkout."""
import subprocess
import sys
from pathlib import Path


sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "optimizer"))
from refresh_community import compact


def main(root: Path) -> None:
    paths = sorted((root / "docs/community/runs").glob("*/*.json"))
    if not paths:
        raise SystemExit("No community runs found")
    rows = [row for path in paths if (row := compact(path.read_bytes())) is not None]
    if not rows:
        raise SystemExit("No supported community records found")
    revision, date = subprocess.check_output(
        ["git", "-C", str(root), "log", "-1", "--format=%H %cI"], text=True).split()
    dest = Path(__file__).resolve().parents[1] / "optimizer/tools/optimize/community.jsonl"
    dest.write_text("\n".join(rows) + "\n", encoding="utf-8", newline="\n")
    dest.with_suffix(".info").write_text(f"{len(rows)} records · {revision[:10]} · {date[:10]}\n",
                                         encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
