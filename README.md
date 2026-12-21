# Basalt Forge

See [Comparing performance](docs/benchmarking.md) for workload choices, matched GPU and drafting tests, and how Forge scores fresh and replayed prompts.

Basalt Forge is a standalone desktop app for Linux and Windows. It finds a Basalt install, lets you pick a `.basalt` model pack and optimizer options, runs its built-in `basalt-optimize` optimizer (bundled from Basalt PR #2756), shows live progress, and saves the generated profile and report.

Forge is a GUI with the optimizer built in. It uses the selected Basalt install for the engine, benchmark tools, metadata, and Python environment. It does not install Basalt, download models, or edit your active `basalt_config.json`. The optimizer source is bundled from Basalt PR #2756.

## Start here

| I want to... | Use this |
| --- | --- |
| Set up Forge for the first time | [Getting started](#getting-started) and [Choose the Basalt install](#1-choose-the-basalt-install) |
| Get a fitting config without GPU benchmarks | **Instant** |
| Inspect a Quick or Full search without benchmarking | **Preview plan** |
| Benchmark profiles and save the best one | **Run optimizer** |
| Compare Forge with a saved profile | [Reading the recommendation](#reading-the-recommendation) |
| Review warnings and re-measure an unstable trial | **Rerun unstable trials** or **Rerun trial** |
| Find an old profile, report or stopped run | **Profiles & runs** |
| Check available memory, drivers and placement options | **Hardware** |
| Look up a setting or troubleshoot a run offline | **Guide & info** |

Setup, plan previews and instant profiles check the hardware without running a model benchmark. A live optimizer run asks for confirmation first.

## Getting started

1. Open a successful [CI run](https://github.com/giveen/Basalt.Forge/actions/workflows/ci.yml) and download the artifact for your platform. Extract the ZIP.
2. On Windows, open `basalt-forge.exe`. On Linux, allow execution in file properties or run `chmod +x Basalt-Forge-x86_64.AppImage`, then open the AppImage.
3. Select the folder containing your existing Basalt installation and check it. Forge uses its Python environment and engine. Choose a models folder if your packs are stored elsewhere.
4. Choose a model, goal and optimization depth. Start with **Auto** and **Quick**. Select **Preview plan** to inspect the search or **Run optimizer** to benchmark. Forge leaves your active configuration unchanged.

Use **Change model** to reopen the pack browser. **Help** beside a group opens the related offline guide topic. **Back** returns to the previous page with your selections intact.

If Linux blocks FUSE mounts, use the portable Linux artifact or run `./Basalt-Forge-x86_64.AppImage --appimage-extract-and-run`.

To add the AppImage to your Linux applications menu, move it to a permanent location, then open **Settings → About → Add or update applications menu entry**. Repeat this if you move the file or download an update under a different name.

Opening Forge again requests focus for the existing window. Only one copy can run per Forge data folder.

![Basalt Forge result page](docs/screenshots/08-optimized-result.png)

## Screenshots

The five sidebar tabs show a local setup with test runs. The first-run and result examples use demo data.

### First run: Connect Basalt

![Connect Basalt setup screen](docs/screenshots/01-setup.png)

### Optimize a profile

![Optimize a profile screen](docs/screenshots/02-optimize.png)

### Customize optimization and expert settings

![Optional controls in Optimize](docs/screenshots/03-advanced.png)

### Settings and install checks

![Settings screen](docs/screenshots/04-settings.png)

### Profiles & runs

![Profiles and runs screen](docs/screenshots/05-runs.png)

### Hardware

![Hardware and GPU memory](docs/screenshots/11-hardware.png)

### Guide & info

![Searchable offline guide](docs/screenshots/12-guide.png)

### Optimized profile result

The result page shows the saved profile, speed comparison, alternatives and warnings. Select **Open report** for the standalone HTML report.

![Optimized profile result](docs/screenshots/08-optimized-result.png)

### Trial warnings and rerun controls

Each warning has its own row. Use **Rerun unstable trials** in the header to re-measure all flagged trials, or **Rerun trial** on one row to re-measure that trial alone.

![Trial warnings and rerun controls](docs/screenshots/09-result-warnings.png)

### Selected-trial details

Select any trial row to show its settings, warnings, wave measurements, prefill depths and repeat speeds below the table.

![Selected trial details](docs/screenshots/10-selected-trial.png)

### Plan preview result

![Plan preview result](docs/screenshots/06-plan-result.png)

### Instant profile result

![Instant profile result](docs/screenshots/07-instant-result.png)

## Requirements

### Basalt install

Forge needs a Basalt install with these tools. The optimizer itself is built into Forge, so the install does not need `bin/basalt-optimize` or `tools/optimize`:

- `bin/basalt` (or `bin\basalt.exe` on Windows)
- `.venv/bin/python` or `.venv\Scripts\python.exe`, or a Python override (needs numpy)
- `bin/basalt-bench` for live optimizer runs
- `bin/basalt-device` (recommended; Forge warns if it is missing)
- `docs/community/runs` (optional). Forge uses its bundled snapshot when the folder is absent.
- `data/flags.toml` (recommended for flag metadata)
- `docs/models/models.json` (recommended for model context metadata)

The install check shows these rows: **Basalt engine**, **Optimizer**, **Python environment**, **Benchmark tool**, **Device probe**, **Community baselines**, **Flag metadata**, **Optimizer self-test**, and **Machine check**. The **Optimizer** row reports the built-in optimizer from PR #2756. The self-test runs the bundled optimizer with the selected Python interpreter (`--selftest`), and the machine check runs `basalt doctor --json`. Missing benchmark, device, baseline, or flag files are warnings; missing engine or Python, or a failed self-test or machine check, blocks the install.

When you start a run, the built-in optimizer uses the selected Basalt folder as its project root. It calls `bin/basalt`, `bin/basalt-bench`, and `bin/basalt-device`, reads `data/flags.toml`, `docs/models/models.json`, and `docs/community/runs`, uses the install's `tools/model_file.py` when present (with a bundled fallback), and probes local hardware including `nvidia-smi` when available.

### Build requirements

- Rust with Cargo. The project uses Rust 2024 edition; use a current stable toolchain.
- Linux: a C linker and the X11/XWayland runtime libraries. On Debian or Ubuntu:

  ```bash
  sudo apt install build-essential libxcb1-dev libxkbcommon-dev libxkbcommon-x11-0
  ```

  The build script also handles systems that have the `libxkbcommon-x11.so.0` runtime library without the development symlink.

- Windows: Rust with the MSVC toolchain and Visual Studio Build Tools with the Desktop development with C++ workload.

## Build

From the project folder:

```bash
cargo build --release
```

The binary is written to:

- Linux: `target/release/basalt-forge`
- Windows: `target\release\basalt-forge.exe`

For a development build:

```bash
cargo build
```

Run the app directly from Cargo:

```bash
cargo run --release
```

## Run

Start the release binary:

```bash
./target/release/basalt-forge
```

On Windows, run `target\release\basalt-forge.exe`.

Choose **Save settings** to keep changes to the install, Python, models and output folders. Check a changed install or Python interpreter before saving. **Revert** restores the saved values. Moving or closing the window saves its position and size separately.

Forge stores its data in the operating system data folder under `Basalt Forge`:

- Linux: `~/.local/share/Basalt Forge/`
- Windows: `%APPDATA%\Basalt Forge\`

The folder contains:

- `settings.json`: install path, Python override, models folder, model path, runs folder, and saved window position and size.
- `recent-runs.json`: legacy run history index. Forge reads it when `recent-runs.history/` is missing.
- `recent-runs.history/`: one run history record file per entry.
- `runs/`: one folder per run.
- `optimizer/`: extracted built-in optimizer files.
- `forge.lock`: single-instance lock file.

## Usage

### 1. Choose the Basalt install

On the first-run page, enter the Basalt folder, its `tools` folder, or the path to the `basalt` or `basalt.exe` binary. You can also use **Browse** to open the in-app file picker.

You can enter an optional Python override. If it is empty, Forge uses `.venv/bin/python` on Linux or `.venv\Scripts\python.exe` on Windows. Forge runs the `.venv` Python by its venv path, so packages installed in `.venv` (such as numpy) are available. When set, Forge uses that interpreter to run the built-in optimizer.

You can also set an optional **Models folder** with **Browse** if your `.basalt` packs are outside the Basalt folder. Forge also searches `<install>/models` and a sibling `models` folder.

Select **Check install**. Forge runs the checks listed under Requirements. Fix any missing pieces, then select **Check again** or **Continue to Optimize**.

### 2. Pick a model pack

Forge searches for `.basalt` files in:

- `<root>/models`
- a sibling `models` folder
- the **Models folder** set on the Setup or Settings page
- the last selected model folder when no extra folder is configured

Select **Get packs** for a sample Hugging Face command. **Copy command** uses your configured models folder or Basalt's `models` folder. Run it in a terminal with uv installed, then select **Rescan**.

It searches up to depth 3, keeps unnumbered packs and `-00.basalt` / `-01.basalt` files, and skips `-02.basalt` and higher parts. Select a pack from the list. Use **Choose folder** to add a different location or **Rescan** to refresh the list.

### 3. Choose the goal

The goal sets `--use-case`:

- **Auto**: single-stream plus a context ceiling probe. Forge uses `--use-case auto`; it does not pass `--auto`.
- **Single stream**: one request at a time.
- **Max context**: largest usable context.
- **Multiple agents**: concurrent server with 4 streams.
- **Multi-user**: server with 8 light streams.
- **All three**: single, context, and agents.

### 4. Choose the optimization depth

Choose **Instant**, **Quick** or **Full**. Preview is a separate action for Quick and Full. Returning to Optimize keeps the previously selected depth.

- **Instant**: runs the built-in optimizer with `--basalt-root <root> --model <pack> --json --instant-config <run>/basalt_config.json --use-case <goal>` plus any advanced flags. It probes the machine and writes a fitting config without benchmark runs.
- **Preview plan**: runs the built-in optimizer with `--basalt-root <root> --model <pack> --json --plan-only --use-case <goal> --quick` (or `--full`) plus advanced flags. It shows the factors and planned trial set without GPU runs.
- **Run optimizer**: runs the built-in optimizer with `--basalt-root <root> --model <pack> --json --run --out <run> --config-out <run>/basalt_config.json --html <run>/report.html --use-case <goal> --quick` (or `--full`) plus advanced flags. It benchmarks a designed set of configs and saves the best profile.

Forge runs the built-in optimizer with the selected Python interpreter and passes `--basalt-root <root>` so the optimizer uses the install's `bin/basalt`, `bin/basalt-bench`, `bin/basalt-device`, `data/flags.toml`, `docs/models/models.json`, and `docs/community/runs`.

Choose **Quick** (`--quick`) or **Full** (`--full`) for previews and live runs. **Instant profile** skips benchmarking.

Quick normally compares two distinct configurations per goal with one repetition each. Auto and Single stream use two passes per profile when the pack contains an n-gram table and the pack size exceeds available RAM. Results show first-pass speed and the median of later passes separately. The overall median still determines the score. When the second candidate offers no extra context, Quick can compare a detected drafter against speculation off at the same settings. Pin `spec` to keep a specific window.

Forge checks the estimated host footprint for direct n-gram reads and a RAM-backed table on each supported GPU layout. When the RAM table would crowd out experts or the system reserve, Forge prefers direct reads. A missing estimate also defaults to direct reads. You can override this choice with a `ple_io` pin.

Max context measures prefill at 16K, 32K and 64K. Forge shortens prompts when needed to leave 2,048 tokens free, so choose at least 67,584 tokens for the full 64K test. The selected trial shows each measured depth. The conversation decode fixture is separate from these prefill tests.

Quick can try replacement candidates after failures. It can miss a faster configuration. Select **Exhaustive sweep** with Quick to run the wider one-repetition search. Explicit targets, screening, confirmation, custom levels, factor overrides or multiple iterations also enable the wider search. Full uses three repetitions and confirmation.

Auto can test native context first when a community run scores at least 90% similarity. The reference must match the model, quantization, GPU layout, operating system, GPU mode and KV format. Forge checks reported power limits, requires a compatible engine release and a run from the past 90 days, and checks agreement between independent contributors. Older or incomplete rows can still guide the search. Quick stops early only if both conversation and 16K prefill reach 85% of the reference without measurement warnings.

### Watching a run

The live charts show decode and prefill in tokens per second on separate scales. Bars update as Basalt reports a completed fixture. Loading percentages come from the engine. Each chart shows up to six recent readings. The trial table and expandable optimizer log remain available. Live values can change when Forge validates all passes and displays their medians. The results page also shows prefill bars for each measured depth.

### Reading the recommendation

To compare your own profile, choose **Quick** with **Auto** or **Single stream**. In **Customize optimization → Comparison**, enter the absolute path to a trusted single-model Basalt v2 JSON file under **Compare with a saved profile**. Preview shows both candidates. Forge checks the pack and GPU placement and rejects settings it cannot reproduce. It uses the model and engine settings from the file and creates its own local server settings.

Forge measures its first candidate and the saved settings with the same context, seed, conversation workload and prefill depths. Both use the larger RAM reserve. Set **Maximum context** if you want a smaller limit. These measurements bypass cache reuse and community early stopping. A RAM failure stops the comparison. Forge writes the winning settings to the run folder. A single run can vary with disk and memory pressure. Increase **Repetitions** to repeat the workload within each model load.

The optimizer CLI accepts `--quick --use-case single --compare-config /path/to/profile.json`. The reported disk size describes expert placement at startup. It does not measure how many bytes were read during decoding.

**Saved context** sets the serving limit in `basalt_config.json`. **Resident estimate** shows how many tokens may fit while keeping routed experts on the GPUs. **Startup estimate** shows how much context may load if some experts move to system RAM. These estimates depend on GPU placement and KV format. They do not measure sustained speed at maximum context.

**GPU mode → Auto** starts with one GPU when Basalt reports that the model fits. When both placements succeed and the model fits on one card, Forge requires more than 3% higher throughput with no instability warnings on either trial before recommending extra GPUs. It compares total throughput for concurrent workloads and decode speed for single-stream workloads. Explicit GPU pins and capacity fallbacks still work. Choose **One GPU vs peer** to measure the difference at matching settings.

**Fastest** and **Longest tested** show the measured leaders even when the single-GPU preference changes the Balanced pick or saved profile. A single trial can win several categories. Forge shows that trial once. For a longer serving context, choose the Max context goal and check the saved limit after benchmarking.

Confidence is a heuristic. Clean measurements start at Medium. Three valid repetitions or a successful early stop with corroborating community data can raise it to High. A warning lowers it to Low. Forge flags missing or inconsistent measurements, throughput spread above 15%, large GPU clock changes and possible RAM spill. The result page and HTML report share the same pick cards, labels, trial warnings and retry reasons. The optimizer selects the picks and saves them to `summary.json` and the trial ledger. For an older run with no saved view, Forge rebuilds the display picks and notes from its saved trials.

Spread is the fastest rate minus the slowest, divided by the median. Forge rounds the percentage to one decimal place for both retry decisions and warnings. For variable server trials with at least three scored batches, the warning also shows the first batch and the spread of the remaining batches. The first batch still counts toward the score. Diagnostic replay is excluded.

### Reusing measurements

In **Expert settings → Diagnostics & reuse**, enable **Reuse matching measurements** to share successful measurements between live runs in the same runs folder. The CLI equivalent is `--reuse-measurements`. Reuse is off by default. Each lookup requires a current fit check. Skipping fit pruning disables reuse. Confirmation trials always run fresh.

Forge keeps up to 256 entries for 30 minutes in `.forge-cache` under the runs folder. Keys include engine and benchmark binaries, model part metadata and headers, hardware, driver, benchmark fixtures, workload and settings. Missing or changed identities prevent reuse. Delete that folder to clear saved measurements. The cache does not capture competing machine load, so leave it off when comparing performance.

Forge validates a staged profile with `basalt config check` before replacing a saved file. A failed check preserves the previous file and marks the new result as failed.

For Auto and Single stream, default Quick measures conversation and prefill. Select Full, Exhaustive sweep or an explicit repetition count to include prose and long structured generation. An explicit context below 10,240 tokens also omits structured generation to leave room for its prompt. The HTML report lists the fixtures. Compare throughput only across matching workloads.

### 5. Customize optimization and expert settings

**Customize optimization** groups performance targets, concurrency, hardware and memory, model features and comparisons. The available controls follow the selected goal, pack and depth. A hidden preference becomes available again when you return to a compatible configuration.

**Expert settings** groups search limits, safety, pins, logging and measurement reuse. **Reset to defaults** restores the saved depth and preferences and clears other overrides. It keeps the current pack and goal.

**Settings → Optimization defaults** stores the depth, logging, measurement reuse and RAM and VRAM reserves for new profiles. Leave a reserve blank for automatic selection. An explicit value in MiB becomes a pin. To specify the same setting in an expert pin or factor instead, clear the reserve field. Saved profiles and resumed runs keep their original settings.

**Hardware** shows the latest Basalt check. Where available, NVIDIA telemetry adds free VRAM, link speed and direct peer read support. These readings are a snapshot. Rescan to refresh. Placement and residency estimates from the last opened run are shown separately.

**Saved profile port** applies to Instant and Optimize. Leave it blank to save 8080 when it is free, or a random free loopback port when it is not. The result page shows the saved port. Enter a port from 1 to 65535 to require it (`--serve-port N`). If that port is busy, Forge preserves the previous profile. A port can become occupied after saving. In that case append `--port N` to the Basalt start command. Trial and verification servers always use temporary ports.

The optional controls include the following settings.

- **GPU mode** selects Auto, One card, Peer, Split or Pool (server goals only). This updates the `gpu_topology` pin. Unsupported modes give an error before benchmarking. On a multi-GPU system, select **One card** and choose the visible GPU. Selecting **One card** again lets Forge pick the card. The CLI equivalent for the second visible card is `--pin gpu_topology=single --pin gpu_device=1`. The selected index is used for planning and saved in the profile.

- **Maximum context**, **Parallel streams**, and **KV format**. A specific format such as int8 is fixed; Auto, Near lossless, and Any allow Forge to choose.
- **Target decode rate**, **Target prefill rate**, and **Target context**
- **Minimum stream rate** and **Minimum decode rate**
- **Iterate passes**, **Repetitions**, **Levels**, **Maximum runs**, and **Timeout (seconds)**
- **Context ceiling probe**: **Default**, **On**, or **Off**. For **Run optimizer**, **On** adds `--probe-ceiling` and **Off** adds `--no-probe-ceiling`; **Default** adds neither.
- **Vision** defaults to **Dynamic**. On supported packs this enables image input on demand and caches media. **Off** makes new Forge profiles text-only. Single-stream trials measure text only. When you browse for a saved profile to compare, it keeps its own vision and media cache settings even if it wins.
- Checkboxes: **Morris screening**, **Confirm optimum**, **Exhaustive sweep**, **Include experimental**, **Allow lossy settings**, and **Skip fit pruning**
- **Pins (one NAME=VALUE per line)** and **Factor overrides (one NAME=v1,v2 per line)**

**Target decode rate**, **Target prefill rate**, **Target context**, **Minimum stream rate**, **Minimum decode rate**, **Iterate passes**, **Repetitions**, **Levels**, **Maximum runs**, and **Timeout (seconds)** apply to **Preview plan** and **Run optimizer**. **Instant** uses the goal, context, applicable streams, KV, vision, saved port, safety settings, pins and logging. It skips the search and all benchmark measurements.

The **Run summary** shows **Install**, **Model**, **Goal**, **Mode**, **Depth**, and **Machine**. Select the main button to start: **Generate instant profile**, **Preview plan**, or **Run optimizer**.

### 6. Live runs

For **Run optimizer**, Forge opens **Run the optimizer?** with **Cancel** and **Run optimizer** before it starts because the optimizer uses the GPU heavily. The **Running optimizer** page (sidebar **Current run**) shows **Elapsed**, **Trials**, **Best decode**, **Best prefill**, **Max context**, the **Trials** table (with **TTFT** for server trials), and **Output**.

Select **Stop run** and confirm to stop the benchmark. Open **Profiles & runs → Details** to review completed trials, or select **Resume** to continue. Forge marks older measurements **Earlier** and explains when an unstable result needs another measurement. Total elapsed time adds recorded sessions and excludes pauses. For a stopped run, **Details** shows the trials saved in the ledger and picks from the last saved pick event.

On a result, trial rows with warnings or an unstable measurement show **Rerun trial**. Use **Rerun unstable trials** in the result header to re-measure all flagged trials, or **Rerun trial** on one row to re-measure that trial alone. Forge resumes the same run, reruns only the selected configurations with the same settings, and writes a new summary and HTML report. Other rows stay read-only. The CLI equivalent is `--run --resume <run> --retry-flagged`, or add `--retry-trial <trial_id>` to select one trial.

### 7. Profiles & runs

- **Plan preview** summarizes GPU modes, KV formats, context limits and the settings that differ between candidates. **Show technical details** reveals the sampling method, factor levels and raw configuration. **Run this plan** starts the confirmation flow if the model and settings still match.
- **Instant profile** shows the engine check, saved profile and launch command.
- **Optimized profile** groups the saved pick, alternatives and context estimates under **Why this profile**. **Decode** shows how fast the model generated tokens on a short prompt. **Prefill** shows how fast it processed input tokens. These speeds can change at the saved context limit. For concurrent streams, Forge highlights total throughput and median decode speed per stream. **Open report** opens the standalone HTML report. Use **Show technical details** for the full saved configuration. Warning rows appear under each flagged trial in the table. Select any trial row to show its full settings, warnings, wave measurements, prefill depths and repeat speeds below the table.

Select **Verify profile** to start `basalt serve --config <profile>` and send short code, prose and chat prompts with reasoning off. Profiles with vision enabled also receive a small PNG. Forge checks that responses stream and shows time to first token and decode speed for each prompt. Decode speed counts tokens after the first. Forge does not grade answers or change run files. Opening a different result clears the check.

The built-in optimizer sets `reasoning_effort: "none"` for raw speed trials and counts decode tokens after the first token. Server trials report **ttft_ms** in the result files, the HTML report, and the trial tables.

**Profiles & runs** lists saved profiles, plan previews and run history. Use **Open profile**, **View plan** or **Details** to review an entry. **View run** returns to a running benchmark. **Resume** is available for stopped and interrupted live runs.

Runs are grouped by model path, most recent first. Forge initially shows five runs per model. Select **Show older runs** to reveal up to 20 more at a time, or select a model heading to collapse or expand its runs.

If a history record file is damaged, Forge keeps that file, shows any entries it can recover, and leaves the individual run folders intact. If the legacy `recent-runs.json` index is damaged, Forge leaves the original file in place and writes any recovered entries to the new record folder.

**Delete** opens a confirmation for one entry. **Remove from history** keeps its files on disk. **Move to Trash** also removes the run folder, including any saved profile, report and logs. Update commands that point to that profile before moving it. Forge leaves the model pack alone. If the folder is missing, contains extra files (including leftover temporary files) or cannot be verified, only history removal is available.

### 8. Settings

The **Settings** page has **Basalt install** with **Browse**, **Check install**, and **Save settings**; **Python override**; **Models folder** with **Browse**; **Output folder** with **Browse** and **Open folder**; and **About**.

### Window placement

Forge saves the window position and size in `settings.json` and restores them on the next launch. On Linux, Forge uses XWayland when `DISPLAY` is available so it can place the window after the desktop maps it. On a pure Wayland session without XWayland, the compositor controls window placement.

## Output files

Each run gets its own folder under the runs folder. Depending on the mode and optimizer output, it can contain:

- `forge-request.json`: the request Forge sent to the built-in optimizer
- `forge-result.json`: the JSON result returned by the optimizer
- `forge-output.log`: captured optimizer output
- `basalt_config.json`: the generated profile
- `report.html`: the standalone report with picks, trial notes, warnings and out-of-bounds levels
- `summary.json`: results, shared `views` (picks, labels, trial notes), saved analysis for retries and pick data
- `probe.json`, `baseline.json`: hardware and baseline data when written
- `trials.jsonl`: the trial ledger with `RESULT` and `PICKS` events for resume, pick display and retries

Forge writes its own JSON files atomically with a temporary file and rename.

## Scope and limits

- Forge bundles the optimizer from Basalt PR #2756 and does not modify the Basalt install.
- Forge does not install Basalt or download model packs.
- Forge does not edit your active `basalt_config.json`. It writes generated configs into the run folder.
- Live runs need `bin/basalt-bench` and a passing install check.
- The optimizer source is maintained in Basalt PR #2756. Forge bundles a copy with a `--basalt-root` option so it can use the selected Basalt install's tools.

## Development checks

```bash
cargo fmt --all --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
python -m unittest discover -s optimizer/tests -v
PYTHONDONTWRITEBYTECODE=1 python optimizer/run_optimizer.py --selftest
```

The Rust tests cover install checks, model discovery, optimizer arguments, run artifacts, settings, process control, and window placement logic. They do not need a display server. The Python optimizer tests cover prefill context limits, flag generation, measurement checks, design of experiments, baseline helpers, and the trial ledger. They need numpy but no GPU or Basalt install.

GitHub Actions runs the Rust checks and release build in the **Rust checks and build** job, and the Python optimizer tests and self-test in the **Optimizer tests** job. The workflow is in `.github/workflows/ci.yml`.

## Credits and licenses

- Fonts: Geist, Geist Mono, and Basalt display fonts. See `assets/fonts/OFL.txt` for the SIL Open Font License notice.
- Icons: Basalt Desktop SVG icons. See `assets/LICENSE-basalt-desktop.txt` and `assets/icons/LICENSE-basalt-desktop.txt` for the MIT notice.
- Optimizer: Basalt PR #2756, MIT. See `optimizer/LICENSE` and `optimizer/NOTICE.md`.
