"""Opt-in saved-profile checks. Keep generated content local to each conversation."""
import http.client
import json
import re
import statistics
import time
from concurrent.futures import ThreadPoolExecutor
from contextvars import copy_context

from . import diagnostics
from .drivers import _response, _spread_pct, stream_chat


_REQUEST_ERRORS = (OSError, http.client.HTTPException, RuntimeError, ValueError)
_CHECK_ERRORS = _REQUEST_ERRORS + (KeyError, IndexError, TypeError, AttributeError)
_TOPICS = ("garden", "museum", "bookshop", "bakery", "library", "park", "market", "cafe")


def _conversation(port, model, level, number, deadline):
    session = f"forge-service-{level}-{number}"
    topic = _TOPICS[number % len(_TOPICS)]
    messages = []
    for turn, prompt in enumerate((
        f"Project {level}-{number}. Suggest three creative names for a small {topic}. Explain each name briefly.",
        "Pick the second name from your answer. Write a two-sentence invitation that uses it.",
    )):
        if time.monotonic() >= deadline:
            return
        messages.append({"role": "user", "content": prompt})
        text = []
        try:
            sample = stream_chat(port, model, messages, 64, session, deadline, output=text)
            answer = "".join(text).strip()
            if not answer:
                raise ValueError("Missing visible answer")
        except _REQUEST_ERRORS as exc:
            yield dict(ok=False, turn=turn, error_type=type(exc).__name__)
            return
        yield dict(ok=True, turn=turn, cached=sample.get("cached_tokens"), prompt=sample.get("prompt_tokens"),
                   **{k: sample[k] for k in ("tokens", "ttft_s", "wall_s", "tps")})
        messages.append({"role": "assistant", "content": answer})


def service_summary(level, samples, elapsed, ttft, latency, planned):
    ok = [s for s in samples if s["ok"]]
    meets = sum(s["ttft_s"] <= ttft and s["wall_s"] <= latency for s in ok)
    followups = [s for s in ok if s["turn"]]
    durations = [s["wall_s"] for s in followups]
    median = statistics.median(durations) if durations else 0
    cached = [s for s in followups if s.get("prompt") and s.get("cached") is not None]
    return dict(concurrency=level, attempted=len(samples), successful=len(ok), failed=len(samples)-len(ok),
                unstarted=planned-len(samples), followups=sum(s["turn"] for s in ok), elapsed_s=round(elapsed, 3),
                failure_pct=round(100 * (1-len(ok)/len(samples)), 2) if samples else None,
                missed_ttft=sum(s["ttft_s"] > ttft for s in ok),
                missed_latency=sum(s["wall_s"] > latency for s in ok),
                ttft_target_s=ttft, latency_target_s=latency, within_targets=meets,
                goodput_rps=round(meets / elapsed, 3),
                followup_ms=round(1000 * median, 1) if followups else None,
                followup_spread_pct=_spread_pct(durations, median),
                followup_cache_pct=round(100 * sum(s["cached"] for s in cached) /
                                         sum(s["prompt"] for s in cached), 1) if cached else None,
                aggregate_tps=round(sum(s["tokens"] for s in ok) / elapsed, 2),
                worst_tps=round(min((s["tps"] for s in ok), default=0), 2),
                median_ttft_ms=round(1000 * statistics.median(s["ttft_s"] for s in ok), 1) if ok else None,
                median_latency_ms=round(1000 * statistics.median(s["wall_s"] for s in ok), 1) if ok else None)


def sustained(port, model, slots, args, metrics, *, trial_deadline=None):
    """Closed-loop clients start at offsets and continue independently between turns."""
    results = []
    levels = [slots] if trial_deadline is not None else sorted({1, min(2, slots), min(4, slots)})
    for level in levels:
        minimum = max(args.conversations, level * 2)
        start = time.monotonic()
        deadline = trial_deadline if trial_deadline is not None else start + args.stage_timeout

        def client(index):
            samples = []
            time.sleep(min(index * .05, max(0, deadline - time.monotonic())))
            planned = len(range(index, minimum, level))
            for i, n in enumerate(range(index, 1000, level)):
                now = time.monotonic()
                if now >= deadline or (i >= planned and now >= start + args.duration):
                    break
                planned = max(planned, i + 1)
                samples.extend(_conversation(port, model, level, n + getattr(args, "stage", 0)*1000, deadline))
                if not samples or not samples[-1]["ok"]:
                    break
            return samples, planned

        with ThreadPoolExecutor(max_workers=level) as pool:
            workers = [pool.submit(copy_context().run, client, i) for i in range(level)]
            completed = [worker.result() for worker in workers]
            samples = [s for rows, _ in completed for s in rows]
            conversations = sum(n for _, n in completed)
        elapsed = max(.001, time.monotonic() - start)
        report = service_summary(level, samples, elapsed, args.ttft_target, args.latency_target, conversations * 2)
        report["duration_target_s"] = args.duration
        results.append(report)
        diagnostics.event("service", **report, samples=samples)
        metrics.sample("service", level)
        if time.monotonic() >= deadline or not report["successful"]:
            break
    return results


def measure_service(port, model, slots, options, metrics, deadline, count):
    stages = []
    for index in range(count):
        if time.monotonic() >= deadline:
            raise TimeoutError("Service stage deadline exceeded")
        options.stage = index
        stages.append(sustained(port, model, slots, options, metrics, trial_deadline=deadline)[0])
    rates = [s["goodput_rps"] for s in stages]
    median = statistics.median(rates)
    result = dict(next(s for s in stages if s["goodput_rps"] == median))
    for key in ("attempted", "successful", "failed", "unstarted", "within_targets",
                "missed_ttft", "missed_latency", "elapsed_s", "followups"):
        result[key] = sum(s.get(key, 0) for s in stages)
    result["failure_pct"] = round(100 * result["failed"] / result["attempted"], 2) if result["attempted"] else None
    result.update(stages=stages, goodput_spread_pct=_spread_pct(rates, median) if count > 1 and median else None)
    return result


def _post(port, path, payload, deadline):
    with _response(port, path, deadline, payload) as response:
        return json.loads(response.read())


def _retrieval(port, model, context, deadline):
    target = min(8192, context - 256)
    if target < 1024:
        raise ValueError("Insufficient context")
    count = max(1, target // 14)
    for _ in range(5):
        lines = [f"Inventory record {i}: item {i*17+3} is in the north warehouse." for i in range(count)]
        lines.insert(count // 2, "The verification code for the cobalt crate is 734195.")
        prompt = "\n".join(lines) + "\nReturn only the six-digit verification code for the cobalt crate."
        body = dict(model=model, reasoning_effort="none", messages=[dict(role="user", content=prompt)])
        rendered = _post(port, "/apply-template", body, deadline)["prompt"]
        tokens = _post(port, "/tokenize", {"content": rendered}, deadline)["tokens"]
        if not isinstance(tokens, list) or not tokens:
            raise ValueError("Invalid tokenizer result")
        size = len(tokens)
        if target * .95 <= size <= target + 64:
            return prompt
        count = min(target, max(1, round(count * target / max(1, size))))
    raise ValueError("Unable to size retrieval prompt")


_EXPECTED = {"Retrieval": "734195", "Image colors": "red blue", "Arithmetic": "37",
             "Ordering": "mira", "Code reading": "30", "Conversation update": "lime 27",
             "Sampled calculation": "121"}


def _plain_answer(content):
    text = content.strip().lower()
    fenced = re.fullmatch(r"```(?:\w+)?\s*\n(.*?)\n?```", text, re.S)
    if fenced:
        text = fenced[1].strip()
    # Accept presentation markup without extracting numbers from explanations.
    for marker in ("**", "__", "`", "*", "_"):
        text = text.removesuffix(".").strip()
        if text.startswith(marker) and text.endswith(marker):
            text = text[len(marker):-len(marker)].strip()
    return text.removesuffix(".")


def _evaluate(name, message, *, strict=False):
    if name == "Tool arguments":
        calls = message["tool_calls"]
        if len(calls) != 1 or calls[0]["function"]["name"] != "lookup_bin":
            return False
        data = json.loads(calls[0]["function"]["arguments"])
    elif name == "Structured output":
        data = json.loads(message["content"])
    else:
        answer = message["content"]
        return (answer.strip().lower() if strict else _plain_answer(answer)) == _EXPECTED[name]
    return data == {"bin": 42, "zone": "east"} and type(data["bin"]) is int


def _leading_expected(name, content):
    """A correct answer followed by an explanation or formatting."""
    expected = _EXPECTED.get(name)
    if not expected or not isinstance(content, str):
        return False
    text = content.strip()
    if text.startswith("```"):
        text = text.partition("\n")[2].lstrip()
    for marker in ("**", "__", "`", "“", '"'):
        while text.startswith(marker):
            text = text[len(marker):].lstrip()
    lower = text.lower()
    if expected.isdigit():
        match = re.match(r"\s*([+-]?\d+(?:\.\d+)?)(?![0-9.])", lower)
        if not match:
            return False
        if not re.fullmatch(r"\+?0*" + expected + r"(?:\.0+)?", match.group(1)):
            return False
        rest = lower[match.end():]
        if re.match(r"(?:[,._]\s*\d|[a-z]|\s*[%/+\-×^=]|\s+\d|\s*\*\s*\d)", rest):
            return False
    else:
        if not lower.startswith(expected):
            return False
        rest = lower[len(expected):]
        if rest and (rest[0].isalnum() or rest[0] == "_"):
            return False
    if re.search(r"\b(?:or|actually|instead|incorrect|correction|wrong|rather|sorry|not|i meant)\b", rest):
        return False
    if expected.isdigit() and any(n != expected for n in re.findall(r"(?:answer is|=)\s*([+-]?\d+)", rest)):
        return False
    return bool(re.search(r"[a-z0-9]", rest))


def quality_checks(port, model, context, image, *, trial_deadline=None, strict=False):
    schema = dict(type="object", properties={"bin": {"type": "integer"}, "zone": {"type": "string"}},
                  required=["bin", "zone"], additionalProperties=False)
    cases = [
        ("Structured output", "Return JSON for bin number 42 in zone east. Use lowercase east.",
         dict(response_format=dict(type="json_schema", json_schema=dict(name="location", strict=True, schema=schema)))),
        ("Tool arguments", "Call lookup_bin for bin number 42 in zone east. Use lowercase east.",
         dict(tools=[dict(type="function", function=dict(name="lookup_bin", parameters=schema))],
              tool_choice="required")),
        ("Retrieval", None, {}),
        ("Arithmetic", "There are 6 crates with 8 jars each. Eleven jars break. "
         "How many intact jars remain? Return only the number.", {}),
        ("Ordering", "Luca arrived after Mira. Jules arrived after Luca. Who arrived first? "
         "Return only the name.", {}),
        ("Code reading", "What does this Python expression evaluate to? Return only the integer. "
         "sum(x*x for x in range(5))", {}),
        ("Conversation update", [dict(role="user", content="Record label lime and count 18."),
                                 dict(role="assistant", content="Recorded lime and 18."),
                                 dict(role="user", content="Add nine. Return only the original label, a space "
                                      "and the updated count.")], {}),
        ("Sampled calculation", "What is eleven squared? Return only the digits.", {"seed": 42}),
    ]
    if image:
        cases.append(("Image colors", [image[0], dict(type="text", text=(
            "Give the left color then the right color. Reply with only two color names separated by a space."))], {}))
    checks = []
    for name, prompt, options in cases:
        deadline = min(time.monotonic() + 120, trial_deadline or float("inf"))
        if time.monotonic() >= deadline:
            raise TimeoutError("Trial deadline exceeded during quality checks")
        result = dict(name=name, status="unavailable")
        try:
            if prompt is None:
                prompt = _retrieval(port, model, context, deadline)
            messages = prompt if name == "Conversation update" else [dict(role="user", content=prompt)]
            body = dict(model=model, messages=messages, temperature=.6 if "seed" in options else 0,
                        reasoning_effort="none", max_tokens=96, stream=False, **options)
            doc = _post(port, "/v1/chat/completions", body, deadline)
            if doc.get("error"):
                raise RuntimeError("Server error")
            choice = doc["choices"][0]
            prompt_tokens = doc["usage"]["prompt_tokens"]
            if type(prompt_tokens) is not int or prompt_tokens < 1:
                raise ValueError("Invalid prompt token count")
            if name == "Retrieval" and prompt_tokens < min(8192, context - 256) * .9:
                raise ValueError("Retrieval input too short")
            result["prompt_tokens"] = prompt_tokens
            result["status"] = "failed"
            message = choice["message"]
            content = message.get("content") if isinstance(message, dict) else None
            if isinstance(content, str) and content:
                result["reply"] = content[:2000]
            finish = "tool_calls" if name == "Tool arguments" else "stop"
            if choice["finish_reason"] == finish and _evaluate(name, message, strict=strict):
                result["status"] = "passed"
            elif strict and name in _EXPECTED:
                result["reason"] = "Did not match the original run’s exact answer"
            elif name in _EXPECTED and _leading_expected(name, content):
                result["status"] = "passed"
                result["extra_text"] = True
                result["reason"] = ("Right answer with extra text"
                                    if choice["finish_reason"] != "length"
                                    else "Right answer with extra text; cut off at the token limit")
            elif choice["finish_reason"] == "length":
                result["reason"] = "Cut off at the token limit"
            elif choice["finish_reason"] != finish:
                result["reason"] = "Unexpected response format"
            else:
                expected = _EXPECTED.get(name)
                if expected and expected.isdigit() and not re.fullmatch(
                        r"[+-]?\d+(?:\.\d+)?", _plain_answer(content)):
                    result["reason"] = "Expected only a number"
                else:
                    result["reason"] = "Wrong value"
        except _CHECK_ERRORS as exc:
            if result["status"] == "failed":
                result["reason"] = "Invalid response format"
            result["error_type"] = type(exc).__name__
        checks.append(result)
        diagnostics.event("quality", **result)
    return checks
