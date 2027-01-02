# Basalt Forge reliability overhaul

Forge should recommend profiles using comparable measurements, stop when the machine runs out of memory, and keep each saved profile tied to its evidence. This plan covers the desktop app, terminal app and optimizer CLI.

## In scope

**Full overhaul.** Address all nine findings from the [reviewed revision](https://github.com/giveen/Basalt.Forge/tree/fd84b37) and restructure the code during the same improvement cycle. The review reproduced six findings with synthetic inputs. Live GPU and Windows checks remain outstanding.

- Share run management, retries, verification and history rules between the desktop and terminal apps.
- Separate trial scheduling, measurement, selection and saving from the optimizer command line.
- Strengthen validation and expand tests for failed, interrupted and resumed runs across all three interfaces.

## Decisions

**Preserve history and offer a fresh benchmark.** If a run uses a different engine or Forge cannot verify that its measurements are compatible, keep the original run readable and disable retries that would mix results. Explain why and offer a fresh benchmark using the saved settings. Start it only when the user requests it.

The new run must leave the original scores, probe, profile and reports unchanged. Test an upgrade from Basalt 0.10.0 to 0.12.0 and a legacy run with missing identity. Neither case may count an old score toward the new recommendation.

**Save inconclusive Quality reports and offer a speed fallback.** When no quality checks can be compared, save the report and explain why. Only save the fastest eligible profile if the user explicitly chooses it. Label the profile as selected for speed with quality unverified. Declining the fallback must leave any existing profile intact.

**Save the Service report and offer a speed fallback when every profile misses its targets.** Show zero qualifying requests per second and explain which latency targets were missed. Save the fastest eligible profile only when the user explicitly chooses it. Label it as selected for speed with service targets unmet. Declining preserves the previous profile.

**Use Adaptive service measurements.** Quick runs one service stage per profile and repeats close comparisons when the budget allows. A single stage cannot establish consistency. Full runs three stages per profile and measures variation in qualifying requests per second. Neither mode uses decode throughput variation to judge service performance.

At the current five-second target, Full adds about ten seconds per profile. Minimum conversation counts and slow responses can extend that time.

## Approved implementation roadmap

Each phase ends with a working version of Forge. Add a failing regression test before correcting each bug. Move code in small steps so reviewers can distinguish behavior changes from refactoring. The finding numbers refer to the review of `fd84b37`.

| Phase | Outcome | Depends on | Review findings |
| --- | --- | --- | --- |
| 1 | Reproducible failures and common test data | Reviewed revision | 1–9 |
| 2 | Safe stopping and correct zero scores | 1 | 2, 3 |
| 3 | Compatible retries and complete model identity | 1 | 1, 7 |
| 4 | Recoverable saves and safe cleanup | 3 | 4, 9 |
| 5 | Reports with an explicit fallback choice | 2–4 | 2, 6 |
| 6 | Reliable Quality and Adaptive Service scoring | 5 | 2, 5, 6, 8 |
| 7 | Shared application behavior and smaller optimizer modules | 2–6 | All |
| 8 | Cross-platform and upgrade validation | 7 | All |

Phases 2 and 3 can proceed in parallel. Keep the scoring and persistence fixes independently reviewable. Extract shared rules as they become stable, then finish consolidation in phase 7.

### Phase 1 — Reproduce the failures

**Affected code**

`optimizer/tests/test_optimizer.py`, `test_planning.py`, `test_verify_profile.py`, `test_end_to_end.py`, and the Rust tests beside the affected modules.

- Turn the six synthetic reproductions into deterministic tests with temporary run folders and a fake engine. Add cases for secondary shard changes, unrelated throughput variation and Markdown export followed by cleanup.
- Capture the expected trial sequence, selected metric, saved profile, report and launch availability. Include successful runs, interrupted runs and older records without identity.
- Record the baseline of 226 optimizer, 185 desktop and 121 terminal tests on the reviewed revision. Recheck the actual baseline before implementation.

**Done when** each finding has a test that exposes the old behavior and a clear expected result. Land each regression with its fix so shared branches stay green.

### Phase 2 — Stop unsafe work and correct the service comparison

**Affected code**

`optimizer/tools/optimize/cli.py`, `drivers.py`, `report.py`, `checks.py`.

- Make a critical host RAM error stop every later model load in the invocation. Cover Quick, Full, additional benchmark passes, placement confirmation, context probes and reverse-order retries. Preserve the original error and completed measurements. Keep ordinary GPU memory fallback available.
- Treat zero qualifying requests per second as a measured result. Distinguish it from missing data, failed requests and unstarted work. Compare zero directly without dividing by it. Keep the service metric visible even at zero.
- If no profile meets a target, withhold automatic publication. Phase 5 adds the explicit fallback choice.

**Done when** a critical RAM error on trial three causes no fourth load, including when the first two scores are close. Verify the same stop inside a retry and a context probe. In both trial orders, 1 qualifying request/s beats 0 regardless of decode speed.

### Phase 3 — Preserve measurement identity and history

**Affected code**

optimizer `state.py`, `cli.py`, `probe.py`, `src/checks.rs`, `src/benchmarks.rs`, `src/optimizer.rs`, both apps’ `app.rs`.

- Persist a versioned identity with the run and each trial. Include engine and benchmark builds, all model parts, hardware and driver, workload settings, fixtures and scoring method. Reuse the cache’s shard inventory and header checks. Keep stable identity separate from free memory, timestamps used for cache expiry and transient load.
- Before any retry writes a probe, baseline or trial, check compatibility in the optimizer. Surface the same reason in both apps and the CLI. Keep compatible targeted retries available.
- Extend [Benchmark again](https://github.com/giveen/Basalt.Forge/blob/fd84b37/src/benchmarks.rs#L10-L42) to validate saved options against the current installation. Start a separate run with measurement reuse disabled. Explain missing packs or unsupported options.
- Invalidate verification evidence if any shard changes or disappears. Keep the previous check visible as historical.

**Done when** a 0.10.0 score of 300 t/s cannot become a 0.12.0 winner after a 50 t/s retry. Missing identity, a rejected retry and a retry with no eligible targets leave the original evidence intact. A changed second shard makes verification stale. A compatible retry measures only the requested trials.

### Phase 4 — Keep profiles, reports and history consistent

**Affected code**

optimizer `cli.py`, `state.py`, `report.py`, `src/artifacts.rs`, `src/benchmarks.rs`, `src/settings.rs`.

- Stage and validate the configuration, probe, baseline, summary and HTML report before replacing the last complete set. Keep stable filenames for scripts. Record which files belong together and retain recovery copies until publication succeeds.
- Make desktop, terminal and benchmark history readers verify the same saved result before display or launch. Keep trial logs available for diagnosis after interruption. If recovery cannot prove a match, disable launch and explain why.
- Recognize Forge’s `benchmark.md` and owned recovery files during cleanup. Keep the existing checks for unrelated files and changed folder locations.

**Done when** a simulated failure at each write or replacement, including after the configuration changes, leaves either the previous complete result or the new complete result after restart. A first run with no complete result offers no launch. Export then Trash succeeds in a test folder, while an unrelated file still blocks removal.

### Phase 5 — Give users control of fallback profiles

**Affected code**

optimizer `cli.py` and `report.py`, `src/artifacts.rs`, `src/optimizer.rs`, desktop and terminal result pages and run completion handlers.

- Represent “report saved, no profile selected” separately from a failed run and a validated profile. Preserve the last saved profile without presenting it as the new winner.
- Show the original objective, why it could not produce a winner, and the fastest eligible candidate with its speed. Offer an explicit save action in both apps and an equally explicit CLI option. Never choose a fallback silently in automated runs.
- Recheck identity and validate the candidate before saving. Preserve the original outcome and the user’s choice in the summary and HTML report. If no candidate qualifies for a speed comparison, keep diagnostics only.

**Done when** accepting, declining, closing and reopening produce the same results across interfaces. Only explicit acceptance creates a new launchable profile. A changed engine or missing model blocks stale acceptance. A failed save preserves the prior profile.

### Phase 6 — Measure the selected objective

**Affected code**

optimizer `checks.py`, `drivers.py`, `report.py`, `cli.py`, `optimizer/verify_profile.py`, `src/verify.rs`, and both result pages.

- **Quality.** Share grading rules between optimization and verification. Reject numeric continuations, conflicting answers and corrections that change the answer. Preserve accepted formatting and correct explanations. Show passed, failed and unavailable counts separately. Compare common completed checks. Distinguish wrong answers from missing evidence.
- **Quick Service.** Use one stage and a proposed 3% comparison margin. Retest close contenders in reverse order if budget permits. Label single observations as unconfirmed.
- **Full Service.** Use three stages with distinct conversations on the same loaded model. Report each stage, the median qualifying rate and its variation. Respect deadlines and handle a zero median without division. Do not claim repeatability from incomplete stages.
- **Confidence.** Base confidence on the selected metric and its coverage. Version the grader and service method so incompatible results cannot mix. Keep Extended verification’s separate timing unless a test shows it must change.

**Done when** the grader rejects `37,000` for `37` but accepts a correct answer with a valid explanation. Unavailable checks never earn High quality confidence. Changing only decode spread cannot change the service verdict. Test all-zero, mixed, tied, incomplete and timed-out stages. Confirm Quick adds no routine stage and Full reports the measured time cost.

### Phase 7 — Consolidate shared behavior

**Affected code**

`src/app.rs`, `tui/src/app.rs`, shared Rust modules, `tui/build.rs`, `tui/src/main.rs`, optimizer `cli.py`, `src/builtin_optimizer.rs`.

- Extract common Rust decisions for resume, completion and recovery first. Then share verification, cancellation, history and export rules. Keep rendering, input and event scheduling in each frontend. Update terminal build references in the same change as each moved helper.
- Keep Python argument parsing and orchestration in the CLI. Separate scheduling, measurement, selection and publication with explicit inputs and outputs. Reuse existing modules where they already own a rule.
- Register every runtime module in the embedded file list and update measurement identity when scoring changes. Check both clean extraction and upgrades from older extracted folders.

**Done when** both interfaces give the same decisions on shared fixtures. Both binaries can extract and run the optimizer self-test, a synthetic optimization and verification without relying on a source checkout. Refactoring alone leaves measured scores and public CLI behavior unchanged.

### Phase 8 — Verify the overhaul

- Run `python3 -B -m unittest discover -s optimizer/tests` and `python3 -B optimizer/run_optimizer.py --selftest`. Check Basalt compatibility against supported revisions and retain the community benchmark floor of v0.10.0.
- Run formatting, locked tests, Clippy with warnings denied and locked release builds for both Rust manifests. Check Linux x86-64, Linux ARM64 and Windows CI. Exercise packaged startup, result recovery and fallback choices.
- Manually check desktop and terminal flows on Linux and Windows. On available hardware, compare Quick and Full timing and scores using the same pack, engine, GPU placement and workload. Use simulated memory failures for stop tests. Record any untested hardware or platform explicitly.
- Reopen legacy, interrupted and newly completed runs. Confirm that export, verification, retry and launch all refer to the same result. Update user documentation and record evidence for each finding.

**Ready for release review when** all nine regressions pass, the shared workflows agree, upgrade and recovery checks pass, and any missing live evidence is explicit. Publishing a version remains a separate decision.

## Local validation on January 1, 2027

The Linux x86-64 build passed 240 Python tests, 187 desktop tests and 123 terminal tests. Both locked release builds, formatting checks, Clippy with warnings denied and the optimizer self-test passed. Cargo reported a future compatibility warning for the existing proc-macro-error2 dependency. The compatibility script checked 602 profiles across 11 architectures at each of the local Basalt revisions `75f677e1c4` and `cdaca802f0`. The bundled data test checked all 441 records against the 0.10.0 floor.

| Finding | Evidence |
| --- | --- |
| 1. Retry compatibility | Synthetic 0.10.0 to 0.12.0 upgrade, missing identity, changed interpreter and targeted retry tests |
| 2. Service zero | Matched comparisons in both directions, incomplete stock trial, all-zero report and explicit acceptance |
| 3. Critical RAM | Simulated third load, reverse-order retest and context probe stop tests |
| 4. Interrupted publication | Failure at each replacement, recovery from a retained journal, HTML failure, failed candidate validation and blocked launch tests |
| 5. Grading | Numeric continuation and correction rejection, accepted explanations and shared verification tests |
| 6. Quality evidence | Partial coverage, unavailable answers, report reopening and explicit acceptance tests |
| 7. Model parts | Changed and missing second part checks |
| 8. Service consistency | Synthetic median, spread, deadline and zero tests plus the live check below |
| 9. Cleanup | Markdown allowlist test with an unrelated-file rejection and an isolated desktop export |

Both Linux applications reopened a synthetic Quality report in isolated data folders. The history entry showed a benchmark report without a config path. The result view offered a speed profile. Each extracted optimizer passed its self-test, a fake-engine Quick run and a simulated Extended check. Explicit acceptance, failed validation and upgrade rejection were exercised through the optimizer test harness.

### Live Service check

Basalt 0.12.0 (`93b9cd2c80`), Muse Glimmer 1.5 30B NVFP4, one RTX 5090, one stream, 8,192 tokens, INT8 KV, spec 16 and one profile per mode. Quick ran first. These are single observations for checking behavior and cost. They cannot establish a winning configuration.

| Mode | Qualifying requests/s by stage | Median | Spread | Service time | Total invocation |
| --- | --- | ---: | ---: | ---: | ---: |
| Quick | 4.734 | 4.734 | Unconfirmed | 5.07 s | 17.33 s |
| Full | 4.721, 4.664, 4.617 | 4.664 | 2.2% | 15.43 s | 25.07 s |

Windows and Linux ARM64 builds, native Windows interaction, real engine upgrade and live multi-profile retesting remain unverified. The RAM fault tests use simulated failures. No release was published.
