# Manga Library Worker Configuration Guide

This guide explains how to configure the unified worker pipeline. The worker handles three distinct stages using dedicated configuration singletons: **OCR**, **Translation (TL)**, and **Quality Assurance (QA)**.

---

## 🗺️ Pipeline Architecture

The worker processes image jobs through three stages:

```mermaid
graph TD
    A[Image Input] --> B(OCR Stage)
    B --> C(Translation Stage)
    C --> D(QA Stage)
    D --> E[Final Rendered Image]
    
    subgraph OCR
        B1[Cloud VLM OCR]
        B2[Local PaddleOCR]
    end
    subgraph Translation
        C1[Cloud LLM Translation]
        C2[Local LLM Fallback]
        C3[DeepL / Google Translate]
    end
    subgraph QA
        D1[Vision VLM QA]
        D2[Text LLM QA]
        D3[Auto-Pass / Skip]
    end
```

---

## ⚙️ Environment Variables Reference

### 1. API Keys

* `OPENROUTER_API_KEY`: Key for OpenRouter.
* `GEMINI_API_KEY`: Direct API key for Google Gemini.
* `NVIDIA_API_KEY`: Key for Nvidia NIM.
* `ANTHROPIC_API_KEY`: Direct API key for Anthropic Claude.
* `OPENAI_API_KEY`: Direct API key for OpenAI.
* `API_KEY`: Generic fallback key used if a provider-specific key is missing.

#### Provider pins (BYOK keys on OpenRouter)

A provider key added to OpenRouter as BYOK (Bring Your Own Key) is billed to that provider's credits,
but OpenRouter still routes the same model to other hosts on OpenRouter credits whenever its routing
prefers them (Gemini to Vertex, for example), whatever the OpenRouter dashboard says. A pin stops
that in the request: a pinned model is sent with `provider.only = [slug]` and
`allow_fallbacks: false`, and without Routing Strategy's `sort` or the host filters.

* Pins live in `config/providers.json`, as `providerPins` on the `openrouter` entry: exact model ID →
  OpenRouter provider slug. The worker reloads them with the file. No prefixes, and `:free` models
  are never pinned.
* `OPENROUTER_PROVIDER_PINS` (a JSON object of the same shape) overrides the file when set.
* Google endpoints come in tiers (flex, standard, priority), all billed to your key. A pinned call
  prefers the tier its Routing Strategy asks for: **Lowest Cost → flex**, **Highest Throughput →
  priority**, then the pin's other endpoints if the model has no such tier. A pin that names a tier
  itself (`google-ai-studio/flex`) uses only that tier.
* A pinned call that fails is handled like any other failed call (the app-level fallback runs, if
  "Use Fallback Models" is on). Its log line reads `BYOK pin failed: model=… provider=…`.

**Checking that pinning works.** Every OpenRouter call logs one line:

```
LLM call: model=google/gemini-3.8-flash served_by=Google AI Studio pin=google-ai-studio byok=yes tokens=… cost=$… latency=…ms
```

`served_by` should be the pinned host and `byok=yes` should appear. A pinned call served elsewhere
logs a WARN (`Pinned model … was served by 'Google', not its pin …`; Vertex reports itself as
`Google`), and the catalog refresh warns about a pin whose model OpenRouter no longer lists. For a
BYOK call the cost includes what your key was billed (`BYOK: $… billed to your … key + $… OpenRouter
fee`), not only OpenRouter's fee.

---

### 2. OCR Configuration

Controls speech bubble text extraction.

| Variable | Description | Recommended Default |
| :--- | :--- | :--- |
| `OCR_MODEL_PROVIDER` | Cloud provider (`openrouter`, `gemini`, `nvidia`, `openai`, `anthropic`, or `local`) | `openrouter` |
| `OCR_VLM_MODEL` | The default vision model used for Cloud OCR | `qwen/qwen3-vl-8b-instruct` |
| `OCR_VLM_MODEL_LIST` | Fallback model list (comma-separated). Index 0 is default. | `qwen/qwen3-vl-8b-instruct,nvidia/nemotron-nano-12b-v2-vl` |
| `DISABLE_LOCAL_OCR` | If `true`, skips local PaddleOCR and forces Cloud VLM OCR | `false` |

---

### 3. Translation (TL) Configuration

Controls translation of extracted Japanese texts to target languages.

| Variable | Description | Recommended Default |
| :--- | :--- | :--- |
| `TL_MODEL_PROVIDER` | Cloud provider for translation (`openrouter`, `gemini`, `nvidia`, `openai`, `anthropic`, `ollama`, `lmstudio`) | `openrouter` |
| `TL_LLM_MODEL` | The default text model used for Cloud translation | `deepseek/deepseek-v4-pro` |
| `TL_LLM_MODEL_LIST` | Fallback model list (comma-separated). Index 0 is default. | `deepseek/deepseek-v4-pro,google/gemma-4-31b-it:free` |

---

### 4. Quality Assurance (QA) Configuration

Performs safety/formatting checks on the translations before final rendering.

| Variable | Description | Recommended Default |
| :--- | :--- | :--- |
| `QA_MODEL_PROVIDER` | Cloud provider for QA (`openrouter`, `gemini`, `nvidia`, `openai`, `anthropic`, `ollama`) | `openrouter` |
| `QA_LLM_MODEL` | The default model for text-only QA checks | `deepseek/deepseek-v4-flash` |
| `QA_LLM_MODEL_LIST` | Fallback text models (comma-separated) | `deepseek/deepseek-v4-flash` |
| `QA_VLM_MODEL` | The default vision-model for layout/rendering QA checks | `google/gemini-3.1-flash-lite` |
| `QA_VLM_MODEL_LIST` | Fallback vision models (comma-separated) | `google/gemini-3.1-flash-lite,google/gemma-4-26b-a4b-it:free` |
| `QA_VLM_MODEL_DEADLINE_S` | Seconds one vision-QA model gets (retries included) before the chain moves on. The global fallback for every model without an override | `55` |
| `QA_VLM_MODEL_DEADLINES` | Explicit per-model deadlines, JSON: `{"model/id": 120}` or, scoped to a provider, `{"openrouter": {"model/id": 95}}` (a provider-scoped entry wins). Use it for a model known to answer slowly rather than raising the global deadline | unset |
| `QA_VLM_ADAPTIVE_DEADLINES` | Opt-in. Five deadline misses in a row for one model raise its deadline by half, up to 180 s, for six hours; a timely reply resets the streak. 429 cooldowns, truncated replies and incompatible hosts never count. State is in Redis (`qa_deadline:*`) and is never needed for correctness | `false` |
| `QA_LATE_CALLS_MAX` | Extra deadline-bound vision calls the worker may run beyond one per concurrent job (`CONCURRENT_JOBS`), so calls left running past their deadline cannot pile up. With every slot taken, the next call is skipped (QA reason `late_backlog`) instead of starting another thread | `4` |
| `LLM_MAX_OUTPUT_TOKENS_CAP` | Ceiling on one call's output tokens, reasoning included, when a reasoning effort is set in Settings | `32000` |

> **Late usage.** A call abandoned at its deadline keeps running and may still be billed. Its reply is never applied; its usage is sent to `POST /api/internal/jobs/{id}/late-usage` under the call's immutable ID, which the backend also uses to deduplicate the on-time cost breakdown (`job_costs.call_id`, rows marked `late`). A late report the backend refuses or that fails three times is logged as `unreconciled call …` and kept in the Redis list `late_usage:unreconciled` (newest 1000) for reconciliation by hand. No missing charge is estimated.

> **QA mode** is not an environment variable. Choose it in **Settings** (`auto`, `vlm`, `hybrid`, `llm` or `none`), or per chapter or series, which beats the global value. `none` turns QA off: the job still runs and auto-passes every region without calling a model. With `auto` and both VLM and LLM models available, QA uses **`vlm`** (to save the extra calls of the two-step `hybrid` pipeline); choose `hybrid` explicitly if you want it.

---

### 5. Local Fallbacks

These are fallback runtimes used when cloud servers time out or rate-limit (429), or when running in 100% local mode.

* `DISABLE_LOCAL_LLM`: Set to `true` to completely disable local fallbacks (saves local CPU/GPU memory).
* `LOCAL_LLM_PROVIDER`: `ollama` or `lmstudio`.
* `LOCAL_LLM_ENDPOINT`: The URL of your local inference server (e.g. `http://host.docker.internal:11434/v1/chat/completions`).
* `LOCAL_LLM_MODEL`: Local LLM model tag (e.g. `gemma4:e4b`).
* `LOCAL_VLM_MODEL`: Local VLM model tag (e.g. `qwen2.5-vl-3b-instruct`).

---

### 6. Concurrency & Slot Allocation

The worker uses a **dual-slot concurrency model** to maximize throughput. Instead of a single job queue, jobs are classified as **heavy** (GPU-bound) or **light** (cloud API / fast local), and each type has its own concurrency slot.

This means a GPU-intensive OCR job and a cloud-only translation job can run **in parallel** on the same worker, instead of waiting for each other sequentially.

#### Queue Classification

| Slot Type | Queues | Why |
| :--- | :--- | :--- |
| **Heavy** | `panel-detection`, `ocr`, `qa-re-ocr`, `region-redo-ocr` | Use local GPU models (YOLO, PaddleOCR). Serialized by GPU locks — running 2+ heavy jobs simultaneously causes lock contention with no throughput gain. |
| **Light** | `layout`, `translation`, `render`, `qa`, `region-redo-tl` | Cloud API calls or fast local processing. I/O-bound, genuinely parallelizable. |

#### Environment Variables

| Variable | Description | Default |
| :--- | :--- | :--- |
| `CONCURRENT_WORKERS` | Total max concurrent jobs/pages (heavy + light combined). Alias: `CONCURRENT_JOBS` | `1` |
| `MAX_HEAVY_SLOTS` | Max concurrent heavy (GPU-bound) jobs | `1` |
| `MAX_LIGHT_SLOTS` | Max concurrent light (cloud/fast) jobs | `CONCURRENT_WORKERS - MAX_HEAVY_SLOTS` |
| `REUSE_IDLE_SLOTS` | When `true`, light jobs can use idle heavy slots for extra throughput. | `true` |

#### Default Slot Allocation

| `CONCURRENT_JOBS` | Heavy Slots | Light Slots | Effect |
| :--- | :--- | :--- | :--- |
| `2` | 1 | 1 | 1 OCR + 1 Translation in parallel |
| `3` | 1 | 2 | 1 OCR + 2 cloud jobs in parallel |
| `4` | 1 | 3 | 1 OCR + 3 cloud jobs in parallel |

> **Why default to 1 heavy slot?** Heavy jobs are serialized by the GPU lock (`acquire_lock("ocr")`). Even with 2 heavy slots, only one can use the GPU at a time — the second blocks on the lock. Increasing heavy slots only helps if you have multiple GPUs or run heavy jobs that don't all need the same lock.

#### How Dispatch Works

The backend's `WorkerDispatcherService` polls Redis queues every 2 seconds and dispatches jobs to workers via HTTP push. It dispatches heavy and light queues **independently**:

1. Try dispatching from heavy queues (in priority order)
2. **Independently**, try dispatching from light queues (in priority order)
3. If the heavy slot is full (worker returns 429), light dispatch still proceeds
4. If the light slot is full, heavy dispatch still proceeds

This ensures maximum parallelism — a full heavy slot never blocks light jobs and vice versa.

---

## 📋 Common Configurations

### Option A: 100% Cloud (Low Local Resources)

Ideal if you have a slow local computer but a valid OpenRouter API key. Fast and highly accurate.

```ini
# Providers
OCR_MODEL_PROVIDER=openrouter
TL_MODEL_PROVIDER=openrouter
QA_MODEL_PROVIDER=openrouter

# Models
OCR_VLM_MODEL=qwen/qwen3-vl-8b-instruct
TL_LLM_MODEL=deepseek/deepseek-v4-pro
QA_LLM_MODEL=deepseek/deepseek-v4-flash
QA_VLM_MODEL=google/gemini-3.1-flash-lite

# Disable local fallbacks to save RAM/GPU
DISABLE_LOCAL_LLM=true
DISABLE_LOCAL_OCR=true
```

---

### Option B: Hybrid (Recommended Balance)

Uses cloud services for high-quality translation and vision-QA, but falls back to local execution to save API costs or bypass rate limits.

```ini
# Providers
OCR_MODEL_PROVIDER=openrouter
TL_MODEL_PROVIDER=openrouter
QA_MODEL_PROVIDER=openrouter

# Models
OCR_VLM_MODEL=qwen/qwen3-vl-8b-instruct
TL_LLM_MODEL=deepseek/deepseek-v4-pro
QA_LLM_MODEL=deepseek/deepseek-v4-flash
QA_VLM_MODEL=google/gemini-3.1-flash-lite

# Enable Local Fallbacks
DISABLE_LOCAL_LLM=false
LOCAL_LLM_PROVIDER=ollama
LOCAL_LLM_ENDPOINT=http://host.docker.internal:11434/v1/chat/completions
LOCAL_LLM_MODEL=gemma4:e4b
LOCAL_VLM_MODEL=qwen2.5-vl-3b-instruct

# Keep Local OCR active det/rec fallback
DISABLE_LOCAL_OCR=false
```

---

### Option C: 100% Offline / Local-Only

No internet required. Everything runs locally on your machine via Ollama and PaddleOCR.

```ini
# Providers
OCR_MODEL_PROVIDER=local     # Strictly local PaddleOCR
TL_MODEL_PROVIDER=ollama      # Skips cloud tiers
QA_MODEL_PROVIDER=ollama      # Skips cloud tiers

# Local Config
DISABLE_LOCAL_LLM=false
LOCAL_LLM_PROVIDER=ollama
LOCAL_LLM_ENDPOINT=http://host.docker.internal:11434/v1/chat/completions
LOCAL_LLM_MODEL=gemma4:e4b
LOCAL_VLM_MODEL=qwen2.5-vl-3b-instruct

DISABLE_LOCAL_OCR=false
```

---

## 🚨 Troubleshooting

* **VLM OCR is too slow or times out**: If cloud VLM is failing, set `DISABLE_LOCAL_OCR=false` to fall back to the ultra-fast local PaddleOCR.
* **OpenRouter costs are high**: Set `TL_LLM_MODEL` to a `:free` model (e.g. `google/gemma-4-31b-it:free`) to run translation completely free of charge on OpenRouter.
* **Ollama Connection Refused inside Docker**: Ensure `LOCAL_LLM_ENDPOINT` uses `http://host.docker.internal:11434` instead of `localhost` so the Docker container can resolve the host machine.

## 🧬 Model Inheritance & Override Logic

The Manga Library uses a strict **Global -> Series -> Chapter** inheritance hierarchy for models, routing, and QA modes. This ensures minimal repetition while allowing fine-grained control when needed.

### Inheritance Hierarchy

1. **Global Settings (`system_settings`)**: The base settings for the entire application. Configured via the `SettingsModal.tsx`.
2. **Series Settings (`series`)**: Overrides that apply to all chapters within a specific series. Configured via `ModelOverridesAccordion.tsx` inside the Series dialog.
3. **Chapter Settings (`chapters`)**: The most granular overrides. Configured via `ModelOverridesAccordion.tsx` inside the Edit Chapter dialog.

### Resolution Logic (Backend & Frontend)

* **Backend Logic (`SeriesController.java`, `ChapterDto.java`)**:
  The backend performs the heavy lifting for resolving these overrides. When returning a `ChapterDto`, the backend computes `ResolvedModelSlot` (for OCR and Translation) and `ResolvedQaSlot` (for QA) which contain the effective values. It checks the Chapter first; if null, it checks the Series; if null, it falls back to the Global Setting.
* **Frontend Logic (`SeriesHeader.tsx`, `ChapterHeader.tsx`)**:
  The frontend uses the `resolveOverride` utility function to compute these on the fly for Series cards (which pull settings via context), or directly consumes the backend's `resolvedQa` slots for Chapters.

### Handling VLM vs LLM Capabilities

The application dynamically checks if a chosen provider supports Vision-Language Models (VLM) via `providerModelsMap` (`SettingsController.java`).

* **Smart QA Routing (`JobCoordinatorService.java`)**: If `qaMode` is `auto`, the backend intelligently prefers the VLM over the LLM. If the provider does not support a VLM, the backend falls back to using the configured LLM, ensuring the job doesn't fail.
* **Dynamic Frontend Filtering (`ModelOverridesAccordion.tsx`, `SeriesHeader.tsx`, `ChapterHeader.tsx`)**:
  * The UI uses the `qaVLM` capability key (not to be confused with `vlm`) to check if the current provider supports VLMs.
  * If a capability is missing, the dropdown is disabled, and the choice is forced to `"N/A"`.
  * When rendering the configuration chips in the `SeriesHeader` and `ChapterHeader`, the UI explicitly checks `qaVlmCapabilityMissing` and gracefully hides the `QA VLM` chip to prevent displaying inherited VLM models for a provider that doesn't support them.
