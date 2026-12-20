"""Refresh the offline baseline snapshot from a Basalt checkout."""
import json
import sys
from pathlib import Path


def main(root: Path) -> None:
    paths = sorted((root / "docs/community/runs").glob("*/*.json"))
    if not paths:
        raise SystemExit("No community runs found")
    keys = ("submitter date engine_version preset model gpus ram_gib ram_gbps os quant kv "
            "prefill_16k_tps decode_tps decode_conv_tps decode_struct_tps decode_prose_tps engine_args").split()
    rows = []
    for path in paths:
        row = json.loads(path.read_text(encoding="utf-8"))
        rows.append(json.dumps({k: row[k] for k in keys if k in row}, separators=(",", ":")))
    dest = Path(__file__).resolve().parents[1] / "optimizer/tools/optimize/community.jsonl"
    dest.write_text("\n".join(rows) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
