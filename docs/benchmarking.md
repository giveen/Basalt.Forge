# Comparing performance

Multi-user estimates a context window per conversation. Forge divides the startup token estimate for the selected GPUs and KV format by the larger of requested streams and configured server slots, then applies the model limit and your context cap. Without a usable estimate it starts at up to 16K. The shared pool can fill unevenly. This estimate cannot guarantee that every stream will reach the limit together. Pin `max_context` to test a specific window.

Open **Advanced options** to choose a benchmark workload. Conversation, prose and structured output use Basalt's decode fixtures. Coding uses the local server to generate a Python bug fix and regression tests. It measures generation speed only. Forge never executes the generated code. Server goals support their default conversation workload and coding.

For a controlled Quick run, choose **One GPU vs peer** or **Drafting on vs off**. Clear pins for the setting under test. Both profiles use the same context, workload and KV format. Forge runs three passes per profile by default, bypasses saved measurements and shows the measured change in throughput. A profile that fails to fit cannot establish a speedup.

For server workloads, the first batch starts after the server is ready. Fresh follow-ups keep the shared system prefix and change the user input. The last batch replays the previous requests to measure cache reuse. Only fresh batches count toward the ranking. The first batch can benefit from an existing OS file cache.

Multiple agents requests a detailed checklist or coding task with up to 128 generated tokens per stream. Multi-user uses up to 256. Resuming an older run with completed agents trials keeps the earlier prompt and 256-token cap. Compare profiles using the same workload. The report shows how far apart the first tokens arrived and how long all streams were active together after receiving their first tokens. This measures client-visible overlap. It cannot tell whether the GPU ran requests concurrently.

Select a trial to compare batches. Aggregate throughput divides all generated tokens by the time until the last stream finishes. A long gap between the first and last finish can lower that rate. Compare time to first token and prompt cache hits as well. Later batches may reuse the shared prefix even though each user prompt is new.

When overall spread exceeds 15%, Forge distinguishes a slow first batch from continued variation. At least three later fresh batches must all be faster, have higher measured cache reuse and stay within 15% spread. In that case Forge shows the full spread and caps confidence at Medium. Missing cache readings or continued variation keep the instability warning. Replay never counts toward this check or the score.

### Reporting a profiling problem

Select **Advanced options → Advanced logging** before reproducing the issue. Open **forge.log** on the result page or find it in the run folder, including after a stopped run. Resume and Verify append to that run's log. For the CLI, use `--advanced-logging` with `--out` or `--resume`.

Each line is a JSON event with a UTC timestamp. The file includes hardware and model details, memory estimates, trial settings, per-pass or per-stream measurements, cache reuse, finish reasons, selection and failure information. During profiling, Forge samples visible GPUs about every two seconds when NVIDIA telemetry is available. Samples can miss short peaks. Logging is off by default.

Review the file before attaching it to an issue. Forge excludes prompt and answer text, raw command lines and environment dumps. The log stays local. Include what you expected and which step went wrong. The separate `forge-output.log` contains normal console output and may include local paths.

Forge adds up to two passes when the range exceeds 15% of the median across multiple passes. For single-stream benchmarks this check applies to contenders within 3% of the best observed speed, subject to the timeout. A community speed appears only for a compatible hardware, quantization, KV, topology and workload match.

Full search checks up to two individual settings after each sweep, starting from the measured balanced pick. A faster result becomes the starting point for the next check. These checks keep GPU placement and context fixed. Explicitly requesting **Confirm** instead tests the combined prediction.

CLI examples include `--quick --use-case single --workload conv --isolate gpu`, `--quick --use-case single --workload struct --isolate spec` and `--quick --use-case agents --workload coding`.
