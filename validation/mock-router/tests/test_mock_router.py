"""The router on its own: request analysis, reply selection, the journal and the control surface.

Everything here goes over a real socket to a router on an ephemeral port, with ``urllib`` as the
client, so the HTTP layer is covered too. The worker's own client is exercised in
``test_worker_smoke.py``.
"""

import json
import threading
import urllib.error
import urllib.request

import pytest

import mock_router as mr


@pytest.fixture
def router():
    instance = mr.Router()
    server = mr.serve("127.0.0.1", 0, instance)
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    thread.start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    yield instance, base
    for event in list(instance.events.values()):
        event.set()
    server.shutdown()
    server.server_close()


def call(base, path, payload=None, method=None, headers=None):
    data = json.dumps(payload).encode() if payload is not None else None
    request = urllib.request.Request(base + path, data=data, method=method or ("POST" if data else "GET"))
    request.add_header("Content-Type", "application/json")
    for key, value in (headers or {}).items():
        request.add_header(key, value)
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, dict(response.headers), json.loads(response.read() or b"{}")
    except urllib.error.HTTPError as error:
        return error.code, dict(error.headers), json.loads(error.read() or b"{}")


def load(base, file, case=None):
    status, _, body = call(base, "/__control", {"action": "load", "file": file, "case": case})
    assert status == 200, body


TRANSLATION_SCHEMA = {
    "type": "object",
    "properties": {
        "translations": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "translation": {"type": "string"},
                    "refused": {"type": "boolean"},
                    "refusalReason": {"type": "string"},
                },
                "required": ["id", "translation"],
            },
        }
    },
    "required": ["translations"],
}


def batch_request(model, ids, sources, *, context=True, refusal_fields=True):
    """A batch translation request shaped like the worker's: a manifest, then the Input list."""
    schema = json.loads(json.dumps(TRANSLATION_SCHEMA))
    if not refusal_fields:
        items = schema["properties"]["translations"]["items"]["properties"]
        items.pop("refused")
        items.pop("refusalReason")
    manifest = "Selected Translation Target Manifest (for conversational flow and context):\n[]\n---\n"
    entries = [{"id": i, "text": sources[i]} for i in ids]
    prompt = (manifest if context else "") + "Translate.\n\nInput:\n" + json.dumps(entries, ensure_ascii=False)
    return {
        "model": model,
        "messages": [
            {"role": "system", "content": "You are an expert manga translator."},
            {"role": "user", "content": prompt},
        ],
        "response_format": {
            "type": "json_schema",
            "json_schema": {"name": "structured_output", "schema": schema, "strict": True},
        },
        "max_tokens": 8192,
    }


SOURCES = {"A": "あいうえお", "B": "かきくけこ", "C": "さしすせそ", "D": "たちつてと"}


def items_of(body):
    return {item["id"]: item for item in json.loads(body["choices"][0]["message"]["content"])["translations"]}


def test_refuses_to_start_outside_the_validation_profile():
    with pytest.raises(SystemExit, match="refusing to start"):
        mr.require_validation_profile({})
    with pytest.raises(SystemExit):
        mr.require_validation_profile({mr.PROFILE_ENV: "production"})
    mr.require_validation_profile({mr.PROFILE_ENV: "validation"})


def test_health_names_the_loaded_scenario(router):
    _, base = router
    load(base, "happy-path.json")
    status, _, body = call(base, "/health")
    assert status == 200 and body["scenario"] == "happy-path"


def test_a_batch_gets_one_answer_per_requested_id_with_declines_in_their_own_shape(router):
    _, base = router
    load(base, "refusal-ladder.json", "alternate-answers-both")
    status, _, body = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", list("ABCD"), SOURCES))
    assert status == 200
    items = items_of(body)
    assert items["A"]["translation"] == "Line A" and items["A"]["refused"] is False
    assert items["B"]["refused"] is True and items["B"]["translation"] == ""
    assert items["C"]["translation"] == mr.PROSE_DECLINE
    assert body["choices"][0]["finish_reason"] == "stop"
    assert body["usage"]["prompt_tokens"] > 0


def test_a_structured_decline_without_refusal_fields_comes_back_bracketed(router):
    _, base = router
    load(base, "refusal-ladder.json", "alternate-answers-both")
    payload = batch_request("fixture/primary-p", list("ABCD"), SOURCES, refusal_fields=False)
    _, _, body = call(base, "/v1/chat/completions", payload)
    items = items_of(body)
    assert items["B"]["translation"] == mr.BRACKETED_DECLINE and "refused" not in items["B"]


def test_replies_follow_the_target_not_the_arrival_order(router):
    """Two chunks in either order get the same answers."""
    _, base = router
    load(base, "happy-path.json")
    _, _, first = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["B"], SOURCES))
    _, _, second = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A"], SOURCES))
    assert items_of(first)["B"]["translation"] == "Line B"
    assert items_of(second)["A"]["translation"] == "Line A"


def test_context_mode_is_read_from_the_request(router):
    _instance, base = router
    load(base, "refusal-ladder.json", "alternate-answers-b-declines-c")
    call(base, "/v1/chat/completions", batch_request("fixture/alternate-f", ["B", "C"], SOURCES))
    bare = {
        "model": "fixture/alternate-f",
        "messages": [
            {"role": "user", "content": "Translate the following text to natural English.\n\nText: さしすせそ"}
        ],
    }
    status, _, body = call(base, "/v1/chat/completions", bare)
    assert status == 200 and body["choices"][0]["message"]["content"] == "Line C bare from F"
    journal = call(base, "/__requests")[2]["requests"]
    assert [(e["model"], e["context"], e["targets"]) for e in journal] == [
        ("fixture/alternate-f", "full", ["B", "C"]),
        ("fixture/alternate-f", "bare", ["C"]),
    ]


def test_a_request_carrying_another_targets_source_is_full_context(router):
    _, base = router
    load(base, "refusal-ladder.json", "no-eligible-alternate")
    payload = {
        "model": "fixture/primary-p",
        "messages": [{"role": "user", "content": "Earlier line: あいうえお\n\nText: かきくけこ"}],
    }
    status, _, body = call(base, "/v1/chat/completions", payload)
    # P's full-context fixture declines B; the bare one would have translated it.
    assert status == 200 and body["choices"][0]["message"]["refusal"]
    entry = call(base, "/__requests")[2]["requests"][0]
    assert entry["context"] == "full" and entry["targets"] == ["B"]


def test_a_staged_behaviour_runs_out_and_says_so(router):
    _, base = router
    load(base, "refusal-ladder.json", "alternate-declines-both")
    bare = {"model": "fixture/alternate-f", "messages": [{"role": "user", "content": "Text: かきくけこ"}]}
    assert call(base, "/v1/chat/completions", bare)[0] == 200
    status, _, _body = call(base, "/v1/chat/completions", bare)
    assert status == 500
    summary = call(base, "/__requests")[2]
    assert summary["unexpected"] == 1
    assert summary["exhausted"] == [
        {"model": "fixture/alternate-f", "task": "translate", "context": "bare", "target": "B"}
    ]


def test_a_plain_text_structured_decline_uses_the_message_refusal_field(router):
    _, base = router
    load(base, "refusal-ladder.json", "alternate-declines-both")
    bare = {"model": "fixture/alternate-f", "messages": [{"role": "user", "content": "Text: かきくけこ"}]}
    _, _, body = call(base, "/v1/chat/completions", bare)
    message = body["choices"][0]["message"]
    assert message["content"] is None and message["refusal"]


def test_anthropic_envelope_reports_a_refusal_as_its_stop_reason(router):
    _, base = router
    load(base, "refusal-ladder.json", "alternate-declines-both")
    bare = {
        "model": "fixture/alternate-f",
        "max_tokens": 100,
        "messages": [{"role": "user", "content": "Text: かきくけこ"}],
    }
    status, _, body = call(base, "/v1/messages", bare)
    assert status == 200 and body["stop_reason"] == "refusal"
    assert body["usage"]["input_tokens"] > 0


def test_unknown_model_is_a_fixture_miss_and_never_forwarded(router):
    _, base = router
    load(base, "happy-path.json")
    status, _, body = call(base, "/v1/chat/completions", batch_request("vendor/real-model", ["A"], SOURCES))
    assert status == 500 and body["error"]["code"] == "mock_fixture_miss"
    assert call(base, "/__requests")[2]["unexpected"] == 1


@pytest.mark.parametrize(
    ("case", "status", "check"),
    [
        ("marked-403", 403, lambda b, h: "PROHIBITED_CONTENT" in b["error"]["metadata"]["raw"]),
        ("invalid-key", 401, lambda b, h: b["error"]["message"] == "Invalid API key"),
        ("rate-limited", 429, lambda b, h: h.get("Retry-After") == "2"),
        ("server-error", 503, lambda b, h: True),
        ("routing-404", 404, lambda b, h: b["error"]["metadata"]["failed_routing_step"] == "Filter by Parameters"),
        ("schema-400", 400, lambda b, h: True),
        ("no-choices", 200, lambda b, h: b["choices"] == []),
        ("content-filter", 200, lambda b, h: b["choices"][0]["finish_reason"] == "content_filter"),
        ("context-exceeded", 200, lambda b, h: b["choices"][0]["finish_reason"] == "model_context_window_exceeded"),
    ],
)
def test_fault_presets(router, case, status, check):
    _, base = router
    load(base, "faults.json", case)
    got, headers, body = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A", "B"], SOURCES))
    assert got == status
    assert check(body, headers)
    assert call(base, "/__requests")[2]["unconsumedRequired"] == []


def test_truncated_replies_are_cut_or_left_parseable(router):
    _, base = router
    load(base, "faults.json", "truncated")
    _, _, body = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A", "B"], SOURCES))
    assert body["choices"][0]["finish_reason"] == "length"
    with pytest.raises(ValueError):
        json.loads(body["choices"][0]["message"]["content"])
    load(base, "faults.json", "truncated-parseable")
    _, _, body = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A", "B"], SOURCES))
    assert body["choices"][0]["finish_reason"] == "length"
    assert set(items_of(body)) == {"A", "B"}


def test_an_occurrence_rule_fires_once_then_the_behaviours_answer(router):
    _, base = router
    load(base, "faults.json", "rate-limited")
    assert call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A"], SOURCES))[0] == 429
    assert call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A"], SOURCES))[0] == 200


def test_an_unfired_required_rule_is_reported(router):
    _, base = router
    load(base, "faults.json", "rate-limited")
    assert call(base, "/__requests")[2]["unconsumedRequired"] == [
        {"index": 0, "match": {"model": "fixture/primary-p", "task": "translate"}}
    ]


@pytest.mark.parametrize(
    ("case", "outcome", "text"),
    [
        ("missing-item", "omitted", None),
        ("wrong-id", "wrong_id", None),
        ("duplicate-item", "duplicate", "Line A"),
        ("malformed-item", "malformed", None),
        ("unreadable", "unreadable", mr.UNREADABLE),
        ("bracketed-commentary", "translated", "(sparkle)"),
    ],
)
def test_item_faults(router, case, outcome, text):
    _, base = router
    load(base, "faults.json", case)
    _, _, body = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A", "B"], SOURCES))
    raw = json.loads(body["choices"][0]["message"]["content"])["translations"]
    by_id = [item for item in raw if item.get("id") == "A"]
    if text is None:
        assert not by_id or "translation" not in by_id[0]
    else:
        assert by_id[0]["translation"] == text
    if case == "duplicate-item":
        assert len(by_id) == 2
    assert call(base, "/__requests")[2]["requests"][0]["outcomes"]["A"] == outcome


def test_a_held_reply_waits_for_its_release_event(router):
    _instance, base = router
    load(base, "faults.json", "late-reply")
    result = {}

    def late():
        result["reply"] = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A"], SOURCES))

    thread = threading.Thread(target=late)
    thread.start()
    thread.join(0.3)
    assert thread.is_alive(), "the reply should be held until released"
    call(base, "/__control", {"action": "release", "event": "release-late"})
    thread.join(5)
    assert result["reply"][0] == 200
    entry = call(base, "/__requests")[2]["requests"][0]
    assert entry["held"] == "release-late" and entry["released"] is True


@pytest.mark.parametrize(
    ("reply", "seconds"),
    [
        ({}, mr.MAX_HOLD_SECONDS),
        ({"holdSeconds": 90}, 90.0),
        ({"holdSeconds": 9999}, mr.HOLD_SECONDS_CAP),
        ({"holdSeconds": 0}, mr.MAX_HOLD_SECONDS),
        ({"holdSeconds": "soon"}, mr.MAX_HOLD_SECONDS),
    ],
)
def test_a_rule_sets_how_long_its_reply_is_held(reply, seconds):
    assert mr.hold_timeout(reply) == seconds


def test_a_held_reply_goes_out_unreleased_after_its_own_timeout(router):
    _, base = router
    spec = {
        "name": "short-hold",
        "targets": {"A": {"source": SOURCES["A"]}},
        "behaviors": {"fixture/primary-p": {"translate": {"*": {"A": {"translate": "Line A"}}}}},
        "responses": [
            {"match": {"model": "fixture/primary-p"}, "reply": {"compose": True, "hold": "never", "holdSeconds": 0.2}}
        ],
    }
    call(base, "/__control", {"action": "load", "scenario": spec})
    assert call(base, "/v1/chat/completions", batch_request("fixture/primary-p", ["A"], SOURCES))[0] == 200
    entry = call(base, "/__requests")[2]["requests"][0]
    assert entry["held"] == "never" and entry["released"] is False


def test_qa_echoes_the_region_labels_it_was_given(router):
    _, base = router
    load(base, "happy-path.json")
    metadata = [{"regionId": "1", "ocrText": "あいうえお"}, {"regionId": "2", "ocrText": "かきくけこ"}]
    payload = {
        "model": "fixture/primary-p",
        "messages": [
            {
                "role": "user",
                "content": [
                    {
                        "type": "text",
                        "text": "Region Metadata:\n" + json.dumps(metadata, ensure_ascii=False) + "\nReturn ONLY JSON",
                    },
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
                ],
            }
        ],
    }
    _, _, body = call(base, "/v1/chat/completions", payload)
    parsed = json.loads(body["choices"][0]["message"]["content"])
    assert [r["regionId"] for r in parsed["results"]] == ["1", "2"]
    assert parsed["uncertainChecks"] == []
    entry = call(base, "/__requests")[2]["requests"][0]
    assert entry["task"] == "qa_vision" and entry["targets"] == ["A", "B"] and entry["image"] is True


def test_ocr_batch_echoes_region_n_and_a_crop_gets_the_single_shape(router):
    _, base = router
    load(base, "happy-path.json")
    parts = [{"type": "text", "text": "OCR these."}]
    for index in range(2):
        parts.append({"type": "text", "text": f"Region ID: region_{index}"})
        parts.append({"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AAAA"}})
    _, _, body = call(
        base, "/v1/chat/completions", {"model": "fixture/ocr", "messages": [{"role": "user", "content": parts}]}
    )
    assert [r["id"] for r in json.loads(body["choices"][0]["message"]["content"])["results"]] == [
        "region_0",
        "region_1",
    ]
    crop = {
        "model": "fixture/ocr",
        "messages": [
            {"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AA"}}]}
        ],
    }
    _, _, body = call(base, "/v1/chat/completions", crop)
    assert json.loads(body["choices"][0]["message"]["content"]) == {"text": "あいうえお", "confidence": 0.9}


def test_the_journal_keeps_header_names_and_shape_but_no_values_or_text(router):
    _, base = router
    load(base, "happy-path.json")
    payload = batch_request("fixture/primary-p", ["A"], SOURCES)
    payload["plugins"] = [{"id": "response-healing"}]
    payload["provider"] = {"require_parameters": True, "sort": "price"}
    payload["reasoning"] = {"max_tokens": 4096}
    call(base, "/v1/chat/completions", payload, headers={"Authorization": "Bearer sk-dummy-secret"})
    summary = call(base, "/__requests")[2]
    entry = summary["requests"][0]
    assert "authorization" in entry["headers"]
    assert entry["plugins"] == ["response-healing"]
    assert entry["routing"] == ["require_parameters", "sort"]
    assert entry["reasoning"] is True and entry["responseFormat"] == "json_schema"
    dumped = json.dumps(summary, ensure_ascii=False)
    for secret in ("sk-dummy-secret", "あいうえお", "Line A", "Translate."):
        assert secret not in dumped


def test_delete_clears_the_journal_and_counters_but_keeps_the_scenario(router):
    _, base = router
    load(base, "refusal-ladder.json", "alternate-declines-both")
    bare = {"model": "fixture/alternate-f", "messages": [{"role": "user", "content": "Text: かきくけこ"}]}
    call(base, "/v1/chat/completions", bare)
    assert call(base, "/__requests", method="DELETE")[0] == 200
    assert call(base, "/__requests")[2]["requests"] == []
    assert call(base, "/v1/chat/completions", bare)[0] == 200  # stage counter reset


def test_scenario_files_cannot_escape_the_scenario_directory():
    with pytest.raises(ValueError):
        mr.load_scenario_file("../mock_router.py")


def test_every_case_in_every_scenario_file_loads():
    for path in mr.SCENARIO_DIR.glob("*.json"):
        spec = json.loads(path.read_text(encoding="utf-8"))
        for case in spec.get("cases") or [None]:
            loaded = mr.load_scenario_file(path.name, case)
            assert mr.Scenario(loaded).name


def test_an_unmatched_source_never_reaches_the_journal(router):
    _, base = router
    load(base, "refusal-ladder.json", "no-eligible-alternate")
    bare = {"model": "fixture/primary-p", "messages": [{"role": "user", "content": "Text: なにぬねのはひふへほ"}]}
    status, _, _ = call(base, "/v1/chat/completions", bare)
    assert status == 500
    summary = call(base, "/__requests")[2]
    assert summary["unexpected"] == 1
    assert summary["requests"][0]["targets"] == [mr.UNMATCHED_TARGET]
    assert "なにぬ" not in json.dumps(summary, ensure_ascii=False)


def test_a_request_with_no_targets_is_a_fixture_miss_not_an_empty_success(router):
    _, base = router
    load(base, "happy-path.json")
    payload = batch_request("fixture/primary-p", [], SOURCES)
    status, _, _ = call(base, "/v1/chat/completions", payload)
    assert status == 500
    assert call(base, "/__requests")[2]["unexpected"] == 1

    unknown_model = batch_request("not-in-the-fixture", [], SOURCES)
    assert call(base, "/v1/chat/completions", unknown_model)[0] == 500


def test_a_scenario_file_is_only_ever_one_of_the_listed_files(router):
    _, base = router
    for name in ("../mock_router.py", "/etc/hostname", "scenarios/faults.json", "missing.json"):
        status, _, body = call(base, "/__control", {"action": "load", "file": name})
        assert status == 400, name
        assert body["error"]["code"] == "bad_scenario"
    status, _, body = call(base, "/__control", {"action": "load", "file": "faults.json", "case": "no-such-case"})
    assert status == 400
    load(base, "faults.json", "truncated")


def test_app_region_ids_are_matched_by_source_text_and_answered_under_their_own_id(router):
    """The app sends region UUIDs, not fixture names: the text picks the behaviour, the id is echoed."""
    _, base = router
    load(base, "refusal-ladder.json", "alternate-answers-both")
    ids = {"r-1": SOURCES["A"], "r-2": SOURCES["B"]}
    status, _, body = call(base, "/v1/chat/completions", batch_request("fixture/primary-p", list(ids), ids))
    assert status == 200
    items = items_of(body)
    assert items["r-1"]["translation"] == "Line A"
    assert items["r-2"]["refused"] is True
    _, _, journal = call(base, "/__requests")
    assert journal["requests"][-1]["targets"] == ["A", "B"]


def test_a_case_inherits_the_files_shared_behaviours():
    spec = mr.load_scenario_file("refusal-gate.json", "no-eligible-alternate")
    primary = spec["behaviors"]["fixture/primary-p"]
    assert {"translate", "qa_text", "qa_vision"} <= set(primary)
    assert "ocr_batch" in spec["behaviors"]["fixture/ocr"]
    shared = mr.load_scenario_file("refusal-gate.json", "alternate-answers-both")
    assert "fixture/alternate-f" in shared["behaviors"] and "fixture/alternate-f" not in spec["behaviors"]
