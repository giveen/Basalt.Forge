# Bundled basalt-optimize

This folder contains the optimizer from Basalt PR #2756, bundled into Basalt Forge so the app does not need `bin/basalt-optimize` or `tools/optimize` in the selected Basalt install.

- Source: https://github.com/jesdga95/basalt/pull/2756
- Commit: `57d6fb2fb4ce4063d5e03acbe4648b7e904df4d9`
- Files: `tools/optimize/*.py` and `tools/model_file.py` from that commit
- License: MIT, copyright (c) 2026 Jesús Gulfo. See `LICENSE`.

Local changes for the bundled copy:

- `tools/optimize/cli.py` accepts `--basalt-root` so the optimizer uses the selected Basalt install for `bin/basalt`, `bin/basalt-bench`, `bin/basalt-device`, `data/flags.toml`, `docs/models/models.json`, `docs/community/runs`, and model discovery.
- `run_optimizer.py` starts the bundled package from the extracted folder and loads `tools/model_file.py` from the selected Basalt install when it exists, with the bundled copy as a fallback.

## Offline community results

`tools/optimize/community.jsonl` contains the benchmark fields Forge uses from 441 [Basalt community runs](https://github.com/jesdga95/basalt/tree/75f677e1c4a99360d3dee331d8603101c40dcaa7/docs/community/runs) on Basalt v0.10.0 or later. Each row retains the original submitter and date. Basalt's MIT license is included here.

To refresh the snapshot from a reviewed Basalt checkout, run `python3 packaging/community_snapshot.py /path/to/basalt` from the Forge root and update the source revision above.

## Upstream compatibility

Run `python3 packaging/check_basalt.py /path/to/basalt` with NumPy and jsonschema installed. The checker reads the flag registry, JSON schema and community runs as data. It generates profiles from a recorded Gemma plan and synthetic plans for architectures listed under the spec flag. It does not execute the upstream engine. The Basalt compatibility workflow checks main and the two most recent stable releases weekly, on relevant pull requests and on manual dispatch.
