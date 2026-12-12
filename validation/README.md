# Validation stack

Test-only. Nothing in this directory is shipped or mounted in a real deployment.

| Path | What it is |
|---|---|
| `mock-router/` | A scripted model provider. The worker's real `LLMClient` sends it real HTTP; it answers from a scenario and journals what was sent. |
| `catalog/providers.json` | The provider catalog the validation stack mounts. Every cloud provider points at the mock router; the models are fixture names. |

## Mock router

```bash
MOCK_ROUTER_PROFILE=validation python validation/mock-router/mock_router.py --port 8099 \
  --scenario refusal-ladder.json --case alternate-answers-both
```

Without `MOCK_ROUTER_PROFILE=validation` it refuses to start. It opens no outbound connection:
a request without a fixture is answered `500 mock_fixture_miss` and counted, never forwarded.

| Endpoint | Purpose |
|---|---|
| `GET /health` | Liveness and the loaded scenario's name |
| `POST /v1/chat/completions` | OpenAI-shaped completions |
| `POST /v1/messages` | Anthropic Messages |
| `POST /__control` | `{"action":"load","file":"faults.json","case":"truncated"}`, `{"action":"load","scenario":{…}}`, `{"action":"release","event":"…"}`, `{"action":"reset"}` |
| `GET /__requests` | The journal, plus `unexpected`, `exhausted` and `unconsumedRequired` for a gate to fail on |
| `DELETE /__requests` | Clear the journal and counters, keep the scenario |

### How a reply is chosen

From what the request is, never from arrival order:

- **model** — the `model` field;
- **task** — `translate`, `qa_text`, `qa_vision`, `ocr_batch` or `ocr_crop`, read from the response schema, else from the prompt's shape;
- **targets** — the batch's `Input` ids, a single request's `Text:` matched to a fixture source, QA's `Region Metadata` (matched by OCR text, answered under the label it was given), or OCR's `region_N`;
- **context** — `bare` unless the request carries a context marker (the target manifest, `Context:`, other text on the page), an image on a translation, or another fixture target's source text;
- **stage** — how many times that target has been asked on that model in that context mode.

A scenario gives each `model → task → context → target` a behaviour (`translate`, `decline` as `structured` / `prose` / `bracketed`, `unreadable`, `omit`, `duplicate`, `wrongId`, `malformed`), or a list of them for successive stages; running off the end of a list is a fixture miss. Whole-reply faults (`responses`) match on model, task, context and target set and fire on a given occurrence: HTTP errors, a nested `PROHIBITED_CONTENT` 403, 429 with `Retry-After`, routing 404, schema 400, truncation (cut or still parseable), context exhaustion, `content_filter`, no choices, malformed JSON, degenerate repetition, and a reply held until a release event (`hold`). See `mock-router/scenarios/` and `PRESETS` in `mock_router.py`.

A structured decline goes in the `refused`/`refusalReason` fields when the request's schema has them, and comes back bracketed when it does not. On a plain-text request it is OpenAI's `message.refusal` or Anthropic's `stop_reason: refusal`.

### The journal

Metadata only: model, task, target ids, context mode, image presence, response format, refusal fields, plugins, routing keys, reasoning, `max_tokens`, header **names**, status, finish reason, usage and per-target outcome. Bodies are read while the request is handled and dropped. Header values are never stored, dummy keys included.

### Tests

```bash
pip install -r validation/mock-router/requirements-test.txt
cd validation/mock-router && python -m pytest -q tests
```

`test_worker_smoke.py` imports the worker's provider client from `worker/src` (or `WORKER_SRC`) and sends real requests to a router on an ephemeral port through this catalog. It skips when the worker checkout is absent.
