"""Real-socket smoke test: the worker's own provider client talks to the router over HTTP.

This is the first rung of the release gate (plan section 9.1): before any recovery logic
changes, prove that ``LLMClient`` routed through the validation catalog reaches the mock, that
what it sends is what the journal records, and that the reply it parses is the fixture's. It
uses the worker exactly as shipped, from the ``worker/`` submodule (or ``WORKER_SRC``), and skips
when that checkout is absent.

The catalog is ``validation/catalog/providers.json`` with its base URLs pointed at this test's
router port; no other provider is reachable, and the router answers anything unscripted with a
fixture miss that the test asserts did not happen.
"""

import json
import os
import sys
import threading
from pathlib import Path

import pytest

import mock_router as mr

REPO = Path(__file__).resolve().parents[3]
WORKER_SRC = Path(os.environ.get("WORKER_SRC") or REPO / "worker" / "src")
CATALOG = REPO / "validation" / "catalog" / "providers.json"

if not (WORKER_SRC / "worker" / "services" / "llm_client.py").is_file():
    pytest.skip(f"worker source not found at {WORKER_SRC}", allow_module_level=True)


@pytest.fixture(scope="module")
def stack(tmp_path_factory):
    """A router on an ephemeral port and the worker's client configured to reach only it."""
    router = mr.Router()
    server = mr.serve("127.0.0.1", 0, router)
    threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"

    catalog = json.loads(CATALOG.read_text(encoding="utf-8"))
    for provider in catalog["providers"].values():
        if "baseUrl" in provider:
            provider["baseUrl"] = provider["baseUrl"].replace("http://mock-router:8099", base)
    path = tmp_path_factory.mktemp("catalog") / "providers.json"
    path.write_text(json.dumps(catalog), encoding="utf-8")

    saved = {key: os.environ.get(key) for key in ("PROVIDERS_CONFIG", "OPENROUTER_API_KEY", "ANTHROPIC_API_KEY")}
    os.environ["PROVIDERS_CONFIG"] = str(path)
    os.environ["OPENROUTER_API_KEY"] = "validation-dummy-key"
    os.environ["ANTHROPIC_API_KEY"] = "validation-dummy-key"
    sys.path.insert(0, str(WORKER_SRC))
    try:
        from worker.provider_config import get_config_loader
        from worker.services import llm_client

        get_config_loader().reload_if_changed()
        llm_client.reload_provider_registry()
        yield router, base
    finally:
        server.shutdown()
        server.server_close()
        sys.path.remove(str(WORKER_SRC))
        for key, value in saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


def test_the_validation_catalog_names_no_reachable_real_provider():
    catalog = json.loads(CATALOG.read_text(encoding="utf-8"))
    urls = [p["baseUrl"] for p in catalog["providers"].values() if "baseUrl" in p]
    assert urls and all(url.startswith("http://mock-router:8099/") for url in urls)


def test_a_batch_translation_goes_over_the_wire_and_parses(stack):
    router, _ = stack
    router.load(mr.load_scenario_file("happy-path.json"))
    from worker.services.translation import parse_and_validate_batch, translate_batch_llm, translation_schema

    regions = [
        {"id": "A", "text": "あいうえお", "bubbleReadingOrder": 1},
        {"id": "B", "text": "かきくけこ", "bubbleReadingOrder": 2},
    ]
    outcome: dict = {}
    raw = translate_batch_llm(
        regions,
        "Selected Translation Target Manifest (for conversational flow and context):\n[]\n---\n",
        translation_schema(refusal_fields=True),
        request_id="smoke",
        provider="openrouter",
        llm_model="fixture/primary-p",
        use_fallback_models=False,
        last_outcome=outcome,
    )
    parsed = parse_and_validate_batch(raw, regions)
    assert parsed is not None
    assert {rid: entry["translatedText"] for rid, entry in parsed.items()} == {"A": "Line A", "B": "Line B"}
    assert outcome["answeredBy"] == ("openrouter", "fixture/primary-p")

    summary = router.summary()
    assert summary["unexpected"] == 0
    (entry,) = summary["requests"]
    assert entry["model"] == "fixture/primary-p"
    assert entry["task"] == "translate" and entry["targets"] == ["A", "B"] and entry["context"] == "full"
    assert entry["responseFormat"] == "json_schema" and entry["refusalFields"] is True
    assert "authorization" in entry["headers"]
    assert "validation-dummy-key" not in json.dumps(summary)


def test_a_single_region_without_context_is_journalled_as_bare(stack):
    router, _ = stack
    router.load(mr.load_scenario_file("happy-path.json"))
    from worker.services.translation import translate_text

    translated = translate_text(
        "かきくけこ",
        source_lang="ja",
        target_lang="en",
        request_id="smoke",
        use_fallback_models=False,
        provider="openrouter",
        model="fixture/primary-p",
        context_str=None,
    )
    assert translated == "Line B"
    summary = router.summary()
    assert summary["unexpected"] == 0
    (entry,) = summary["requests"]
    assert entry["context"] == "bare" and entry["targets"] == ["B"] and entry["responseFormat"] == "none"


def test_an_anthropic_shaped_call_reaches_the_messages_endpoint(stack):
    router, _ = stack
    router.load(mr.load_scenario_file("happy-path.json"))
    from worker.services.llm_client import LLMClient

    client = LLMClient("anthropic", "validation-dummy-key", "fixture/primary-p", request_id="smoke")
    result = client.complete([{"role": "user", "content": "Translate.\n\nText: あいうえお"}])
    assert result is not None and result.content == "Line A" and result.finish_reason == "stop"
    (entry,) = router.summary()["requests"]
    assert entry["shape"] == "anthropic" and "x-api-key" in entry["headers"]
