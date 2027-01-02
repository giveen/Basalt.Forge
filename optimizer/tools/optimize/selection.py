"""Matched comparisons after placement and fit checks."""
from .report import selected_metric


def _completed(row, workload):
    if row.get("status") != "OK":
        return False
    if workload in ("service", "followup"):
        service = row.get("service") or {}
        if workload == "service" and service.get("goodput_rps") is None:
            return False
        return service.get("failed") == 0 and service.get("unstarted") == 0
    return True


def _stock_gap(stock, candidate, uc, workload):
    """Positive means the challenger improves the actual workload objective."""
    if any(stock.get(k) != candidate.get(k) for k in ("context", "fixtures", "streams_total", "prompt_target")):
        return None
    pair = [stock, candidate]
    a, b = [selected_metric(row, uc.objective, workload, pair) for row in pair]
    key = a.get("metric_key")
    required = {"chat": "ttft_ms", "followup": "followup_ms", "prefill": "pp_tps",
                "service": "service_goodput_rps"}
    if not key or key != required.get(workload, key) or key != b.get("metric_key"):
        return None
    if a.get("metric_depth") != b.get("metric_depth"):
        return None
    left, right = a["metric_value"], b["metric_value"]
    if key == "service_goodput_rps" and min(left, right) == 0:
        return (100 if right > left else -100 if left > right else 0), 0
    if left <= 0 or right <= 0:
        return None
    def spread(row):
        if key == "pp_tps":
            return (row.get("prefill_spread_pct") or {}).get(str(a.get("metric_depth")), 0)
        if key == "ttft_ms":
            return row.get("ttft_spread_pct", 0)
        if key == "followup_ms":
            return row["service"].get("followup_spread_pct") or 0
        if key == "service_goodput_rps":
            return row["service"].get("goodput_spread_pct") or 0
        return row.get("spread_pct") or 0
    margin = max(3.0, *(spread(r) for r in pair))
    sign = -1 if key in ("ttft_ms", "followup_ms") else 1
    return sign * (right / left - 1) * 100, margin


def _stock_decision(stock, candidate, uc, workload, repeat):
    if not _completed(stock, workload):
        return candidate, "Basalt defaults did not complete the workload."
    if not _completed(candidate, workload):
        return stock, "The tuned profile did not complete the workload."
    gap = _stock_gap(stock, candidate, uc, workload)
    if gap is None or workload in ("memory", "quality"):
        return candidate, ""
    gain, margin = gap
    if workload == "service" and margin == 0:
        return (candidate if gain > 0 else stock), "Compared qualifying requests/s directly against zero."
    noisy = any(r.get("anomalies") for r in (stock, candidate))
    if abs(gain) <= margin or noisy:
        # Reverse load order. Do not promote a single lucky repeat.
        pair = repeat(candidate, stock)
        if pair:
            second, base = pair
            if not _completed(base, workload):
                if _completed(second, workload):
                    return second, "Basalt defaults failed the retest. Only the tuned profile completed it."
                return None, "Neither profile completed the retest."
            if not _completed(second, workload):
                return base, "Only Basalt defaults completed the retest."
            check = _stock_gap(base, second, uc, workload)
            if workload == "service" and check and check[1] == 0:
                return (second if check[0] > 0 else base), "Compared qualifying requests/s on the retest."
            if check and not any(r.get("anomalies") for r in pair):
                if check[0] > check[1] and gain > 0:
                    return second, "A reverse-order retest confirmed the tuned profile."
                return base, "Kept Basalt defaults after a close or noisy reverse-order comparison."
        if stock.get("anomalies") and not candidate.get("anomalies"):
            return candidate, "Basalt defaults were unstable. The comparison is inconclusive."
        return stock, "Kept Basalt defaults because the gain could not be confirmed."
    if gain < 0:
        return stock, "Basalt defaults won the matched workload comparison."
    return candidate, f"Tuned profile improved the workload score by {gain:.1f}% over Basalt defaults."
