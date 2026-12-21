"""Optional snapshots of a Forge-owned, single-model Basalt server."""
import http.client
import math
import re
import time

from . import diagnostics


_GAUGES = {
    "request_slots", "requests_running", "requests_waiting", "requests_preempted",
    "kv_cache_used_tokens", "kv_cache_capacity_tokens", "experts", "experts_spilled",
    "ram_experts_bytes", "resident_budget_requested_bytes",
}
_PEAKS = {"requests_running_peak", "requests_waiting_peak", "kv_cache_used_tokens_peak", "decode_gap_max_ms"}
_GPU = {"gpu_expert_slots", "gpu_memory_part_bytes", "gpu_memory_used_bytes",
        "gpu_memory_used_bytes_peak", "gpu_memory_total_bytes"}
_QUEUE = "request_queue_time_seconds"
_COUNTERS = {
    _QUEUE + "_sum", _QUEUE + "_count", "preemptions_total", "preemption_seconds_total",
    "draft_tokens_total", "draft_tokens_accepted_total", "prompt_seconds_total",
    "decode_seconds_total", "engine_decode_busy_seconds_total", "generation_tokens_total",
    "prompt_tokens_total", "prefix_cache_hit_tokens_total", "engine_decode_tokens_total",
}
_GAPS = "decode_gaps_over_bar_total"
_CAUSES = {"window_gpu", "cpu_offload", "kv", "emit", "idle", "command", "other"}
_TIMINGS = {
    "cache_n", "prompt_n", "prompt_ms", "read_ms", "predicted_n", "predicted_ms",
    "decode_windows", "decode_window_tokens", "draft_n", "draft_n_accepted",
}
_REASONS = {"queue_refused_total": {"full", "timeout"}, "kv_refused_total": {"admit", "grow"}}
_LABEL = re.compile(r'(\w+)="((?:[^"\\]|\\.)*)"')
_LIMIT = 512 * 1024


def stream_timings(data):
    if not isinstance(data, dict):
        return {}
    return {k: v for k, v in data.items() if k in _TIMINGS and type(v) in (float, int) and 0 <= v < 1e15}


def parse_metrics(body):
    """Keep only numeric samples and recognized dimensions. Never log exporter text."""
    counters, gauges, peaks, cards, buckets = {}, {}, {}, {}, {}
    models = set()
    for line in body.splitlines():
        if not line.startswith("basalt_"):
            continue
        series, _, raw = line[7:].rpartition(" ")
        name, _, labels = series.partition("{")
        if (name not in _COUNTERS and name not in _GAUGES and name not in _PEAKS
                and name not in _GPU and name not in _REASONS and name not in (_GAPS, _QUEUE + "_bucket")):
            continue
        value = float(raw)
        if not math.isfinite(value) or value < 0:
            continue
        fields = dict(_LABEL.findall(labels))
        if "model_name" in fields:
            models.add(fields["model_name"])
        if name in _GAUGES:
            gauges[name] = value
        elif name in _PEAKS:
            peaks[name] = value
        elif name in _GPU:
            gpu = fields.get("gpu", "")
            if not re.fullmatch("[0-9]{1,3}", gpu):
                continue
            if name == "gpu_memory_part_bytes":
                part = fields.get("part")
                if part not in ("experts", "kv", "other"):
                    continue
                name = f"gpu_{part}_bytes"
            cards.setdefault(gpu, {})[name] = value
        elif name == _GAPS:
            cause = fields.get("cause")
            if cause in _CAUSES:
                counters[f"{name}_{cause}"] = value
        elif name in _REASONS:
            reason = fields.get("reason")
            if reason in _REASONS[name]:
                counters[f"{name}_{reason}"] = value
        elif name == _QUEUE + "_bucket":
            bound = fields.get("le", "")
            if bound == "+Inf" or re.fullmatch(r"[0-9]{1,5}(?:\.[0-9]{1,9})?", bound):
                buckets[bound] = value
        else:
            counters[name] = value
    if len(models) > 1 or not (gauges or counters or peaks or cards):
        raise ValueError("Unsupported metrics")
    return dict(gauges=gauges, server_peaks=peaks, gpu=cards, counters=counters, buckets=buckets)


def interval(before, after):
    """Do not attribute a counter reset or a newly exposed series to this batch."""
    delta = {}
    for key in ("counters", "buckets"):
        old, new = before[key], after[key]
        values = {k: new[k] - old[k] for k in new if k in old}
        if any(v < 0 for v in values.values()):
            return {"counter_reset": True}
        delta["queue_seconds_le" if key == "buckets" else key] = values
    c = delta["counters"]
    count = c.get(_QUEUE + "_count")
    if count and _QUEUE + "_sum" in c:
        delta["queue_mean_ms"] = round(c[_QUEUE + "_sum"] * 1000 / count, 3)
    return delta


class EngineMetrics:
    def __init__(self, port, deadline, request):
        self.port, self.deadline, self.request = port, deadline, request
        self.enabled = diagnostics.enabled()
        self.previous = None

    def sample(self, phase, batch):
        if not self.enabled:
            return
        start = time.monotonic()
        if self.deadline - start < 1:
            self.enabled = False
            diagnostics.event("metrics_unavailable", reason="deadline", phase=phase, batch=batch)
            return
        try:
            with self.request(self.port, "/metrics?format=prometheus", start + 0.5) as response:
                body = response.read(_LIMIT + 1)
                if len(body) > _LIMIT:
                    raise ValueError("Oversize metrics")
            current = parse_metrics(body.decode("utf-8"))
        except (OSError, http.client.HTTPException, RuntimeError, ValueError) as exc:
            self.enabled = False
            diagnostics.event("metrics_unavailable", reason=type(exc).__name__, phase=phase, batch=batch)
            return
        change = interval(self.previous, current) if self.previous else None
        self.previous = current
        diagnostics.event("engine_metrics", phase=phase, batch=batch, gauges=current["gauges"],
                          server_totals=current["counters"],
                          server_peaks=current["server_peaks"], gpu=current["gpu"], delta=change,
                          scrape_ms=round((time.monotonic() - start) * 1000, 2))
        if not change or change.get("counter_reset"):
            return {}
        counters = change["counters"]
        summary = {}
        if "queue_mean_ms" in change:
            summary.update(queue_mean_ms=change["queue_mean_ms"], queue_samples=int(counters[_QUEUE + "_count"]))
        if "preemptions_total" in counters:
            summary["preemptions"] = int(counters["preemptions_total"])
        if "preemption_seconds_total" in counters:
            summary["preempted_s"] = round(counters["preemption_seconds_total"], 3)
        return summary
