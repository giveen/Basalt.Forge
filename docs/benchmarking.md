# Comparing performance

Multi-user estimates a context window per conversation. Forge divides the startup token estimate for the selected GPUs and KV format by the larger of requested streams and configured server slots, then applies the model limit and your context cap. Without a usable estimate it starts at up to 16K. The shared pool can fill unevenly. This estimate cannot guarantee that every stream will reach the limit together. Pin `max_context` to test a specific window.

Open **Advanced options** to choose a benchmark workload. Conversation, prose and structured output use Basalt's decode fixtures. Coding uses the local server to generate a Python bug fix and regression tests. It measures generation speed only. Forge never executes the generated code. Server goals support their default conversation workload and coding.

For a controlled Quick run, choose **One GPU vs peer** or **Drafting on vs off**. Clear pins for the setting under test. Both profiles use the same context, workload and KV format. Forge runs three passes per profile by default, bypasses saved measurements and shows the measured change in throughput. A profile that fails to fit cannot establish a speedup.

For server workloads, the first batch starts after the server is ready. Fresh follow-ups keep the shared system prefix and change the user input. The last batch replays the previous requests to measure cache reuse. Only fresh batches count toward the ranking. Select a trial to see aggregate throughput, median per-stream speed, time to first token and cache hits for each batch. The first batch can benefit from an existing OS file cache.

Forge adds up to two passes when the range exceeds 15% of the median across multiple passes. For single-stream benchmarks this check applies to contenders within 3% of the best observed speed, subject to the timeout. A community speed appears only for a compatible hardware, quantization, KV, topology and workload match.

Full search checks up to two individual settings after each sweep, starting from the measured balanced pick. A faster result becomes the starting point for the next check. These checks keep GPU placement and context fixed. Explicitly requesting **Confirm** instead tests the combined prediction.

CLI examples include `--quick --use-case single --workload conv --isolate gpu`, `--quick --use-case single --workload struct --isolate spec` and `--quick --use-case agents --workload coding`.
