# Validation stack

Test-only. Nothing in this directory is shipped or mounted in a real deployment.

| Path | What it is |
|---|---|
| `mock-router/` | A scripted model provider. The worker's real `LLMClient` sends it real HTTP; it answers from a scenario and journals what was sent. |
| `catalog/providers.json` | The provider catalog the validation stack mounts. Every cloud provider points at the mock router; the models are fixture names. |
| `run-refusal-e2e.sh`, `compose.yml`, `e2e/` | The browser release gate (refusal plan §8): the isolated stack and its Playwright scenarios. |
| `fixtures/synthetic_page.py` | Draws the gate's page: four bubbles of invented filler. No corpus image is used. |

## Browser release gate

```bash
validation/run-refusal-e2e.sh
```

Builds the stack from this checkout under a run-scoped Compose project, starts it, runs the
four refusal-plan §1 traces through the browser with refusal reasons on and off, saves the
evidence under `validation/.runs/<run id>/evidence`, then removes only that run's containers,
networks and volumes (`GATE_KEEP=1` leaves them up). CI runs it as `ci-refusal-gate.yml`.

- **Isolation.** Every service but the backend and the mock router sits on an internal network
  with no route out, so a request the mock does not expect fails instead of reaching a real
  provider. The one exception is `warm-ocr`, a one-shot that fetches the text-detection model
  before the worker starts; it sends no page and calls no model.
- **No secrets.** Credentials are dummies written for the run.
- **No corpus images.** The page is drawn by `fixtures/synthetic_page.py`; each case uploads a
  fresh variant, since the app clones a byte-identical upload instead of processing it.
- **Local models.** The worker's YOLO, CTD and AOT models are built from their public sources by
  `worker/scripts/build_model_assets.sh` (or taken from `GATE_MODELS_DIR`). They stay on the
  machine (in CI, the Actions cache); they are not published.
- **Assertions** read the mock router's journal and the app's own API: translation calls counted
  apart from OCR and QA in the §1 order, no unscripted or exhausted fixture, each region's final
  text, declines kept out of text, hybrid QA run, the render, and the review list and Reader showing the
  open declines.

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

A scenario gives each `model → task → context → target` a behaviour (`translate`, `decline` as `structured` / `prose` / `bracketed`, `unreadable`, `omit`, `duplicate`, `wrongId`, `malformed`), or a list of them for successive stages; running off the end of a list is a fixture miss. Whole-reply faults (`responses`) match on model, task, context and target set and fire on a given occurrence: HTTP errors, a nested `PROHIBITED_CONTENT` 403, 429 with `Retry-After`, routing 404, schema 400, truncation (cut or still parseable), context exhaustion, `content_filter`, no choices, malformed JSON, degenerate repetition, and a reply held until a release event (`hold`; `holdSeconds` sets how long it waits, default 30, at most 120). See `mock-router/scenarios/` and `PRESETS` in `mock_router.py`.

A structured decline goes in the `refused`/`refusalReason` fields when the request's schema has them, and comes back bracketed when it does not. On a plain-text request it is OpenAI's `message.refusal` or Anthropic's `stop_reason: refusal`.

### The journal

Metadata only: model, task, target ids, context mode, image presence, response format, refusal fields, plugins, routing keys, reasoning, `max_tokens`, header **names**, status, finish reason, usage and per-target outcome. Bodies are read while the request is handled and dropped. Header values are never stored, dummy keys included.

### Tests

```bash
pip install -r validation/mock-router/requirements-test.txt
cd validation/mock-router && python -m pytest -q tests
```

`test_worker_smoke.py` imports the worker's provider client from `worker/src` (or `WORKER_SRC`) and sends real requests to a router on an ephemeral port through this catalog. It skips when the worker checkout is absent.
