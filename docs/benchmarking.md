# Comparing performance

Multi-user estimates a context window per conversation. Forge divides the startup token estimate for the selected GPUs and KV format by the larger of requested streams and configured server slots, then applies the model limit and your context cap. Without a usable estimate it starts at up to 16K. The shared pool can fill unevenly. This estimate cannot guarantee that every stream will reach the limit together. Pin `max_context` to test a specific window.

Open **Customize optimization → Performance** to choose a benchmark workload. Conversation, prose and structured output use Basalt's decode fixtures. Coding uses the local server to generate a Python bug fix and regression tests. It measures generation speed only. Forge never executes the generated code. The available workloads depend on the goal.

For a controlled Quick run, open **Customize optimization → Comparison** and choose **One GPU vs peer** or **Drafting on vs off**. Clear pins for the setting under test. Both profiles use the same context, workload and KV format. Forge runs three passes per profile by default, bypasses saved measurements and shows the measured change in throughput. A profile that fails to fit cannot establish a speedup.

### How Forge confirms a second GPU helps

When the model fits on one GPU, Forge requires a multi-GPU finalist to beat it by **more than 3% in both orders**. The controlled GPU comparison loads one GPU, peer, peer, then one GPU. This order is called ABBA. Each load starts a new engine process. With the default three passes, the first two trials supply the first pair. The reverse pair checks whether the gain repeats.

In automatic searches, Forge reserves this check for a clean multi-GPU finalist more than 3% ahead. It runs four fresh loads at the finalist’s settings with only GPU placement changed. Each uses at least three passes. Context, KV, drafting, cache settings, workload and parallelism stay fixed. The OS file cache can still vary. The extra loads count against the run limit and stay separate from the search trials. If the limit leaves insufficient room, a load fails, or measurements are flagged or disagree, Forge keeps one GPU. A pinned topology or a model that needs additional GPU capacity can still use multiple cards.

Each comparison uses the median of the same number of initial passes per load. Extra adaptive passes still inform the stability check and the original trial score. If you request fewer than three passes, the controlled comparison needs two initial trials plus four fresh confirmation loads. When Forge starts a fresh four-load comparison, both multi-GPU loads must also beat the original one-GPU finalist by more than 3%. Replays never contribute to the score.

The fastest observed trial remains visible. The saved profile follows the confirmation result. Open the multi-GPU trial notes for the rates in load order, or inspect `gpu_confirmation` in `summary.json` or the optional `forge.log`.

For server workloads, the first batch starts after the server is ready. Fresh follow-ups keep the shared system prefix and change the user input. The last batch replays the previous requests to measure cache reuse. Only fresh batches count toward the ranking. The first batch can benefit from an existing OS file cache.

Multiple agents requests a detailed checklist or coding task with up to 128 generated tokens per stream. Multi-user uses up to 256. Resuming an older run with completed agents trials keeps the earlier prompt and 256-token cap. Compare profiles using the same workload. The report shows how far apart the first tokens arrived and how long all streams were active together after receiving their first tokens. This measures client-visible overlap. It cannot tell whether the GPU ran requests concurrently.

Select a trial to compare batches. Aggregate throughput divides all generated tokens by the time until the last stream finishes. A long gap between the first and last finish can lower that rate. Compare time to first token and prompt cache hits as well. Later batches may reuse the shared prefix even though each user prompt is new.

When overall spread exceeds 15%, Forge distinguishes a slow first batch from continued variation. At least three later fresh batches must all be faster, have higher measured cache reuse and stay within 15% spread. In that case Forge shows the full spread and caps confidence at Medium. Missing cache readings or continued variation keep the instability warning. Replay never counts toward this check or the score.

### How Forge checks server trials

Forge uses Basalt’s `/apply-template` and `/tokenize` endpoints before timing generation. It adjusts the shared prefix and user message to match the requested token count. Trial notes compare the prompt target and output limit with the token counts Basalt actually reported per stream. If calibration is unavailable, Forge uses an estimate. Forge flags fresh prompts more than 5% off target. Older runs keep their original prompt sizing when resumed.

Each scored stream must return text, a normal finish reason, valid token usage and the final `[DONE]` event. A server error or incomplete stream fails the batch. A failed diagnostic replay leaves the fresh measurements intact and adds a warning. The server trial timeout covers startup, calibration and all batches together, including extra passes. Server cleanup can take additional time.

On resume and retry, Forge checks current fit before reusing or running a configuration unless fit pruning was explicitly disabled. A configuration that no longer fits is skipped.

### Extended checks on a saved profile

Select **Extended check** on the result page to run Verify plus a service test and fixed answer checks. These use a separate local server and leave the saved profile and its ranking unchanged. Results stay on screen until you switch runs. Advanced logging adds numeric results and check statuses to `forge.log`.

The service test starts clients 50 ms apart. Each asks for three names, then sends the actual answer back with a follow-up. A client starts the next conversation independently. Forge tests one client, then two and up to four as the saved profile’s slot count allows. Each level targets at least ten seconds and four conversations, with at least two conversations per client. Each turn allows 64 output tokens. A level stops at 120 seconds or 1,000 conversations. A failed request stops that client.

**Qualifying requests/s** counts successful turns that met both targets divided by the entire level duration. Defaults are two seconds to first token and ten seconds to completion. A slow successful turn still contributes to total tokens/s. Failed and unstarted turns are listed separately. Medians and slowest decode speed use successful turns only. Short samples cannot establish tail latency.

The eight text checks grade exact JSON, a tool name and its arguments, retrieval from up to 8,192 prompt tokens, arithmetic, ordering, code reading, a corrected conversation and a seeded calculation under sampling. Vision adds left/right colors. Forge never executes generated code or tools. The checks report passed, failed or unavailable.

For a saved profile with `route-tail-skip`, `route-prior` or `relaxed-drafting`, the extended check unloads it and starts Basalt again with those options removed from a temporary copy. It compares the same model and fixture prompt lengths and reports regressions, improvements, unchanged results or inconclusive comparisons. The original file is preserved. Relaxed drafting only affects sampling. Routing changes can have no effect when every expert fits on the GPU. These examples cannot establish precision equivalence. Basalt’s full quality suite uses a separate BF16 reference.

### Choosing an optimization workload

Use **Customize optimization → Performance → Benchmark workload** or pass `--workload` during Preview and Run. The workload pick ranks eligible measured candidates after GPU placement checks. The original speed and context remain visible. Search design and GPU confirmation still use the goal’s throughput metric.

| Workload | Selection rule |
|---|---|
| Interactive chat (`chat`) | Lowest median first-token time, then strongest slowest stream |
| Coding (`coding`) | Highest Python generation throughput, then draft acceptance when available |
| Agent follow-ups (`followup`) | Lowest median second-turn time, then highest cache reuse |
| Service targets (`service`) | Most qualifying requests/s over at least five seconds, then lowest median latency |
| Long prefill (`prefill`) | Fastest prefill at the largest shared test depth |
| Throughput (`throughput`) | Highest goal throughput |
| GPU headroom (`memory`) | Most estimated VRAM left on the tightest participating card |
| Quality first (`quality`) | Most text checks passed, then throughput |

Service and follow-up tests use the requested client count and exclude incomplete levels. Quality first runs the text checks on each candidate. Use Extended check on the saved profile for vision and the separate lossy comparison. These extra measurements consume the trial timeout. If the selected measurement is unavailable, the recommendation explains the fallback.

For CLI use, add `--sustained`, `--quality` or both to `python3 optimizer/verify_profile.py --basalt-root /mnt/storage/basalt --config /path/to/basalt_config.json`. Set `--duration`, `--stage-timeout`, `--ttft-target` and `--latency-target` in seconds. Use `--duration 0 --conversations 12` for a fixed workload. JSON `ok` indicates the check ran successfully. Inspect `needs_review` for missed targets, incomplete conversations and answer checks that did not pass.

### Reporting a profiling problem

Select **Expert settings → Diagnostics & reuse → Advanced logging** before reproducing the issue. Open **forge.log** on the result page or find it in the run folder, including after a stopped run. Resume and Verify append to that run's log. For the CLI, use `--advanced-logging` with `--out` or `--resume`.

Each line is a JSON event with a UTC timestamp. The file includes hardware and model details, memory estimates, trial settings, per-pass or per-stream measurements, cache reuse, finish reasons, selection and failure information. During profiling, Forge samples visible GPUs about every two seconds when NVIDIA telemetry is available. Samples can miss short peaks. Logging is off by default.

With advanced logging on, server trials and Verify also read Basalt’s Prometheus metrics before the first timed request and after each batch. The reads are outside the throughput timer and share the server trial deadline. Unsupported or slow exporters are skipped. Each `engine_metrics` event separates the following measurements.

- `delta` covers the interval since the last snapshot. Queue wait runs from arrival to the start of prompt processing. Histogram buckets count requests at or below each bound in seconds. Preempted time sums across requests and can exceed elapsed time. Missing counters are unknown. A counter reset discards the interval.
- `gauges` and `gpu` show current slots, KV use and capacity where supported, expert slots and GPU memory. GPU indexes follow the server’s visible devices. Compare with the planned card roles in `fit.placements`. Peer slots can hold duplicate experts. Forge uses the plan’s host expert count to estimate GPU coverage.
- `server_peaks`, GPU peak bytes and `server_totals` cover the server lifetime. Sampling can miss short bursts. A peak seen after a replay might come from an earlier batch.

Look for queue waits and preemptions in the trial notes. Compare them with client first-token gaps and the per-stream `engine_timings` in the log. A long wait alone does not identify the cause. Forge leaves intrusive profiling and trace collection off.

Review the file before attaching it to an issue. Forge excludes prompt and answer text, raw command lines and environment dumps. The log stays local. Include what you expected and which step went wrong. The separate `forge-output.log` contains normal console output and may include local paths.

Forge adds up to two passes when the range exceeds 15% of the median across multiple passes. For single-stream benchmarks this check applies to contenders within 3% of the best observed speed, subject to the timeout. A community speed appears only for a compatible hardware, quantization, KV, topology and workload match.

Full search checks up to two individual settings after each sweep, starting from the measured balanced pick. A faster result becomes the starting point for the next check. These checks keep GPU placement and context fixed. Explicitly requesting **Confirm** instead tests the combined prediction.

CLI examples include `--quick --use-case single --workload conv --isolate gpu`, `--quick --use-case single --workload struct --isolate spec` and `--quick --use-case agents --workload coding`.

## Forge 0.3.4 validation

Quick Auto ran on Linux with Basalt 0.10.0 and an RTX 5090 at 475 W. A desktop RTX 5060 Ti was also visible. All six trials used the 5090 alone. Each profile ran three conversation and prefill passes with advanced logging and measurement reuse off. Both candidates kept the same drafting settings for each pack.

| Pack | Selected KV | Configured context | Spec | Median decode (t/s) | First prefill (t/s) | Later prefill median (t/s) |
|---|---|---:|---:|---:|---:|---:|
| Qwen4 35B A3B Unbound NVFP4 | NVFP4 | 1,048,576 | 8 | 772.15 | 41,899.5 | 41,175.3 |
| Inkling 2 Mini NVFP4 MX8 | NVFP4 | 1,048,576 | 16 | 381.21 | 19,002.4 | 18,810.3 |
| Gemma 4 26B A4B NVFP4 F8 | FP16 | 262,144 | 7 | 493.05 | 22,603.0 | 22,309.9 |

Qwen4 decoded at 784.03 t/s with the 16,384-token candidate. Its longer profile stayed within the 3% selection margin and used about 12.9 GiB more host memory for experts at startup. For Inkling, a separate matched comparison at 1,048,576 tokens reduced startup expert RAM from 9,908 MiB with INT8 to 3,148 MiB with NVFP4. Gemma supported FP16 and FP8 only.

Each selected profile processed a 16,384-token prefill. The configured windows were not filled. These runs did not measure long-prompt decode, output quality, concurrent clients or other hardware. NVFP4 is lossy.

## Forge 0.3.3 validation

New Quality runs accept simple Markdown wrappers around an otherwise exact answer. When retrying a previous run, Forge retains the original scoring rule for all candidates. Start a new run to use the new rule. Older Forge versions cannot read scoring versions, so avoid retrying a newer Quality run after downgrading.

These Linux checks used Basalt v0.10.0, Qwen4-35B-A3B-Unbound v1.4 NVFP4 and driver 620.73.04. They illustrate how to interpret the results on this hardware.

### First and later batches

Two independent peer loads on a 32 GB RTX 5090 and an 8 GB RTX 5060 Ti used four streams, int8 KV, DFlash2 with draft window 8, 65,536 context and 4,091 input tokens per stream. Each stream produced 128 tokens. Forge added two passes to the five requested. The table excludes replay.

| Load | First batch (t/s) | Later median (t/s) | Overall spread | Later spread |
| --- | ---: | ---: | ---: | ---: |
| 1 | 549.6 | 672.9 | 22.0% | 5.4% |
| 2 | 554.3 | 672.3 | 20.2% | 9.0% |

Prompt reuse rose from 56.6% to 75.5%. Mean queue wait fell from 237–239 ms to 136–161 ms. Decoding overlapped on all streams for at least 323 ms per fresh batch. Later batches reported zero preemptions. Both cards were active in the sampled telemetry. Forge reported Medium confidence and kept the first batch in the score.

The [two 16 GB RTX 5060 Ti retests](https://github.com/giveen/Basalt.Forge/issues/50) reported 4.3% and 3.8% later spread on v0.2.8. The bundled optimizer was identical in v0.2.9. Neither set reproduced later spread above 15%. The earlier workload differed, so these results cannot isolate the original cause.

### Vision and resident context

With the 5090 pinned, single stream, int8 KV, 16,384 serving context and a 512 MiB profile reserve, the sequence Off, Dynamic, Off, Dynamic and comparison against the saved Dynamic profile gave the same result five times. The engine plan saw 33,166,196,736 free bytes, reserved 544 MiB in its default plan and reported zero bytes for vision. Its int8 resident limit and Forge’s displayed estimate were both 902,144 tokens. Forge requests this plan before applying profile overrides. The estimate can change with available memory. These runs cannot establish what changed in the original report.

### Answer checks with experts in RAM

On the 5090 with int8 KV, Dynamic vision, a 16,384-token context, draft window 8 and a 16,384 MiB VRAM reserve, Extended check compared `route-tail-skip=7` against a temporary copy with that setting removed. Both loads reported 6,886 GPU slots for 10,240 experts and 9,679,405,056 bytes of experts in RAM at the initial sample. The sampled calculation used seed 42 and temperature 0.6. The other checks used temperature zero.

Both passed structured output, tool arguments, retrieval, arithmetic, ordering, conversation update, sampled calculation and image colors. Both failed the integer-only code-reading format. The saved file’s SHA-256 stayed unchanged. There was no observed fixture regression or improvement. The metrics establish nonresident experts but do not count individual skipped routes or demonstrate numerical parity.
