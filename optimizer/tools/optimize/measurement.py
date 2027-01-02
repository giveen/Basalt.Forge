"""Driver dispatch for measured trials and placement checks."""


def runner(a, engine_bin, bench_bin, resolved_model, probe, quality_version, service_stages,
           run_server_trial, run_bench_trial):
    def measure(cfg, uc, passes, tid="", contender=0.0):
        if uc.driver == "server":
            return run_server_trial(
                engine_bin, resolved_model, cfg, probe, uc,
                parallel=a.parallel or None, reps=passes, timeout_s=a.timeout, min_tgs=a.min_tgs,
                calibrate=True,
                priority=a.workload if tid else "",
                quality_version=quality_version, service_stages=service_stages,
            )
        return run_bench_trial(
            bench_bin, resolved_model, cfg, probe, uc, contender_tps=contender,
            reps=passes, timeout_s=a.timeout, min_tgs=a.min_tgs, trial_id=tid if a.json else "",
            repeat_close=bool(a.full and tid and uc.name == "single" and not a.exhaustive
                              and a.workload in ("auto", "conv", "struct", "prose", "coding", "throughput")),
        )
    return measure
