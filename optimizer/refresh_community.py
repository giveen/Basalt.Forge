"""Read public benchmark JSON only. Never extract or execute archive contents."""
import json
import os
import re
import sys
import tarfile
import tempfile
from pathlib import Path
from urllib.request import urlopen

FIELDS = ("submitter date engine_version preset model gpus ram_gib ram_gbps os quant kv "
          "prefill_16k_tps decode_tps decode_conv_tps decode_struct_tps decode_prose_tps engine_args").split()


def supported_version(value):
    """Only use community measurements from Basalt 0.10.0 or later."""
    if not isinstance(value, str):
        return False
    match = re.fullmatch(r"v?([0-9]{1,4})\.([0-9]{1,4})\.([0-9]{1,4})"
                         r"(-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?",
                         value.strip())
    if not match:
        return False
    version = tuple(map(int, match.group(1, 2, 3)))
    minimum = (0, 10, 0)
    return version > minimum or (version == minimum and not match[4])


def compact(data):
    row = json.loads(data)
    if (not isinstance(row, dict) or not isinstance(row.get("model"), str)
            or not isinstance(row.get("gpus"), list) or not row["gpus"]
            or not all(isinstance(g, dict) for g in row["gpus"])
            or not isinstance(row.get("engine_args", ""), str)):
        raise ValueError("Invalid community record")
    if not supported_version(row.get("engine_version")):
        return None
    return json.dumps({k: row[k] for k in FIELDS if k in row}, separators=(",", ":"), allow_nan=False)


def refresh(destination):
    with urlopen("https://api.github.com/repos/jesdga95/basalt/commits/main", timeout=20) as response:
        commit = json.loads(response.read(8 << 20))
    sha = commit["sha"]
    if not re.fullmatch("[0-9a-f]{40}", sha):
        raise ValueError("Invalid upstream revision")
    rows = []
    size = 0
    with urlopen(f"https://codeload.github.com/jesdga95/basalt/tar.gz/{sha}", timeout=60) as response:
        with tarfile.open(fileobj=response, mode="r|gz") as archive:
            for entry in archive:
                if not entry.isfile() or not re.fullmatch(r"[^/]+/docs/community/runs/[^/]+/[^/]+\.json", entry.name):
                    continue
                size += entry.size
                if entry.size > 1 << 20 or size > 64 << 20:
                    raise ValueError("Community dataset exceeds size limits")
                row = compact(archive.extractfile(entry).read())
                if row is not None:
                    rows.append(row)
    if not rows:
        raise ValueError("No supported community records found")
    info = f"{len(rows)} records · {sha[:10]} · {commit['commit']['committer']['date'][:10]}"
    with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as output:
        temp = Path(output.name)
    try:
        temp.write_text("\n".join([info, *rows, ""]), encoding="utf-8")
        os.replace(temp, destination)
    finally:
        temp.unlink(missing_ok=True)
    return info


if __name__ == "__main__":
    try:
        print(refresh(Path(__file__).with_name("community.cache")))
    except (OSError, ValueError, KeyError, TypeError, tarfile.TarError) as error:
        sys.exit(f"Community refresh failed: {error}")
