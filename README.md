# Basalt Forge

Basalt Forge is a Linux and Windows desktop app for tuning [Basalt](https://github.com/jesdga95/basalt) model packs on your hardware. Generate a profile from hardware estimates or benchmark several configurations and compare their speed and context limits. Forge saves each profile in its own run folder and leaves your active `basalt_config.json` unchanged.

## Download

| Platform | [Latest release](https://github.com/giveen/Basalt.Forge/releases/latest) |
| --- | --- |
| Linux x86-64 | [AppImage](https://github.com/giveen/Basalt.Forge/releases/latest/download/Basalt-Forge-x86_64.AppImage) · [Portable archive](https://github.com/giveen/Basalt.Forge/releases/latest/download/Basalt-Forge-linux-x86_64.tar.gz) |
| Windows x86-64 | [basalt-forge.exe](https://github.com/giveen/Basalt.Forge/releases/latest/download/basalt-forge.exe) |

[SHA-256 checksums](https://github.com/giveen/Basalt.Forge/releases/latest/download/SHA256SUMS.txt)

**Windows downloads** are unsigned for this release. In a Windows 11 test with the v0.3.0 executable, Edge warned about an uncommon download and showed an unknown publisher. Defender scanned the file on first launch. Prompts can vary. Keep protections enabled. Download the executable and checksum file from the same [release](https://github.com/giveen/Basalt.Forge/releases/latest), then run `Get-FileHash .\basalt-forge.exe -Algorithm SHA256` in PowerShell and compare the full hash with the Windows entry. A match checks file integrity. It does not identify the publisher. If the hashes differ, do not run the file.

Forge includes the optimizer. You’ll need an existing Basalt installation, Python with NumPy, and a `.basalt` model pack. Live benchmarks also require `bin/basalt-bench`. For server workloads, run `uv sync --frozen` in the Basalt installation and select that environment’s Python in Forge. Forge checks the selected interpreter with Basalt Doctor before launching a server.

## Create your first profile

1. **Launch Forge.** On Windows, open `basalt-forge.exe`. On Linux, run `chmod +x Basalt-Forge-x86_64.AppImage` and open the AppImage.
2. **Check your install.** Choose the Basalt folder and select **Check install**. Set **Models folder** if you store packs elsewhere, then select **Continue to Optimize**.
3. **Pick a pack.** Start with the **Auto** goal and choose a depth below.
4. **Review the result.** Open **Profiles & runs** to find the saved profile. Use **Verify profile** to test it locally or **Copy command** to launch the currently selected Basalt install with it.

| Depth | When to use it |
| --- | --- |
| **Instant** | Generate a configuration from hardware estimates without benchmarking. |
| **Quick** | Compare a small set of candidates for a first measured result. |
| **Full** | Explore more settings with repeated measurements and confirmation. |

With **Quick** or **Full**, select **Preview plan** to see the proposed trials without running them. Choose **Run this plan** if the model and settings still match, or **Run optimizer** directly from Optimize. Forge asks for confirmation before a live benchmark. For consistent results, leave the GPU idle during the run.

### Workload presets and efficiency

In Optimize, choose **Interactive chat** for first-token latency, **Coding agent** for concurrent coding requests, **Document analysis** for long-context prefill or **Serving** for requests meeting latency targets. The presets select a goal and workload, clear isolated comparisons and preserve manual resource limits.

Enable **GPU power and advanced logging** to record board power in the run folder. For server trials, Forge divides generated tokens by estimated GPU joules over the same scored batches, including extra passes. It excludes startup, gaps between batches, replay, separate checks and shutdown. Forge sums participating cards, interpolates between complete readings and holds the nearest reading at each batch edge. It needs at least two samples overall, one per batch and no gap over 0.6 seconds within a batch. Short runs may show a sampling warning.

Single-stream benchmarks and older results divide throughput by mean GPU power over the whole trial, including startup. Both estimates exclude CPU and system power and can include other activity on those GPUs.

### Compare engine updates

Validate the updated installation in Settings. Open a completed result and choose **Rebenchmark now** to start a live run immediately with the saved model and options. Forge creates a separate run folder and disables measurement reuse. It repeats the optimization, so the winning configuration can change.

Results shows up to five earlier engine comparisons for the selected configuration with matching model path, pack size, quantization, hardware and workload. Cached and flagged trials are excluded. File size and metadata cannot establish identical weights. **Export Markdown** writes `benchmark.md` in the run folder with the measured trial table and available comparisons. Review it before sharing.

### Compare memory estimates

In **Preview plan**, use **Estimated memory** to switch between Quick candidates. Full shows the starting profile and up to three alternatives each for context length, KV format and GPU placement. Select a tab to update the allocation chart for each card. The terminal edition lists estimates together. To change the benchmark, edit the settings in Optimize and preview again.

### Compare Full trials

For single-stream throughput, Full uses draft acceptance to test a shorter window below 70% or a longer window at or above 70%, when available. A speculation-off control measures the net effect at the same context. With different GPUs, Full can also test reversed order after a successful placement check and compare alternative GPU shares. Explicit device selections, pins and run limits take precedence. These extra comparisons use the trial budget before the broader search.

**Results → Trials** identifies the highest measured decode, prefill at a shared depth and context for matching fixtures. It excludes cached, earlier and flagged trials from these highlights. The approximate 95% Student t interval describes mean decode across at least three valid passes. The optimizer ranks median throughput. Shared thermal conditions and adaptive repetitions can affect the interval, so close results deserve a repeat.

Pack details identify STQ rates from expert types, mixed formats and embedded drafters when metadata permits. A DFly2 correction rank of 128 identifies DFly2.1. An unknown STQ bitrate or unspecified mixed format cannot trigger early stopping.

### Interpret the planner

Forge asks the installed Basalt planner for each estimate. The bar compares startup memory with free GPU memory at preview time. The reserve is part of the free space left after startup. Weights include the drafter. On unified-memory machines the CPU and GPU share memory, so adding their totals would double count it. Pool and imported comparison profiles have no combined estimate. Disabling fit checks also disables this comparison.

After a preview, Forge uses the selected installation and model to narrow the KV choices and explain placement restrictions. Experimental formats require the experimental setting. Mistral 5 Nano can try host-backed KV when supported. Muse Glimmer can also try automatic spill. GLM-5.3 uses fixed f32 storage. The actual choices depend on the installed engine.

Choose **Max context → Preview capacity** to estimate the largest conversation that fits in GPU and system memory without SSD spill. Forge checks the selected model, allowed GPU layouts and KV formats, context cap and RAM reserve using Basalt's memory planner. It tests the upper limit first and searches in 1,024-token steps if needed. Models without a memory estimate show **Unavailable**. The preview does not constrain later benchmarks or prevent OS paging. Other workloads, vision inputs and concurrent conversations can reduce usable capacity.

![Choose a model, goal and optimization depth in Forge](docs/screenshots/02-optimize.png)

[More screenshots](docs/screenshots) · [Comparing performance](docs/benchmarking.md) · [Build from source](#build-from-source)

## Read and manage results

When two clean, uncached trials have matching settings apart from GPU placement, the recommendation compares decode rates and prefill at the largest common prompt depth. Expert residency is a planner estimate. Forge flags small decode differences when they fall within 3% or the measured spread.

When you request Peer, Split or **One GPU vs peer**, Forge checks placement in a preview first if it has no placement data for this pack. Choose **Run this plan** to benchmark a supported configuration. The reverse order requires stable results and a resident one-GPU configuration.

For automatic Peer selection, if Basalt rejects the full peer group, Forge checks each peer with the primary GPU and validates the remaining group. If that group also fails, Forge uses the first working pair. When automatic Peer binds to a preview, the run uses the group shown there; **One GPU vs peer** and `gpu_topology` factor overrides probe again at launch and can pick a different group if Basalt's result changes. To choose your own cards, select **Peer**, click the primary GPU first, then click each peer. Select **Peer** again to return to automatic selection. For example, `--pin gpu_topology=peer --pin peer_devices=0,2` uses GPU 0 as primary and GPU 2 as its peer. Forge checks that exact selection with your installed Basalt build and does not use the pair fallback; if Basalt rejects it, choose different cards or return to automatic selection.

- **Decode** measures how fast the model generates tokens. **Prefill** measures how fast it processes input. Compare rates at matching prompt lengths and workloads.
- **Saved context** is the serving limit. Resident and startup estimates describe what may fit in memory. Check measured trials for speed at longer contexts.
- **Hardware → Overview** shows the last scan of GPUs, VRAM, peer access and system memory. Select **Rescan** to refresh it. **Compatibility** shows individual checks. **Last opened run** keeps the recorded hardware and placement estimates separate from the current scan. Use **Preview plan** to check placement for a pack or **One GPU vs peer** to measure the difference.
- With three or more GPUs, **Hardware → Multi-GPU** shows combined memory, available memory when every reading is valid, current and maximum PCIe links, and NVIDIA peer reads where reported. Each matrix row reads from the column GPU. A question mark means unknown. Preview a model with automatic GPU selection to see Basalt's Peer and Split support. With five or more GPUs, select an Overview table row to see board and architecture details.
- To interrupt a benchmark, select **Stop run** and confirm. Open **Profiles & runs** to **Resume** it or inspect completed trials. For noisy measurements, select **Rerun unstable trials** or **Rerun trial** on a single row.

Press **F1** to open **Guide & info** or return to your previous screen. Browse a tab and expand a question, or search across all tabs. **Clear** restores the topic you were reading. **Help** beside a setting opens its answer directly.

## Reference

<details>
<summary>Installation checks, model discovery and Linux launch options</summary>

Forge accepts the Basalt folder, its `tools` folder or the engine executable. It checks the following files relative to the install.

- `bin/basalt` (or `bin\basalt.exe` on Windows)
- `.venv/bin/python` or `.venv\Scripts\python.exe`, or a Python override (needs NumPy)
- `bin/basalt-bench` for live optimizer runs
- `bin/basalt-device` (recommended for hardware detection)
- `docs/community/runs` (optional). Forge prefers this folder, then the refreshed cache, then the bundled snapshot. Only community runs with a recorded Basalt version of v0.10.0 or later can influence defaults or Quick targets. Forge skips older runs and runs with missing or invalid versions. **Settings → Folders → Refresh community data** downloads a Basalt source archive from GitHub using the validated Python installation. Forge reads only community JSON and replaces the cache after validation. Main desktop builds refresh the bundled snapshot automatically.
- `data/flags.toml` (recommended for flag metadata)
- `docs/models/models.json` (recommended for model context metadata)

The engine and Python are required. Both the bundled optimizer self-test (`--selftest`) and `basalt doctor --json` must pass. You can set a Python override in Settings. On Windows, when the engine sits in a Basalt Desktop `Manager\engines\...` folder, Forge also adds the cuBLAS DLLs under `Manager\cuda\<version>` to the engine command PATH.

Forge looks for `.basalt` files in these locations.

- `<root>/models`
- a sibling `models` folder
- the **Models folder** set on the Setup or Settings page
- the last selected model folder when no extra folder is configured

Select **Get packs** for a sample Hugging Face command. **Copy command** uses your configured models folder or Basalt's `models` folder. Run it in a terminal with uv installed, then select **Rescan**.

Forge searches up to depth 3, keeps unnumbered packs and `-00.basalt` / `-01.basalt` files, and skips `-02.basalt` and higher parts. Select a pack from the list. Use **Choose folder** to add a different location or **Rescan** to refresh the list.

If FUSE is unavailable, use the portable archive or run `./Basalt-Forge-x86_64.AppImage --appimage-extract-and-run`. To add the AppImage to your applications menu, move it to a permanent location and choose **Settings → About → Add or update applications menu entry**.

</details>

<details>
<summary>Goals, search depth and optimizer flags</summary>

The built-in optimizer uses the selected Python interpreter. The goal sets `--use-case`.

- **Auto** combines single-stream testing with a context ceiling probe (`--use-case auto`).
- **Single stream**: one request at a time.
- **Max context**: largest usable context.
- **Multiple agents**: concurrent server with 4 streams.
- **Multi-user**: server with 8 light streams.
- **All three**: single, context, and agents.

Every invocation includes `--basalt-root <root> --model <pack> --json --use-case <goal>` and any applicable overrides.

| Action | Additional arguments |
| --- | --- |
| Instant profile | `--instant-config <run>/basalt_config.json` |
| Preview plan | `--plan-only` with `--quick` or `--full` |
| Run optimizer | `--run --out <run> --config-out <run>/basalt_config.json --html <run>/report.html` with `--quick` or `--full` |

Quick normally measures Basalt defaults and two tuned profiles with three passes each. The control keeps your context, concurrency, precision constraints, reserves and pinned settings. Explicit comparisons, custom factor lists and single-trial budgets retain their own designs. The overall median determines the score. Forge also shows first-pass and subsequent speeds.

If the tuned result is within 3% or the measured spread of the control, or either result is flagged, Forge reloads the two profiles in reverse order when the run budget permits. If the gain remains uncertain, Forge prefers stable Basalt defaults. The trial history includes the additional loads.

For single-stream decode, Forge compares INT8 and FP16 KV at the same context when supported. Chat and follow-up prioritize cache settings, coding prioritizes suffix drafting, service tests KV pool settings and document analysis tests prefill settings when available. The selected workload determines which measurements count toward the recommendation.

### Interpreting a benchmark

- **Quality** compares the same completed answer checks across profiles. Missing answers are listed separately. If there are no checks in common, Forge saves the report without choosing a profile.
- **Service** counts requests that meet both the two-second first-token limit and the ten-second total latency limit. Quick measures one stage per profile and can repeat close comparisons in reverse order. Full measures three stages on the same model load, reports the median qualifying rate and shows the spread. Allow about ten extra seconds per profile for Full service sampling. Slow conversations can take longer.
- **Save speed profile** is an explicit choice when Quality is unverified or Service has zero qualifying requests per second. Closing the report leaves previous profiles untouched. A saved fallback retains the reason in the report. On the command line, repeat the original run options with `--resume RUN_FOLDER --accept-speed-fallback` instead of `--out RUN_FOLDER`. A report alone returns success with `valid: false`, a `fallback` offer and no config path. Check `valid` before launching.

### Recovering or repeating a run

Forge checks the engine, benchmark tool, model parts, machine and workload before reusing trials. Older results remain readable. If Forge cannot verify a match, choose **Rebenchmark now** or **Benchmark again** to measure from scratch in a separate folder. The new run skips cached measurements. In the CLI, specify a new `--out` directory.

A critical host RAM error stops further loads. Completed measurements stay in the trial log. Free enough memory before resuming. If a save is interrupted, resume with the original output paths to restore the previous files. Forge blocks launch when a saved profile cannot be matched to its report.


Forge prefers drafting when Basalt enables it. Quick keeps the same drafter, speculative window and suffix drafting settings as it increases context. Use **Drafting on vs off** for an explicit comparison or pin `spec=0` to disable drafting.

**Auto KV** starts with INT8 when available. NVFP4 is the next choice and can take priority for concurrent workloads when it keeps more context in GPU memory. NVFP4 is lossy. Choose **Near lossless** to exclude it or select a specific format to keep it fixed.

When experts would spill into system RAM, Quick checks both eligible formats at the same context and prefers the one that keeps more experts on the GPUs. This comparison requires fit checks and an expert count from Basalt. Ties keep the original format.

Max context uses Basalt’s estimates for the selected GPU mode. It counts capacity up to your context limit. When formats offer the same usable context, Forge prefers one that keeps the model in GPU memory, then INT8 and NVFP4.

Max context measures prefill at 16K, 32K and 64K. Forge shortens prompts when needed to leave 2,048 tokens free, so choose at least 67,584 tokens for the full 64K test. The selected trial shows each measured depth. The conversation decode fixture is separate from these prefill tests.

Quick can try replacement candidates after failures. It can miss a faster configuration. When a longer context loses, Quick rechecks unstable trials and tries an intermediate context before falling back to the shorter one. Select **Exhaustive sweep** with Quick to run the wider one-repetition search. Explicit targets, screening, confirmation, custom levels, factor overrides or multiple iterations also enable the wider search. Full uses three repetitions and confirmation.

Auto can test native context first when a community run scores at least 90% similarity. The reference must match the model, quantization, GPU layout, operating system, GPU mode and KV format. Forge checks reported power limits, requires a compatible engine release and a run from the past 90 days, and checks agreement between independent contributors. Older or incomplete rows can still guide the search. Quick stops early only if both conversation and 16K prefill reach 85% of the reference without measurement warnings.

In Full single-stream tests, a decode result within 3% of a clean contender at the same context and workload can receive two extra passes within the trial timeout. These passes count toward the same profile. Forge retains the initial samples. With default throughput tuning, Forge can stop exploring a draft window, draft expert count, CPU worker count or prefill CPU share after it loses by more than 15% in at least two matched comparisons with at most 5% spread. Explicit factor sweeps, targets, confirmation mode and exhaustive searches disable that pruning.

With advanced logging enabled, Forge checks for NVIDIA thermal slowdown events on the selected cards during measurements. Older drivers may only provide clocks and temperatures. Flagged measurements should be repeated after the system cools.

Forge scores one-card references against the GPU running the model. Other installed cards do not affect that score.

For Auto and Single stream, default Quick measures conversation and prefill. Select Full, Exhaustive sweep or an explicit repetition count to include prose and long structured generation. An explicit context below 10,240 tokens also omits structured generation to leave room for its prompt. The HTML report lists the fixtures. Compare throughput only across matching workloads.

</details>

<details>
<summary>GPU selection, memory, ports and expert settings</summary>

In **Settings → Optimize**, turn on **Customize optimization**, **Expert settings** or both, then select **Save settings**. Both sections start hidden. Hiding a section keeps its current overrides. Optimize warns when hidden options differ from the defaults.

**Customize optimization** groups performance targets, concurrency, hardware and memory, model features and comparisons. The available controls follow the selected goal, pack and depth. A hidden preference becomes available again when you return to a compatible configuration.

**Expert settings** groups search limits, safety, pins, logging and measurement reuse. **Reset to defaults** restores the saved depth and preferences and clears other overrides. It keeps the current pack and goal.

**Settings → Optimize → Optimization defaults** stores the depth, logging, measurement reuse and RAM and VRAM reserves for new profiles. Leave a reserve blank for automatic selection. An explicit value in MiB becomes a pin. To specify the same setting in an expert pin or factor instead, clear the reserve field. Saved profiles and resumed runs keep their original settings.

**Saved profile port** applies to Instant and Optimize. Leave it blank to save 8080 when it is free, or a random free loopback port when it is not. The result page shows the saved port. Enter a port from 1 to 65535 to require it (`--serve-port N`). If that port is busy, Forge preserves the previous profile. A port can become occupied after saving. In that case append `--port N` to the Basalt start command. Trial and verification servers always use temporary ports.

- **GPU mode** selects Auto, One card, Peer, Split or Pool (server goals only). This updates the `gpu_topology` pin. Unsupported modes give an error before benchmarking. On a multi-GPU system, select **One card** and choose the visible GPU. Selecting **One card** again lets Forge pick the card. The CLI equivalent for the second visible card is `--pin gpu_topology=single --pin gpu_device=1`. The selected index is used for planning and saved in the profile.

- **Maximum context**, **Parallel streams**, and **KV format**. A specific format such as int8 is fixed. Auto, Near lossless, and Any allow Forge to choose.
- **Target decode rate**, **Target prefill rate**, and **Target context**
- **Minimum stream rate** and **Minimum decode rate**
- **Iterate passes**, **Repetitions**, **Levels**, **Maximum runs**, and **Timeout (seconds)**
- **Context ceiling probe**: **Default**, **On**, or **Off**. For **Run optimizer**, **On** adds `--probe-ceiling` and **Off** adds `--no-probe-ceiling`. **Default** adds neither.
- **Vision** defaults to **Dynamic**. On supported packs this enables image input on demand and caches media. **Off** makes new Forge profiles text-only. Single-stream trials measure text only. When you browse for a saved profile to compare, it keeps its own vision and media cache settings even if it wins.
- Checkboxes: **Morris screening**, **Confirm optimum**, **Exhaustive sweep**, **Include experimental**, **Allow lossy settings**, and **Skip fit pruning**
- **Pins (one NAME=VALUE per line)** and **Factor overrides (one NAME=v1,v2 per line)**

**Target decode rate**, **Target prefill rate**, **Target context**, **Minimum stream rate**, **Minimum decode rate**, **Iterate passes**, **Repetitions**, **Levels**, **Maximum runs**, and **Timeout (seconds)** apply to **Preview plan** and **Run optimizer**. **Instant** uses the goal, context, applicable streams, KV, vision, saved port, safety settings, pins and logging. It skips the search and all benchmark measurements.

Forge checks the estimated host footprint for direct n-gram reads and a RAM-backed table on each supported GPU layout. When the RAM table would crowd out experts or the system reserve, Forge prefers direct reads. A missing estimate also defaults to direct reads. You can override this choice with a `ple_io` pin.

</details>

<details>
<summary>Compare a saved profile and interpret confidence</summary>

To compare your own profile, choose **Quick** with **Auto** or **Single stream**. In **Customize optimization → Comparison**, enter the absolute path to a trusted single-model Basalt v2 JSON file under **Compare with a saved profile**. Preview shows both candidates. Forge checks the pack and GPU placement and rejects settings it cannot reproduce. It uses the model and engine settings from the file and creates its own local server settings.

Forge measures its first candidate and the saved settings with the same context, seed, conversation workload and prefill depths. Both use the larger RAM reserve. Set **Maximum context** if you want a smaller limit. These measurements bypass cache reuse and community early stopping. A RAM failure stops the comparison. Forge writes the winning settings to the run folder. A single run can vary with disk and memory pressure. Increase **Repetitions** to repeat the workload within each model load.

The optimizer CLI accepts `--quick --use-case single --compare-config /path/to/profile.json`. The reported disk size describes expert placement at startup. It does not measure how many bytes were read during decoding. The placement estimate uses Basalt’s plan to show how many experts fit on the GPUs; the engine’s expert RAM allocation is reported separately.

**GPU mode → Auto** starts with one GPU when Basalt reports that the model fits. When both placements succeed and the model fits on one card, Forge requires more than 3% higher throughput with no instability warnings on either trial before recommending extra GPUs. It compares total throughput for concurrent workloads and decode speed for single-stream workloads. Explicit GPU pins and capacity fallbacks still work. Choose **One GPU vs peer** to measure the difference at matching settings.

In the desktop app, **One GPU vs peer** temporarily sets GPU mode, card selection and shares to Auto. **Drafting on vs off** temporarily ignores the `spec` pin. Choose **No comparison** to restore those settings.

**Fastest** and **Longest tested** show the measured leaders even when the single-GPU preference changes the Balanced pick or saved profile. A single trial can win several categories. Forge shows that trial once. For a longer serving context, choose the Max context goal and check the saved limit after benchmarking.

Confidence describes measurement stability, not the size of the winning gap. Clean measurements start at Medium. Three valid repetitions or a successful early stop with corroborating community data can raise it to High. A warning lowers it to Low. Forge flags missing or inconsistent measurements, throughput spread above 15%, large GPU clock changes and possible RAM spill. When the winner’s lead is smaller than the pass variation, the result page and HTML report add a close-finish note; the pick itself is unchanged. The result page and HTML report share the same pick cards, labels, trial warnings and retry reasons. The optimizer selects the picks and saves them to `summary.json` and the trial ledger. For an older run with no saved view, Forge rebuilds the display picks and notes from its saved trials.

Spread is the fastest rate minus the slowest, divided by the median. Forge rounds the percentage to one decimal place for both retry decisions and warnings. For variable server trials with at least three scored batches, the warning also shows the first batch and the spread of the remaining batches. The first batch still counts toward the score. Diagnostic replay is excluded.

The built-in optimizer sets `reasoning_effort: "none"` for raw speed trials and counts decode tokens after the first token. Server trials report **ttft_ms** in the result files, the HTML report, and the trial tables.

</details>

<details>
<summary>Reuse measurements and retry trials</summary>

In **Expert settings → Diagnostics & reuse**, enable **Reuse matching measurements** to share successful measurements between live runs in the same runs folder. The CLI equivalent is `--reuse-measurements`. Reuse is off by default. Each lookup requires a current fit check. Skipping fit pruning disables reuse. Confirmation trials always run fresh.

Forge keeps up to 256 entries for 30 minutes in `.forge-cache` under the runs folder. Keys include engine and benchmark binaries, model part metadata and headers, hardware, driver, benchmark fixtures, workload and settings. Missing or changed identities prevent reuse. Delete that folder to clear saved measurements. The cache does not capture competing machine load, so leave it off when comparing performance.

On a result, trial rows with warnings or an unstable measurement show **Rerun trial**. Use **Rerun unstable trials** in the result header to re-measure all flagged trials, or **Rerun trial** on one row to re-measure that trial alone. Forge resumes the same run, reruns only the selected configurations with the same settings, and writes a new summary and HTML report. Other rows stay read-only. The CLI equivalent is `--run --resume <run> --retry-flagged`, or add `--retry-trial <trial_id>` to select one trial.

</details>

<details>
<summary>Verify profiles and manage run history</summary>

Open **Show technical details** to inspect the saved configuration. For measured profiles, **Open report** opens the standalone HTML report. Select a trial to see its settings, warnings and individual measurements.

Select **Verify profile** to start `basalt serve --config <profile>` and send short code, prose and chat prompts with reasoning off. Profiles with vision enabled also receive a small PNG. Forge checks that responses stream and shows time to first token and decode speed for each prompt. Decode speed counts tokens after the first. Use **Extended check** for sustained conversations and fixed answers.

**Summary** shows the saved settings, launch actions and check status. **Performance** explains the measured picks and confidence. Its cards lead with the metric that selected the saved profile, including the tested prefill depth or median follow-up latency when those picked it. **Memory** shows placement and context estimates, including the estimated GPU expert count alongside expert RAM allocation when Basalt’s plan provides them. **Trials** lists individual measurements. **Diagnostics** contains verification details and optimizer output. Instant profiles and previews skip Performance and Trials.

Forge saves the latest result of each check separately in `verification-basic.json` and `verification-extended.json` in the run folder, including timings, failures and the environment. Checks never change the ranking. A pass from an older `extended-check.json` is shown as historical. A check runs against the currently selected Basalt install; after an upgrade the result page says which version was checked and which version is now selected. Answers that give the right value with extra explanation are marked separately and do not fail review by themselves.

Reopening a run compares the profile SHA-256, model and engine file identities (path, size and modification time), Forge version, and the latest installation scan’s engine version, driver and ordered GPU configuration. Free VRAM and current PCIe speed fluctuate and are ignored. After hardware or driver changes, use **Hardware → Rescan** and verify the profile again. An incomplete scan cannot confirm a previous pass.

In **Profiles & runs**, **Latest** lists the newest runs from every model with the model name on each row. **Models** lets you select a model and choose a variant if more than one pack is available. Forge groups recognizable model names and sizes for browsing. For example, Qwen4-35B-A3B has separate MXFP8 and Unbound-NVFP4 variants. Check the full pack path above the runs to distinguish copies in different folders. Each path keeps its own history, newest first. Use **Older** and **Newer** to browse five runs at a time. A run that finishes while you are viewing something else stays on the sidebar as **Done** until you open its result.

If a history record file is damaged, Forge keeps that file, shows any entries it can recover, and leaves the individual run folders intact. If the legacy `recent-runs.json` index is damaged, Forge leaves the original file in place and writes any recovered entries to the new record folder.

Model tabs use saved Basalt metadata and the pack header, then the installed model catalog and filename patterns. Architecture alone cannot identify a family. Forge reads the catalog again on a model rescan. A newly installed pack appears in history after its first preview, Instant profile or benchmark. Custom packs without useful metadata may get separate tabs.

**Delete** opens a confirmation for one entry. **Remove from history** keeps its files on disk. **Move to Trash** also removes the run folder, including any saved profile, report and logs. Update commands that point to that profile before moving it. Forge leaves the model pack alone. If the folder is missing, contains extra files (including leftover temporary files) or cannot be verified, only history removal is available.

</details>

<details>
<summary>Settings and data folders</summary>

Choose **Save settings** to keep changes to the install, Python, models and output folders. Check a changed install or Python interpreter before saving. **Revert** restores the saved values. Moving or closing the window saves its position and size separately.

Forge stores its data in the operating system data folder under `Basalt Forge`:

- Linux: `~/.local/share/Basalt Forge/`
- Windows: `%APPDATA%\Basalt Forge\`

The data folder contains the following files and directories.

- `settings.json`: install path, Python override, models folder, model path, runs folder, and saved window position and size.
- `recent-runs.json`: legacy run history index. Forge reads it when `recent-runs.history/` is missing.
- `recent-runs.history/`: one run history record file per entry. If Forge cannot write history, the result page shows a short warning and the details are available under **Show technical details**.
- `runs/`: one folder per run.
- `optimizer/`: extracted built-in optimizer files.
- `forge.lock`: single-instance lock file.

Only one instance can run per data folder. Forge saves the window position and size in `settings.json` and restores them on the next launch. On Linux, Forge uses XWayland when `DISPLAY` is available so it can place the window after the desktop maps it. On a pure Wayland session without XWayland, the compositor controls window placement.

</details>

<details>
<summary>Output files</summary>

Each run gets its own folder under the runs folder. The files vary by mode.

- `forge-request.json`: the request Forge sent to the built-in optimizer
- `forge-result.json`: the JSON result returned by the optimizer
- `forge-output.log`: captured optimizer output
- `basalt_config.json`: the generated profile
- `report.html`: the standalone report with picks, trial notes, warnings and out-of-bounds levels
- `summary.json`: results, shared `views` (picks, labels, trial notes), saved analysis for retries and pick data
- `probe.json`, `baseline.json`: hardware and baseline data when written
- `trials.jsonl`: the trial ledger with `RESULT` and `PICKS` events for resume, pick display and retries

Forge writes its own JSON files atomically with a temporary file and rename.

Forge validates a staged profile with `basalt config check` before replacing a saved file. A failed check preserves the previous file and marks the new result as failed.

</details>

## DGX Spark and Linux ARM64

The development branch supports Linux ARM64. Build Forge on the machine using the instructions below. Use a native [Basalt ARM64 installation](https://github.com/jesdga95/basalt/blob/main/docs/arm64.md) built for the GPU in your system. On a headless Spark, build the terminal edition with `cargo build --release --locked --manifest-path tui/Cargo.toml`.

Forge recognizes GB10 and CUDA compute capability 12.1 even when the driver reports no VRAM size. With a single Spark GPU selected, **Preview** checks GPU allocations, host allocations and both memory reserves against the same available RAM. It respects Linux cgroup limits. A plan needing 60 GiB on the GPU, 16 GiB on the CPU and 5 GiB in reserves is 1 GiB short when 80 GiB is available.

On Spark, Forge starts with a 4 GiB RAM reserve when supported and gives priority to cache, prefill and speculative decoding settings. Basalt chooses expert residency and table storage unless you pin them. Use **Settings** to adjust reserves for other applications. A blank reserve keeps automatic sizing. An explicit zero removes that reserve. Discrete GPUs on ARM64 keep separate RAM and VRAM budgets.

On an ARM64 Linux host with `squashfs-tools` installed, run `cargo build --release --locked` and then `bash packaging/appimage.sh`. The result is `target/Basalt-Forge-aarch64.AppImage`. The portable archive for this architecture is named `Basalt-Forge-linux-aarch64.tar.gz`.

## Build from source

Use stable Rust with Cargo (2024 edition). On Windows, install the MSVC toolchain and Visual Studio Build Tools with **Desktop development with C++**. On Linux, use a C linker and X11 or XWayland. On Debian or Ubuntu, run the following command.

```bash
sudo apt install build-essential libxcb1-dev libxkbcommon-dev libxkbcommon-x11-0
```

From the project root, run `cargo build --release`. The executable is `target/release/basalt-forge` on Linux or `target\release\basalt-forge.exe` on Windows. Use `cargo run --release` to build and launch in one step.

<details>
<summary>Development checks</summary>

```bash
cargo fmt --all --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
python -m unittest discover -s optimizer/tests -v
PYTHONDONTWRITEBYTECODE=1 python optimizer/run_optimizer.py --selftest
```

The Rust tests run without a display. Optimizer tests need NumPy and run without a GPU or Basalt install. See the [CI workflow](.github/workflows/ci.yml).

</details>

## Testing and feedback

Special thanks to [Geoff Goss (@ringleader3)](https://github.com/ringleader3) and Candy, his local AI assistant, for testing Forge on [Windows](https://github.com/giveen/Basalt.Forge/issues/61) and [Linux](https://github.com/giveen/Basalt.Forge/issues/70). Geoff ran the app, reviewed the findings and filed the issues. Candy helped test new builds and write up the results. Their [dual-GPU testing](https://github.com/giveen/Basalt.Forge/issues/63) helped us make it easier to tell two identical cards apart.

## Credits and licenses

- Fonts: Geist, Geist Mono, and Basalt display fonts. See `assets/fonts/OFL.txt` for the SIL Open Font License notice.
- Icons: Basalt Desktop SVG icons. See `assets/LICENSE-basalt-desktop.txt` and `assets/icons/LICENSE-basalt-desktop.txt` for the MIT notice.
- Optimizer: [Basalt PR #2756](https://github.com/jesdga95/basalt/pull/2756), MIT. See `optimizer/LICENSE` and `optimizer/NOTICE.md`.
