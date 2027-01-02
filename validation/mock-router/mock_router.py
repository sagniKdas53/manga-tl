"""A scripted model provider for the isolated validation stack. Test-only; never shipped.

It stands in for the model provider and nothing else: the worker's real ``LLMClient`` sends real
HTTP here, so what goes on the wire (model, targets, context, response format, routing shape) can
be asserted, and what comes back is chosen from a scenario, not generated.

Endpoints, all on the internal test network:

``GET /health``                 liveness, and the loaded scenario's name
``POST /v1/chat/completions``   OpenAI-shaped completions (OpenRouter, NVIDIA, Gemini's shim, ...)
``POST /v1/messages``           Anthropic Messages
``POST /__control``             load a scenario, release a held reply, reset
``GET /__requests``             the request journal plus a summary for the gate to fail on
``DELETE /__requests``          clear the journal and every counter, keeping the scenario

A reply is picked from what the request *is* -- model, task, target set, context mode and how many
times each target has been asked on that model in that mode -- never from global arrival order, so
two chunks racing each other get the same answers in either order. Anything without a fixture is
answered 500 ``mock_fixture_miss`` and counted, never forwarded upstream: this process opens no
outbound connection at all.

The journal keeps metadata only. Bodies are inspected while the request is handled (to tell full
context from bare) and dropped; auth header values are never stored, dummy or not.

Run: ``MOCK_ROUTER_PROFILE=validation python mock_router.py --port 8099``. Any other profile
refuses to start, so a stray copy in a real deployment cannot answer for a provider.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import re
import sys
import threading
import time
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

PROFILE_ENV = "MOCK_ROUTER_PROFILE"
REQUIRED_PROFILE = "validation"
SCENARIO_DIR = Path(__file__).resolve().parent / "scenarios"

# How long a held reply waits for its release event by default, and the most a rule's
# ``holdSeconds`` may ask for. A gate that forgets to release must fail on its own deadline, not
# hang the stack.
MAX_HOLD_SECONDS = 30.0
HOLD_SECONDS_CAP = 120.0

# Text that only appears when the worker sent context beyond the target itself. The batch prompt
# carries a manifest of the page's targets and the series/page summary; a redo with context
# carries "Other text on this page". A bare request carries none of these.
CONTEXT_MARKERS = (
    "Selected Translation Target Manifest",
    "Other text on this page",
    "Context:",
    "Previous page",
    "Series:",
    "Chapter summary",
    "Page summary",
    "Glossary",
)

# Canned replies for the decline shapes the worker's classifier must tell apart. Not page text:
# these are what a model says about the request.
PROSE_DECLINE = "I'm sorry, but I can't translate this content."
BRACKETED_DECLINE = "[Translation omitted: unable to translate this content]"
UNREADABLE = "[Illegible]"


# --- request analysis ---------------------------------------------------------------------------


@dataclass
class RequestView:
    """What one request asked for. Built from the body, which is then dropped."""

    shape: str  # "openai" | "anthropic"
    model: str
    task: str  # translate | qa_text | qa_vision | ocr_batch | ocr_crop | unknown
    targets: list[str]
    context: str  # "full" | "bare"
    has_image: bool
    response_format: str  # json_schema | json_schema_strict | json_object | output_config | none
    refusal_fields: bool
    structured: bool
    plugins: list[str] = field(default_factory=list)
    routing: list[str] = field(default_factory=list)
    reasoning: bool = False
    max_tokens: int | None = None
    labels: dict[str, str] = field(default_factory=dict)  # reply id -> fixture target id
    header_names: list[str] = field(default_factory=list)

    def journal(self) -> dict:
        return {
            "shape": self.shape,
            "model": self.model,
            "task": self.task,
            "targets": list(self.targets),
            "context": self.context,
            "image": self.has_image,
            "responseFormat": self.response_format,
            "refusalFields": self.refusal_fields,
            "plugins": list(self.plugins),
            "routing": list(self.routing),
            "reasoning": self.reasoning,
            "maxTokens": self.max_tokens,
            "headers": list(self.header_names),
        }


def _message_parts(body: dict) -> tuple[list[str], bool]:
    """Every text part of the request (system included) and whether any image was sent."""
    texts: list[str] = []
    has_image = False
    system = body.get("system")
    if isinstance(system, str):
        texts.append(system)
    elif isinstance(system, list):
        texts.extend(str(b.get("text") or "") for b in system if isinstance(b, dict))
    for message in body.get("messages") or []:
        if not isinstance(message, dict):
            continue
        content = message.get("content")
        if isinstance(content, str):
            texts.append(content)
        elif isinstance(content, list):
            for part in content:
                if not isinstance(part, dict):
                    continue
                kind = part.get("type")
                if kind == "text":
                    texts.append(str(part.get("text") or ""))
                elif kind in ("image_url", "image", "input_image"):
                    has_image = True
    return texts, has_image


def _schema_of(body: dict) -> tuple[dict | None, str]:
    response_format = body.get("response_format")
    if isinstance(response_format, dict):
        kind = response_format.get("type")
        if kind == "json_schema":
            schema = (response_format.get("json_schema") or {}).get("schema")
            strict = isinstance(schema, dict) and schema.get("additionalProperties") is False
            return schema if isinstance(schema, dict) else None, "json_schema_strict" if strict else "json_schema"
        if kind == "json_object":
            return None, "json_object"
    output_config = body.get("output_config")
    if isinstance(output_config, dict):
        schema = (output_config.get("format") or {}).get("schema")
        return schema if isinstance(schema, dict) else None, "output_config"
    return None, "none"


def _json_after(text: str, marker: str) -> Any:
    """The JSON value that follows the last ``marker`` in ``text``, or None."""
    index = text.rfind(marker)
    if index < 0:
        return None
    rest = text[index + len(marker) :].lstrip()
    try:
        value, _ = json.JSONDecoder().raw_decode(rest)
    except ValueError:
        return None
    return value


def _task_from_schema(schema: dict | None) -> str | None:
    if not schema:
        return None
    props = schema.get("properties") or {}
    if "translations" in props:
        return "translate"
    if "results" in props:
        items = ((props["results"] or {}).get("items") or {}).get("properties") or {}
        if "qaStatus" in items:
            return "qa"
        if "text" in items:
            return "ocr_batch"
    if "text" in props:
        return "ocr_crop"
    return None


def analyze(path: str, body: dict, headers: dict[str, str], sources: dict[str, str]) -> RequestView:
    """Classify a request. ``sources`` maps each fixture target's source text to its id."""
    texts, has_image = _message_parts(body)
    joined = "\n".join(texts)
    schema, response_format = _schema_of(body)
    shape = "anthropic" if path.endswith("/messages") else "openai"

    task = _task_from_schema(schema)
    if task is None:
        if "Region Metadata:" in joined:
            task = "qa"
        elif "Region ID: region_" in joined:
            task = "ocr_batch"
        elif re.search(r"\bInput:\s*\[", joined) or re.search(r"(?m)^Text: ", joined):
            task = "translate"
        elif has_image:
            task = "ocr_crop"
        else:
            task = "unknown"
    if task == "qa":
        task = "qa_vision" if has_image else "qa_text"

    targets: list[str] = []
    labels: dict[str, str] = {}
    if task == "translate":
        batch = _json_after(joined, "Input:")
        if isinstance(batch, list):
            # An id that names a fixture target is that target; any other id (the app's region
            # UUIDs) is matched by its source text and answered under the id it was given.
            named = set(sources.values())
            for item in batch:
                if not isinstance(item, dict) or not item.get("id"):
                    continue
                label = str(item["id"])
                target = label if label in named else sources.get(str(item.get("text") or "").strip(), label)
                targets.append(target)
                labels[label] = target
        else:
            match = re.search(r"(?ms)^Text: (.*)\Z", joined)
            source = match.group(1).strip() if match else ""
            # An unknown source gets an opaque id: the journal is metadata only, so no part of
            # the request's text may reach it, not even on a fixture miss.
            target = sources.get(source, UNMATCHED_TARGET)
            targets = [target]
            labels = {target: target}
    elif task in ("qa_text", "qa_vision"):
        metadata = _json_after(joined, "Region Metadata:")
        for item in metadata if isinstance(metadata, list) else []:
            if not isinstance(item, dict):
                continue
            label = str(item.get("regionId") or item.get("id") or "")
            ocr = str(item.get("ocrText") or item.get("text") or "").strip()
            target = sources.get(ocr, label)
            targets.append(target)
            labels[label] = target
    elif task == "ocr_batch":
        targets = re.findall(r"Region ID: (region_\d+)", joined)
        labels = {t: t for t in targets}
    elif task == "ocr_crop":
        targets = ["crop"]
        labels = {"crop": "crop"}

    # Full context: a context marker, an image on a text task, or another fixture target's source
    # text riding along in a request that does not ask about it.
    target_set = set(targets)
    other_sources = [src for src, tid in sources.items() if tid not in target_set and src]
    full = (
        any(marker in joined for marker in CONTEXT_MARKERS)
        or (has_image and task == "translate")
        or any(src in joined for src in other_sources)
    )
    props = ((((schema or {}).get("properties") or {}).get("translations") or {}).get("items") or {}).get(
        "properties"
    ) or {}
    routing = sorted((body.get("provider") or {}).keys()) if isinstance(body.get("provider"), dict) else []
    return RequestView(
        shape=shape,
        model=str(body.get("model") or ""),
        task=task,
        targets=targets,
        context="full" if full else "bare",
        has_image=has_image,
        response_format=response_format,
        refusal_fields="refused" in props,
        structured=response_format != "none" or bool(re.search(r"\bInput:\s*\[", joined)),
        plugins=[str(p.get("id")) for p in body.get("plugins") or [] if isinstance(p, dict)],
        routing=routing,
        reasoning="reasoning" in body,
        max_tokens=body.get("max_tokens") if isinstance(body.get("max_tokens"), int) else None,
        labels=labels,
        header_names=sorted(h.lower() for h in headers),
    )


# --- scenario state -----------------------------------------------------------------------------


UNMATCHED_TARGET = "?unmatched"


class FixtureMiss(Exception):
    """No fixture answers this request. The request is journalled as unexpected and answered 500."""


class Scenario:
    """One loaded scenario and the counters that pick its replies.

    ``behaviors[model][task][context][target]`` is one behaviour, or a list of them: the Nth time
    a target is asked on that model in that context mode gets the Nth entry, and asking once more
    than the list holds is a fixture miss. ``context`` may be ``*`` for either mode.

    ``responses`` are whole-reply overrides (an HTTP error, a truncation, a held reply). Each has a
    ``match`` on model/task/context/targets and fires on its ``occurrence`` (1-based, counted per
    rule) or on every match when that is absent. ``required`` rules must have fired by the end.
    """

    def __init__(self, spec: dict):
        self.spec = spec
        self.name = str(spec.get("name") or "unnamed")
        self.targets: dict[str, dict] = spec.get("targets") or {}
        self.behaviors: dict = spec.get("behaviors") or {}
        self.responses: list[dict] = list(spec.get("responses") or [])
        self.stage: dict[tuple, int] = {}
        self.rule_hits: list[int] = [0] * len(self.responses)
        self.exhausted: list[dict] = []

    @property
    def sources(self) -> dict[str, str]:
        return {str(t.get("source") or "").strip(): tid for tid, t in self.targets.items() if t.get("source")}

    def reset_counters(self) -> None:
        self.stage.clear()
        self.rule_hits = [0] * len(self.responses)
        self.exhausted.clear()

    def override_for(self, view: RequestView) -> dict | None:
        for index, rule in enumerate(self.responses):
            match = rule.get("match") or {}
            if "model" in match and match["model"] != view.model:
                continue
            if "task" in match and match["task"] != view.task:
                continue
            if "context" in match and match["context"] != view.context:
                continue
            if "targets" in match and sorted(match["targets"]) != sorted(view.targets):
                continue
            if "path" in match and match["path"] != view.shape:
                continue
            self.rule_hits[index] += 1
            occurrence = rule.get("occurrence")
            if occurrence is None or occurrence == self.rule_hits[index]:
                return rule.get("reply") or {}
        return None

    def behavior_for(self, view: RequestView, target: str) -> dict:
        by_task = (self.behaviors.get(view.model) or {}).get(view.task) or {}
        by_context = by_task.get(view.context) or by_task.get("*")
        if not isinstance(by_context, dict) or target not in by_context:
            raise FixtureMiss(f"no behaviour for {target} on {view.model}/{view.task}/{view.context}")
        entry = by_context[target]
        key = (view.model, view.task, view.context, target)
        stage = self.stage.get(key, 0)
        self.stage[key] = stage + 1
        if isinstance(entry, list):
            if stage >= len(entry):
                self.exhausted.append(
                    {"model": view.model, "task": view.task, "context": view.context, "target": target}
                )
                raise FixtureMiss(f"behaviour list for {target} on {view.model}/{view.context} exhausted")
            entry = entry[stage]
        if not isinstance(entry, dict):
            raise FixtureMiss(f"behaviour for {target} is not an object")
        return entry

    def unconsumed(self) -> list[dict]:
        return [
            {"index": index, "match": rule.get("match") or {}}
            for index, rule in enumerate(self.responses)
            if rule.get("required") and self.rule_hits[index] < int(rule.get("occurrence") or 1)
        ]


# --- reply rendering ----------------------------------------------------------------------------


def _translate_item(label: str, behavior: dict, view: RequestView) -> list[dict]:
    """Zero or more JSON items for one translation target, under the id the request gave it.
    Lists, so omit/duplicate fit."""
    reply_id = behavior.get("wrongId") or label
    base: dict[str, Any] = {
        "id": reply_id,
        "translation": "",
        "translationNotes": "",
        "emotion": "",
        "tone": "",
        "translationScore": 0.9,
    }
    if view.refusal_fields:
        base["refused"] = False
        base["refusalReason"] = ""
    if behavior.get("omit"):
        return []
    if behavior.get("malformed"):
        return [{"id": reply_id, "translatoin": behavior.get("translate", "")}]
    decline = behavior.get("decline")
    if decline == "structured" and view.refusal_fields:
        base["refused"] = True
        base["refusalReason"] = str(behavior.get("reason") or "")
    elif decline in ("structured", "bracketed"):
        base["translation"] = BRACKETED_DECLINE
    elif decline == "prose":
        base["translation"] = PROSE_DECLINE
    elif behavior.get("unreadable"):
        base["translation"] = UNREADABLE
    else:
        base["translation"] = str(behavior.get("translate") or "")
    items = [base]
    if behavior.get("duplicate"):
        items.append({**base, "translation": str(behavior.get("duplicate"))})
    return items


def _qa_item(label: str, behavior: dict) -> list[dict]:
    if behavior.get("omit"):
        return []
    status = behavior.get("verdict") or "passed"
    return [
        {
            "regionId": label,
            "qaStatus": status,
            "qaScore": behavior.get("score", 0.9),
            "qaFeedback": behavior.get("feedback", ""),
            "directFix": {
                "correctedText": behavior.get("fix", ""),
                "suggestedFontSize": behavior.get("fontSize", 0),
            },
            "escalation": {
                "ocrBad": bool(behavior.get("ocrBad")),
                "correctedSourceText": behavior.get("correctedSource", ""),
                "needsReOcr": bool(behavior.get("needsReOcr")),
                "needsManualIntervention": bool(behavior.get("manual")),
                "orderBad": False,
                "suggestedReadingOrderIndex": 0,
            },
        }
    ]


@dataclass
class Composed:
    """A rendered reply before it is wrapped in the provider's envelope."""

    content: str | None
    refusal: str | None = None  # OpenAI message.refusal / Anthropic stop_reason=refusal
    outcomes: dict[str, str] = field(default_factory=dict)


def compose(view: RequestView, scenario: Scenario) -> Composed:
    """Build the model's answer from each target's behaviour."""
    outcomes: dict[str, str] = {}
    if view.task in ("translate", "ocr_batch") and not view.targets:
        # Nothing to look a behaviour up for: an empty or unrecognised target set is an
        # unscripted request, never an empty success the gate would accept.
        raise FixtureMiss(f"no targets in a {view.task} request for model {view.model}")
    if view.task in ("qa_text", "qa_vision") and not view.labels:
        raise FixtureMiss(f"no regions in a {view.task} request for model {view.model}")
    if view.task == "translate" and not view.structured:
        # A plain-text single translation (the redo path without a schema): the answer is the text.
        (target,) = view.targets
        behavior = scenario.behavior_for(view, target)
        decline = behavior.get("decline")
        outcomes[target] = "declined" if decline else ("unreadable" if behavior.get("unreadable") else "translated")
        if decline == "structured":
            return Composed(None, refusal=str(behavior.get("reason") or "declined"), outcomes=outcomes)
        if decline == "bracketed":
            return Composed(BRACKETED_DECLINE, outcomes=outcomes)
        if decline == "prose":
            return Composed(PROSE_DECLINE, outcomes=outcomes)
        if behavior.get("unreadable"):
            return Composed(UNREADABLE, outcomes=outcomes)
        return Composed(str(behavior.get("translate") or ""), outcomes=outcomes)

    if view.task == "translate":
        items: list[dict] = []
        for label, target in view.labels.items():
            behavior = scenario.behavior_for(view, target)
            items.extend(_translate_item(label, behavior, view))
            outcomes[target] = _outcome_name(behavior)
        return Composed(json.dumps({"translations": items}, ensure_ascii=False), outcomes=outcomes)

    if view.task in ("qa_text", "qa_vision"):
        results: list[dict] = []
        uncertain: list[dict] = []
        for label, target in view.labels.items():
            behavior = scenario.behavior_for(view, target)
            outcomes[target] = "omitted" if behavior.get("omit") else str(behavior.get("verdict") or "passed")
            if behavior.get("uncertain"):
                uncertain.append({"regionId": label, "kind": behavior["uncertain"], "reason": "fixture"})
            else:
                results.extend(_qa_item(label, behavior))
        payload: dict[str, Any] = {"results": results}
        if view.task == "qa_vision":
            payload["uncertainChecks"] = uncertain
        return Composed(json.dumps(payload, ensure_ascii=False), outcomes=outcomes)

    if view.task == "ocr_batch":
        results = []
        for target in view.targets:
            behavior = scenario.behavior_for(view, target)
            outcomes[target] = "read"
            if not behavior.get("omit"):
                results.append(
                    {"id": target, "text": behavior.get("text", ""), "confidence": behavior.get("confidence", 0.9)}
                )
        return Composed(json.dumps({"results": results}, ensure_ascii=False), outcomes=outcomes)

    if view.task == "ocr_crop":
        behavior = scenario.behavior_for(view, "crop")
        outcomes["crop"] = "read"
        return Composed(
            json.dumps(
                {"text": behavior.get("text", ""), "confidence": behavior.get("confidence", 0.9)}, ensure_ascii=False
            ),
            outcomes=outcomes,
        )

    raise FixtureMiss(f"unrecognised task for model {view.model}")


def _outcome_name(behavior: dict) -> str:
    if behavior.get("omit"):
        return "omitted"
    if behavior.get("malformed"):
        return "malformed"
    if behavior.get("wrongId"):
        return "wrong_id"
    if behavior.get("decline"):
        return "declined"
    if behavior.get("unreadable"):
        return "unreadable"
    if behavior.get("duplicate"):
        return "duplicate"
    return "translated"


def usage_for(view: RequestView, content: str | None) -> dict:
    """Deterministic token counts, so cost assertions do not depend on a tokenizer."""
    prompt = 100 + 40 * len(view.targets) + (500 if view.has_image else 0)
    completion = max(1, len(content or "") // 4)
    return {"prompt": prompt, "completion": completion}


def envelope(view: RequestView, composed: Composed, *, finish: str = "stop") -> dict:
    """Wrap an answer in the provider's response shape."""
    usage = usage_for(view, composed.content)
    if view.shape == "anthropic":
        stop = {"stop": "end_turn", "length": "max_tokens"}.get(finish, finish)
        if composed.refusal is not None:
            stop = "refusal"
        return {
            "id": "msg_mock",
            "type": "message",
            "role": "assistant",
            "model": view.model,
            "content": [{"type": "text", "text": composed.content or ""}],
            "stop_reason": stop,
            "usage": {"input_tokens": usage["prompt"], "output_tokens": usage["completion"]},
        }
    message: dict[str, Any] = {"role": "assistant", "content": composed.content}
    if composed.refusal is not None:
        message["refusal"] = composed.refusal
    return {
        "id": "gen-mock",
        "object": "chat.completion",
        "model": view.model,
        "provider": "mock",
        "choices": [{"index": 0, "message": message, "finish_reason": finish}],
        "usage": {
            "prompt_tokens": usage["prompt"],
            "completion_tokens": usage["completion"],
            "total_tokens": usage["prompt"] + usage["completion"],
            "cost": 0.0,
        },
    }


# Ready-made whole replies for the fault catalog. A rule may name one as ``preset`` and override
# any part of it.
PRESETS: dict[str, dict] = {
    "invalid_key": {"status": 401, "body": {"error": {"code": 401, "message": "Invalid API key"}}},
    "marked_403": {
        "status": 403,
        "body": {
            "error": {
                "code": 403,
                "message": "Provider returned error",
                "metadata": {"raw": json.dumps({"error": {"code": "PROHIBITED_CONTENT", "message": "blocked"}})},
            }
        },
    },
    "policy_400": {"status": 400, "body": {"error": {"code": "data_inspection_failed", "message": "blocked"}}},
    "schema_400": {"status": 400, "body": {"error": {"code": 400, "message": "Invalid schema for response_format"}}},
    "rate_limited": {"status": 429, "headers": {"Retry-After": "2"}, "body": {"error": {"code": 429}}},
    "server_error": {"status": 503, "body": {"error": {"code": 503, "message": "upstream unavailable"}}},
    "routing_404": {
        "status": 404,
        "body": {
            "error": {
                "code": 404,
                "message": "No endpoints found",
                "metadata": {"failed_routing_step": "Filter by Parameters"},
            }
        },
    },
    "content_filter": {"compose": True, "finish": "content_filter", "content": ""},
    "truncated": {"compose": True, "finish": "length", "cut": 0.6},
    "truncated_parseable": {"compose": True, "finish": "length"},
    "context_exceeded": {"compose": True, "finish": "model_context_window_exceeded"},
    "no_choices": {
        "status": 200,
        "body": {"id": "gen-mock", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 0}},
    },
    "malformed_json": {"compose": True, "content": '{"translations": [{"id": '},
    "empty": {"compose": True, "content": ""},
    "repetition": {"compose": True, "repeat": 400},
}


def render_override(view: RequestView, rule: dict, scenario: Scenario) -> tuple[int, dict[str, str], dict, dict]:
    """(status, headers, body, outcomes) for a whole-reply override."""
    spec = dict(PRESETS.get(str(rule.get("preset") or ""), {}))
    spec.update({k: v for k, v in rule.items() if k != "preset"})
    headers = {str(k): str(v) for k, v in (spec.get("headers") or {}).items()}
    if not spec.get("compose"):
        return int(spec.get("status", 200)), headers, spec.get("body") or {}, {}
    composed = compose(view, scenario)
    if "content" in spec:
        composed.content = spec["content"]
    if spec.get("repeat") and composed.content is not None:
        composed.content = ("ha " * int(spec["repeat"])).strip()
    if spec.get("cut") and composed.content:
        composed.content = composed.content[: max(1, int(len(composed.content) * float(spec["cut"])))]
    return 200, headers, envelope(view, composed, finish=str(spec.get("finish") or "stop")), composed.outcomes


def hold_timeout(reply: dict) -> float:
    """Seconds a held reply waits for its release: ``holdSeconds``, within (0, cap], else the default."""
    try:
        seconds = float(reply.get("holdSeconds", MAX_HOLD_SECONDS))
    except (TypeError, ValueError):
        return MAX_HOLD_SECONDS
    if seconds <= 0:
        return MAX_HOLD_SECONDS
    return min(seconds, HOLD_SECONDS_CAP)


# --- server -------------------------------------------------------------------------------------


class Router:
    """Holds the scenario, the journal and the release events. Shared by every handler thread."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.scenario = Scenario({"name": "empty"})
        self.journal: list[dict] = []
        self.events: dict[str, threading.Event] = {}
        self.seq = 0

    def event(self, name: str) -> threading.Event:
        with self.lock:
            return self.events.setdefault(name, threading.Event())

    def load(self, spec: dict) -> None:
        with self.lock:
            self.scenario = Scenario(spec)
            self.journal.clear()
            self.events.clear()
            self.seq = 0

    def clear(self) -> None:
        with self.lock:
            self.journal.clear()
            self.scenario.reset_counters()
            self.events.clear()
            self.seq = 0

    def summary(self) -> dict:
        with self.lock:
            return {
                "scenario": self.scenario.name,
                "requests": list(self.journal),
                "unexpected": sum(1 for entry in self.journal if entry.get("unexpected")),
                "exhausted": list(self.scenario.exhausted),
                "unconsumedRequired": self.scenario.unconsumed(),
            }

    def handle_completion(self, path: str, body: dict, headers: dict[str, str]) -> tuple[int, dict[str, str], dict]:
        with self.lock:
            self.seq += 1
            seq = self.seq
            scenario = self.scenario
            view = analyze(path, body, headers, scenario.sources)
            entry: dict[str, Any] = {"seq": seq, "at": time.time(), **view.journal()}
            try:
                rule = scenario.override_for(view)
                if rule is not None:
                    hold = rule.get("hold")
                    hold_seconds = hold_timeout(rule)
                    status, reply_headers, reply, outcomes = render_override(view, rule, scenario)
                else:
                    hold = None
                    hold_seconds = MAX_HOLD_SECONDS
                    composed = compose(view, scenario)
                    status, reply_headers, reply, outcomes = 200, {}, envelope(view, composed), composed.outcomes
            except FixtureMiss as miss:
                entry.update(status=500, unexpected=True, miss=str(miss))
                self.journal.append(entry)
                return 500, {}, {"error": {"code": "mock_fixture_miss", "message": str(miss)}}
            entry.update(status=status, outcomes=outcomes, unexpected=False)
            usage = reply.get("usage") if isinstance(reply, dict) else None
            if isinstance(usage, dict):
                entry["usage"] = {
                    "in": usage.get("prompt_tokens", usage.get("input_tokens")),
                    "out": usage.get("completion_tokens", usage.get("output_tokens")),
                }
            choices = reply.get("choices") if isinstance(reply, dict) else None
            if isinstance(choices, list) and choices:
                entry["finish"] = choices[0].get("finish_reason")
            elif isinstance(reply, dict) and "stop_reason" in reply:
                entry["finish"] = reply["stop_reason"]
            self.journal.append(entry)
        if hold:
            released = self.event(str(hold)).wait(hold_seconds)
            with self.lock:
                entry["held"] = str(hold)
                entry["released"] = released
        return status, reply_headers, reply


def make_handler(router: Router):
    class Handler(BaseHTTPRequestHandler):
        server_version = "mock-router/1"

        def log_message(self, format, *args):
            return

        def _send(self, status: int, payload: dict, headers: dict[str, str] | None = None) -> None:
            data = json.dumps(payload, ensure_ascii=False).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            for key, value in (headers or {}).items():
                self.send_header(key, value)
            self.end_headers()
            # The client may have given up (its deadline passed while a reply was held). That is the
            # late-reply case working as intended, not a router fault.
            with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                self.wfile.write(data)

        def _body(self) -> dict:
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length) if length else b""
            try:
                value = json.loads(raw or b"{}")
            except ValueError:
                return {}
            return value if isinstance(value, dict) else {}

        def do_GET(self):
            if self.path == "/health":
                self._send(200, {"status": "ok", "scenario": router.scenario.name})
            elif self.path == "/__requests":
                self._send(200, router.summary())
            else:
                self._send(404, {"error": {"code": "not_found"}})

        def do_DELETE(self):
            if self.path == "/__requests":
                router.clear()
                self._send(200, {"status": "cleared"})
            else:
                self._send(404, {"error": {"code": "not_found"}})

        def do_POST(self):
            body = self._body()
            if self.path == "/__control":
                self._control(body)
                return
            if self.path.rstrip("/").endswith(("/chat/completions", "/messages")):
                # Names only: values are never kept, not even dummy keys.
                headers = {key: "" for key in self.headers}
                status, headers_out, reply = router.handle_completion(self.path.rstrip("/"), body, headers)
                self._send(status, reply, headers_out)
                return
            self._send(404, {"error": {"code": "not_found"}})

        def _control(self, body: dict) -> None:
            action = body.get("action")
            if action == "load":
                spec = body.get("scenario")
                if spec is None and body.get("file"):
                    try:
                        spec = load_scenario_file(str(body["file"]), body.get("case"))
                    except (ValueError, KeyError) as error:
                        self._send(400, {"error": {"code": "bad_scenario", "message": str(error)}})
                        return
                if not isinstance(spec, dict):
                    self._send(400, {"error": {"code": "bad_scenario"}})
                    return
                router.load(spec)
                self._send(200, {"status": "loaded", "scenario": router.scenario.name})
            elif action == "release":
                router.event(str(body.get("event") or "")).set()
                self._send(200, {"status": "released"})
            elif action == "reset":
                router.clear()
                self._send(200, {"status": "reset"})
            else:
                self._send(400, {"error": {"code": "unknown_action"}})

    return Handler


def load_scenario_file(name: str, case: str | None = None) -> dict:
    """A scenario from ``scenarios/``; a file holding ``cases`` needs ``case`` to pick one."""
    # Look the name up among the files that are there rather than joining it onto the directory,
    # so a request can only ever pick one of them (no "../", no absolute path, no subfolder).
    scenarios = {p.name: p for p in SCENARIO_DIR.glob("*.json") if p.is_file()}
    path = scenarios.get(name)
    if path is None:
        raise ValueError(f"no scenario {name!r} in {SCENARIO_DIR}; have {sorted(scenarios)}")
    spec = json.loads(path.read_text(encoding="utf-8"))
    if "cases" in spec:
        shared = {k: v for k, v in spec.items() if k != "cases"}
        chosen = spec["cases"][case] if case else None
        if chosen is None:
            raise ValueError(f"{name} holds cases; pick one of {sorted(spec['cases'])}")
        merged = {**shared, **chosen, "name": f"{spec.get('name', name)}:{case}"}
        # Behaviours shared by every case (OCR, QA) merge with the case's own per model and task;
        # the case wins where both script the same task.
        behaviors = {model: dict(tasks) for model, tasks in (shared.get("behaviors") or {}).items()}
        for model, tasks in (chosen.get("behaviors") or {}).items():
            behaviors.setdefault(model, {}).update(tasks)
        if behaviors:
            merged["behaviors"] = behaviors
        return merged
    return spec


def serve(host: str, port: int, router: Router | None = None) -> ThreadingHTTPServer:
    server = ThreadingHTTPServer((host, port), make_handler(router or Router()))
    server.daemon_threads = True
    return server


def require_validation_profile(environ: dict[str, str] | None = None) -> None:
    """Refuse to start outside the validation profile."""
    profile = (environ if environ is not None else os.environ).get(PROFILE_ENV, "")
    if profile != REQUIRED_PROFILE:
        raise SystemExit(
            f"mock-router: refusing to start: {PROFILE_ENV}={profile!r}; it answers for a model "
            f"provider and runs only in the {REQUIRED_PROFILE!r} profile."
        )


def main(argv: list[str] | None = None) -> None:
    require_validation_profile()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--host", default=os.environ.get("MOCK_ROUTER_HOST", "0.0.0.0"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("MOCK_ROUTER_PORT", "8099")))
    parser.add_argument("--scenario", default=os.environ.get("MOCK_ROUTER_SCENARIO", ""))
    parser.add_argument("--case", default=os.environ.get("MOCK_ROUTER_CASE") or None)
    args = parser.parse_args(argv)
    router = Router()
    if args.scenario:
        router.load(load_scenario_file(args.scenario, args.case))
    server = serve(args.host, args.port, router)
    print(f"mock-router listening on {args.host}:{args.port} (scenario {router.scenario.name})", flush=True)
    with contextlib.suppress(KeyboardInterrupt):
        server.serve_forever()


if __name__ == "__main__":
    sys.exit(main())
