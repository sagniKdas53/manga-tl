#!/usr/bin/env node
/**
 * Create the six retained A03 baseline chapters and capture their A04 browser outputs.
 *
 * This runner is intentionally limited to the fixed quality fixtures. It creates no
 * production data when used with the isolated dev Compose project and keeps every
 * chapter alive until the export pass has finished.
 */

const crypto = require("crypto");
const os = require("os");
const fs = require("fs");
const path = require("path");
const { execFileSync } = require("child_process");

const FIXTURES = [
  ["sample177", "corpus/samples/ja/sample177/source.jpg"],
  ["sample222", "corpus/samples/ja/sample222/source.png"],
  ["sample61", "corpus/samples/ja/sample61/source.jpg"],
  ["sample99", "corpus/samples/ja/sample99/source.jpg"],
  ["sample93", "corpus/samples/ja/sample93/source.png"],
  ["sample83", "corpus/samples/ja/sample83/source.jpg"],
];

const CONVENTIONAL_CONTROLS = [
  ["sample7", "corpus/samples/ja/sample7/source.jpeg"],
  ["sample139", "corpus/samples/ja/sample139/source.png"],
  ["sample39", "corpus/samples/ja/sample39/source.jpg"],
  ["sample47", "corpus/samples/ja/sample47/source.jpg"],
  ["sample123", "corpus/samples/ja/sample123/source.jpg"],
  ["sample134", "corpus/samples/ja/sample134/source.jpg"],
  ["sample150", "corpus/samples/ja/sample150/source.jpg"],
  ["sample172", "corpus/samples/ja/sample172/source.jpeg"],
  ["sample192", "corpus/samples/ko/sample192/source.jpg", "ko"],
  ["sample197", "corpus/samples/ko/sample197/source.png", "ko"],
  ["sample199", "corpus/samples/ko/sample199/source.png", "ko"],
  ["sample268", "corpus/gaps/pending/ko/sample268/source.jpg", "ko"],
  ["sample289", "corpus/gaps/pending/ko/sample289/source.jpg", "ko"],
  ["sample320", "corpus/gaps/pending/ko/sample320/source.jpg", "ko"],
  ["sample360", "corpus/gaps/pending/ko/sample360/source.jpg", "ko"],
  ["sample416", "corpus/gaps/pending/ko/sample416/source.jpg", "ko"],
  ["sample206", "corpus/samples/zh/sample206/source.png", "zh"],
  ["sample208", "corpus/samples/zh/sample208/source.png", "zh"],
  ["sample226", "corpus/samples/zh/sample226/source.jpg", "zh"],
  ["sample261", "corpus/samples/zh/sample261/source.png", "zh"],
  ["sample457", "corpus/gaps/pending/zh/sample457/source.jpg", "zh"],
  ["sample609", "corpus/gaps/pending/zh/sample609/source.jpg", "zh"],
  ["sample611", "corpus/gaps/pending/zh/sample611/source.jpg", "zh"],
  ["sample612", "corpus/gaps/pending/zh/sample612/source.jpg", "zh"],
  // 25th control, user decision 2026-09-19: curated zh balloon page with a human reference (AUDIT-R20 witness).
  ["sample641", "corpus/gaps/pending/zh/sample641/source.webp", "zh"],
];

const PIPELINE_TIMEOUT_MS = 30 * 60 * 1000;
const DOWNLOAD_TIMEOUT_MS = 3 * 60 * 1000;
const EXPORT_PNG = "Export Page (PNG)";
const EXPORT_ZIP = "Export Project (ZIP)";

// User decision 2026-09-17 (tracker realignment, decision 1): the deployment default is DeepSeek
// V4 Pro and quality runs use it too. The earlier Luna pin "to match Torii" refused the NSFW half
// (sample222) and the pipeline typeset the refusal; Torii with DeepSeek translated it fully.
const TL_MODEL = "deepseek/deepseek-v4-pro";
const PIPELINE_SETTINGS = {
  ocr: { provider: "local", models: { ja: "PP-OCRv6", ko: "PP-OCRv5", zh: "PP-OCRv6" } },
  translation: { provider: "openrouter", model: TL_MODEL, fallback_models: false },
  qa: { provider: "openrouter", llm_model: TL_MODEL, vlm_model: "google/gemini-3.1-flash-lite", mode: "auto" },
};

function parseArgs(argv) {
  const args = {
    base: "http://localhost:18081/tlhub",
    out: "",
    email: process.env.TLHUB_EMAIL || "",
    password: process.env.TLHUB_PASSWORD || "",
    register: false,
    headed: false,
    skipRendered: false,
    fixtures: [],
    pages: [],
  };
  for (let index = 2; index < argv.length; index++) {
    const value = argv[index];
    const next = () => argv[++index];
    switch (value) {
      case "--base": args.base = next(); break;
      case "--out": args.out = next(); break;
      case "--email": args.email = next(); break;
      case "--password": args.password = next(); break;
      case "--register": args.register = true; break;
      case "--headed": args.headed = true; break;
      case "--skip-rendered": args.skipRendered = true; break;
      case "--fixture": args.fixtures.push(next()); break;
      case "--page": {
        // name=path[:lang] — a named acceptance case that is not in the fixed lists (tracker
        // R2: the *19th Sept ch.1 p5* caption). Runs after any --fixture selection.
        const [name, rest] = next().split("=");
        const [sourcePath, language = "ja"] = (rest || "").split(":");
        if (!name || !sourcePath) throw new Error("--page expects name=path[:lang]");
        args.pages.push([name, sourcePath, language]);
        break;
      }
      case "-h":
      case "--help": args.help = true; break;
      default: throw new Error(`unknown argument: ${value}`);
    }
  }
  return args;
}

function sha256(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}


function gitHead(relativePath) {
  try {
    return execFileSync("git", ["-C", path.resolve(relativePath), "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  } catch {
    return "unavailable";
  }
}


function isolatedStackImages() {
  try {
    return JSON.parse(execFileSync(
      "docker",
      ["compose", "-f", "docker-compose.dev.yml", "images", "--format", "json"],
      { cwd: path.resolve("."), encoding: "utf8" },
    ));
  } catch (error) {
    return `unavailable: ${error.message}`;
  }
}
function observedPipelineSettings(snapshot) {
  return {
    source: "page-snapshot layer metadata",
    observed_layers: (snapshot.layers || []).map(({ layer }) => {
      const metadata = layer.metadataJson || {};
      const models = [];
      if (metadata.model || metadata.provider) models.push({ model: metadata.model, provider: metadata.provider });
      for (const stage of ["tl", "qa"]) {
        for (const call of metadata[stage]?.cost?.breakdown || []) {
          models.push({ stage, model: call.model_resolved || call.model, provider: call.provider, upstream_provider: call.upstream_provider });
        }
      }
      return { layer_type: layer.type, target_language: layer.targetLanguage, models };
    }),
  };
}

function providerUsage(snapshot) {
  const usage = { estimated_cost_usd: 0, prompt_tokens: 0, completion_tokens: 0, priced_calls: 0, unknown_calls: 0, qa_retries_used: 0 };
  for (const { layer } of snapshot.layers || []) {
    const metadata = layer.metadataJson || {};
    for (const stage of ["tl", "qa"]) {
      const stageMetadata = metadata[stage] || {};
      const cost = stageMetadata.cost || {};
      usage.qa_retries_used += stage === "qa" ? stageMetadata.retries_used || 0 : 0;
      for (const key of ["estimated_cost_usd", "prompt_tokens", "completion_tokens", "priced_calls", "unknown_calls"]) {
        const source = key === "estimated_cost_usd" ? "estimated_cost" : key;
        usage[key] += cost[source] || 0;
      }
    }
  }
  usage.estimated_cost_usd = Number(usage.estimated_cost_usd.toFixed(6));
  return usage;
}

async function captureRuntimeProvenance(page, browser, snapshot) {
  const fontObservation = await page.evaluate(() => ({
    registered: Array.from(document.fonts).map((font) => ({
      family: font.family, style: font.style, weight: font.weight, status: font.status,
    })),
    font_urls: performance.getEntriesByType("resource")
      .map((entry) => entry.name)
      .filter((url) => /\.(?:woff2?|ttf|otf)(?:[?#].*)?$/i.test(url)),
  }));
  const assets = [];
  for (const url of fontObservation.font_urls) {
    try {
      const response = await page.request.get(url);
      if (response.ok()) {
        const body = await response.body();
        assets.push({ url, sha256: sha256(body), bytes: body.length });
      } else {
        assets.push({ url, unavailable: `HTTP ${response.status()}` });
      }
    } catch (error) {
      assets.push({ url, unavailable: error.message });
    }
  }
  const registered = fontObservation.registered;
  const loaded = registered.filter((font) => font.status === "loaded");
  const effectiveFontAssets = assets.length
    ? assets
    : { status: `unavailable: no asset URL was observable for ${loaded.length} loaded faces`, observed_urls: [] };
  return {
    browser: { version: browser.version(), engine: "chromium" },
    host: { platform: process.platform, release: os.release(), arch: process.arch, cpu_model: os.cpus()[0]?.model || "unavailable" },
    revisions: { app: gitHead("."), worker: gitHead("worker"), corpus: gitHead("corpus") },
    execution_provider: process.env.G0_EXECUTION_PROVIDER || "unavailable: runner cannot infer worker execution provider",
    container_images: process.env.G0_CONTAINER_IMAGES_JSON ? JSON.parse(process.env.G0_CONTAINER_IMAGES_JSON) : isolatedStackImages(),
    requested_settings: PIPELINE_SETTINGS,
    requested_settings_sha256: sha256(Buffer.from(JSON.stringify(PIPELINE_SETTINGS))),
    resolved_settings: observedPipelineSettings(snapshot),
    provider_prompt_digest: "unavailable: provider prompt is not exposed by the application surface",
    remote_provider_internals: "unavailable: remote weights/internal provider state are not exposed; per-layer cost/tokens/retries are retained from page snapshot metadata",
    fonts: {
      registered_faces: registered,
      registered_face_count: registered.length,
      loaded_faces: loaded,
      loaded_face_count: loaded.length,
      effective_font_assets: effectiveFontAssets,
      final_fitted_font_data: "unknown: current editor surface does not expose measured final glyph fit",
    },
  };
}
function writeJson(file, value) {
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function loadChromium() {
  try {
    return require("playwright").chromium;
  } catch {
    throw new Error("playwright is required; install it with npm i -D playwright && npx playwright install chromium");
  }
}

async function requestJson(request, url, options = {}) {
  const response = await request.fetch(url, options);
  if (!response.ok()) {
    const detail = (await response.text()).replace(/\s+/g, " ").slice(0, 500);
    throw new Error(`${options.method || "GET"} ${url} failed with HTTP ${response.status()}${detail ? `: ${detail}` : ""}`);
  }
  return response.json();
}

async function registerFreshAccount(request, base) {
  const nonce = `${Date.now()}-${crypto.randomBytes(6).toString("hex")}`;
  const email = `quality-a03-${nonce}@test.local`;
  const password = crypto.randomBytes(24).toString("base64url");
  const result = await requestJson(request, `${base}/api/auth/register`, {
    method: "POST",
    // The backend refuses any registration after the first that names no role (AUDIT-T6, #211);
    // the first account becomes admin whatever is sent.
    data: { email, password, displayName: "Quality A03 Runner", role: "translator" },
  });
  if (!result.token) throw new Error("fresh account registration did not return a token");
  return { email, password, role: result.user?.role || result.role || "unknown" };
}

async function login(page, base, credentials) {
  await page.goto(`${base}/login`, { waitUntil: "domcontentloaded" });
  await page.getByLabel("Email Address").fill(credentials.email);
  await page.getByLabel("Password").fill(credentials.password);
  await Promise.all([
    page.waitForURL((url) => !url.pathname.endsWith("/login"), { timeout: 30_000 }),
    page.getByRole("button", { name: "Sign In" }).click(),
  ]);
}

async function tokenFor(page, base, credentials) {
  const response = await page.request.post(`${base}/api/auth/login`, {
    data: { email: credentials.email, password: credentials.password },
  });
  if (!response.ok()) throw new Error(`API login failed with HTTP ${response.status()}`);
  const payload = await response.json();
  if (!payload.token) throw new Error("API login did not return a token");
  return payload.token;
}

function auth(token) {
  return { Authorization: `Bearer ${token}` };
}

async function waitForPipeline(page, base, token, pageId, sample) {
  const deadline = Date.now() + PIPELINE_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const jobs = await requestJson(page.request, `${base}/api/jobs`, { headers: auth(token) });
    const active = jobs.jobs || [];
    const stopped = (job) => job.status === "FAILED" || job.status === "PAUSED";
    // Only this page's failures stop its capture. A FAILED job stays in the list for good, so one
    // stuck page used to block every later fixture (R7 run, 2026-09-27: sample61's QA).
    const failed = active.filter((job) => stopped(job) && job.pageId === pageId);
    if (failed.length) {
      throw new Error(`${sample}: pipeline stopped with ${failed.length} failed or paused job(s)`);
    }
    if (!active.some((job) => !stopped(job))) {
      return requestJson(page.request, `${base}/api/pages/${pageId}`, { headers: auth(token) });
    }
    await page.waitForTimeout(2_000);
  }
  throw new Error(`${sample}: pipeline did not become idle within ${PIPELINE_TIMEOUT_MS / 60_000} minutes`);
}

async function clickAndDownload(page, name, destination) {
  const button = page.getByRole("button", { name, exact: true });
  await button.waitFor({ state: "visible", timeout: 60_000 });
  const [download] = await Promise.all([
    page.waitForEvent("download", { timeout: DOWNLOAD_TIMEOUT_MS }),
    button.click(),
  ]);
  await download.saveAs(destination);
}

/**
 * Tracker R1: "Export Page (PNG)" hands out the page's current immutable render artifact, so the
 * export can only be captured once that render has finished. The pipeline's final-pass render is
 * queued after the QA callback that the runner treats as "pipeline complete", so wait for the
 * artifact here. A failed render is an error, not something to export around.
 */
async function waitForCurrentRender(request, base, token, pageId, timeoutMs = DOWNLOAD_TIMEOUT_MS) {
  const deadline = Date.now() + timeoutMs;
  let last = "";
  while (Date.now() < deadline) {
    const response = await request.fetch(`${base}/api/pages/${pageId}/rendered`, { headers: auth(token) });
    if (response.ok()) {
      return { status: "ready", sha256: sha256(await response.body()) };
    }
    if (response.status() === 409) {
      const body = await response.json().catch(() => ({}));
      if (body.status === "failed") {
        throw new Error(`page ${pageId}: current render (revision ${body.revision}) failed`);
      }
      last = `pending revision ${body.revision}`;
    } else {
      last = `HTTP ${response.status()}`;
    }
    await new Promise((resolve) => setTimeout(resolve, 2_000));
  }
  throw new Error(`page ${pageId}: current render not ready after ${timeoutMs} ms (${last})`);
}

async function captureExports(page, browser, base, token, record, out, skipRendered) {
  const exportStartedAt = new Date().toISOString();
  const sampleDir = path.join(out, "a04-exports", record.sample);
  fs.mkdirSync(sampleDir, { recursive: true });
  const currentRender = await waitForCurrentRender(page.request, base, token, record.page_id);
  await page.goto(`${base}/chapters/${record.chapter_id}/reader/1`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector('img[src*="/api/images/"]', { timeout: 60_000 });
  await page.getByRole("button", { name: EXPORT_ZIP, exact: true }).waitFor({ state: "visible", timeout: 60_000 });
  await page.waitForLoadState("networkidle").catch(() => {});
  await page.waitForTimeout(1_500);

  await page.screenshot({ path: path.join(sampleDir, "editor.png"), fullPage: true });
  await clickAndDownload(page, EXPORT_PNG, path.join(sampleDir, "export.png"));
  await clickAndDownload(page, EXPORT_ZIP, path.join(sampleDir, "project.zip"));
  if (!skipRendered) {
    // The Reader has no "Export Rendered PNG" button since R1: "Export Page (PNG)" is the render
    // artifact. Save the API copy, the bytes currentRender.sha256 names.
    const rendered = await page.request.fetch(`${base}/api/pages/${record.page_id}/rendered`, {
      headers: auth(token),
    });
    if (!rendered.ok()) throw new Error(`${record.sample}: rendered artifact HTTP ${rendered.status()}`);
    fs.writeFileSync(path.join(sampleDir, "rendered.png"), await rendered.body());
  }

  try {
    execFileSync("unzip", ["-o", "project.zip", "-d", "project"], { cwd: sampleDir, stdio: "ignore" });
  } catch {
    throw new Error(`${record.sample}: exported project ZIP could not be unpacked`);
  }

  const pageSnapshot = await requestJson(page.request, `${base}/api/pages/${record.page_id}`, { headers: auth(token) });
  const runtime = await captureRuntimeProvenance(page, browser, pageSnapshot);
  writeJson(path.join(sampleDir, "browser-fonts.json"), runtime.fonts);
  writeJson(path.join(sampleDir, "runtime-provenance.json"), runtime);
  writeJson(path.join(sampleDir, "page-snapshot.json"), pageSnapshot);
  return {
    started_at: exportStartedAt,
    completed_at: new Date().toISOString(),
    editor_png_sha256: sha256(fs.readFileSync(path.join(sampleDir, "editor.png"))),
    export_png_sha256: sha256(fs.readFileSync(path.join(sampleDir, "export.png"))),
    // R1 gate: the downloaded export is byte-identical to the current artifact the API served.
    current_render_png_sha256: currentRender.sha256,
    rendered_png_sha256: skipRendered ? null : sha256(fs.readFileSync(path.join(sampleDir, "rendered.png"))),
    rendered_png_status: skipRendered ? "not-requested" : "captured",
    project_zip_sha256: sha256(fs.readFileSync(path.join(sampleDir, "project.zip"))),
    registered_font_faces: runtime.fonts.registered_face_count,
    loaded_font_faces: runtime.fonts.loaded_face_count,
    effective_font_asset_count: Array.isArray(runtime.fonts.effective_font_assets)
      ? runtime.fonts.effective_font_assets.length
      : runtime.fonts.effective_font_assets.status,
    final_fitted_font_data: runtime.fonts.final_fitted_font_data,
  };
}

const USAGE = `
capture_quality_baseline.cjs — fresh A03 pipeline data plus A04 browser exports

  --out <dir>              run directory (required)
  --base <url>             isolated stack, default http://localhost:18081/tlhub
  --register               create an ephemeral translator account (the admin, on an empty
                           database). A translator can delete the test series only while
                           SELF_HOSTED_ADMIN is on (the default); otherwise an admin must
                           remove it. List each source page once: a repeat is deduplicated.
  --email <email>          existing account, or TLHUB_EMAIL
  --password <password>    existing account, or TLHUB_PASSWORD
  --headed                 show the browser
  --skip-rendered          omit the current-render artifact; use only for an OCR-stage run
  --fixture <sample>       run only this fixture or control (repeatable)
  --page <name=path[:lang]> add a named page outside the fixed lists (repeatable)
`;

(async () => {
  const args = parseArgs(process.argv);
  if (args.help) {
    console.log(USAGE);
    return;
  }
  if (!args.out) throw new Error(`missing --out\n${USAGE}`);
  if (!args.register && (!args.email || !args.password)) {
    throw new Error(`pass --register for a fresh isolated database, or supply credentials\n${USAGE}`);
  }

  const out = path.resolve(args.out);
  if (fs.existsSync(out) && fs.readdirSync(out).length) {
    throw new Error(`refusing non-empty run directory: ${out}`);
  }
  fs.mkdirSync(out, { recursive: true });
  const selected = args.fixtures.length
    ? [...FIXTURES, ...CONVENTIONAL_CONTROLS].filter(([sample]) => args.fixtures.includes(sample))
    : args.pages.length
      ? []
      : FIXTURES;
  if (args.fixtures.length && selected.length !== args.fixtures.length) {
    throw new Error(`unknown fixture: ${args.fixtures.join(", ")}`);
  }
  const fixtures = [...selected, ...args.pages];
  if (!fixtures.length) throw new Error("nothing to run");
  const chromium = loadChromium();
  const browser = await chromium.launch({ headless: !args.headed });
  const context = await browser.newContext({ viewport: { width: 1600, height: 1000 }, acceptDownloads: true });
  const page = await context.newPage();
  const manifest = {
    task: "A03/A04",
    schema_version: "quality-capture-provenance/v2",
    started_at: new Date().toISOString(),
    base: args.base,
    observation_tool_sha256: sha256(fs.readFileSync(__filename)),
    requested_settings: PIPELINE_SETTINGS,
    pages: [],
  };

  try {
    const credentials = args.register
      ? await registerFreshAccount(page.request, args.base)
      : { email: args.email, password: args.password, role: "existing" };
    console.log(`authenticated isolated runner account (role=${credentials.role})`);
    await login(page, args.base, credentials);
    const token = await tokenFor(page, args.base, credentials);

    const seriesByLanguage = new Map();

    for (let index = 0; index < fixtures.length; index++) {
      const [sample, sourceRelativePath, fixtureLanguage = "ja"] = fixtures[index];
      let seriesId = seriesByLanguage.get(fixtureLanguage);
      if (!seriesId) {
        const series = await requestJson(page.request, `${args.base}/api/series`, {
          method: "POST",
          headers: auth(token),
          data: {
            title: `A03 retained baselines ${fixtureLanguage} ${new Date().toISOString()}`,
            originalLanguage: fixtureLanguage,
            sourceLanguage: fixtureLanguage,
            targetLanguage: "en",
            readingDirection: "rightToLeft",
            ocrProvider: "local",
            ocrModel: "PP-OCRv6",
            tlProvider: "openrouter",
            tlModel: TL_MODEL,
            qaProvider: "openrouter",
            qaLlmModel: TL_MODEL,
            qaVlmModel: "google/gemini-3.1-flash-lite",
            qaMode: "auto",
            useFallbackModels: false,
          },
        });
        seriesId = series.id || series.seriesId;
        seriesByLanguage.set(fixtureLanguage, seriesId);
      }
      const sourcePath = path.resolve(sourceRelativePath);
      const source = fs.readFileSync(sourcePath);
      const chapter = await requestJson(page.request, `${args.base}/api/series/${seriesId}/chapters`, {
        method: "POST",
        headers: auth(token),
        data: {
          title: sample,
          chapterNumber: index + 1,
          ocrProvider: "local",
          ocrModel: "PP-OCRv6",
          tlProvider: "openrouter",
          tlModel: TL_MODEL,
          qaProvider: "openrouter",
          qaLlmModel: TL_MODEL,
          qaVlmModel: "google/gemini-3.1-flash-lite",
          qaMode: "auto",
          useContextMemory: true,
          useFallbackModels: false,
        },
      });
      const chapterId = chapter.id || chapter.chapterId;
      const pipelineStartedAt = new Date().toISOString();
      const upload = await requestJson(page.request, `${args.base}/api/images`, {
        method: "POST",
        headers: auth(token),
        multipart: {
          chapterId,
          pageNumber: "1",
          file: {
            name: path.basename(sourcePath),
            mimeType: sourcePath.endsWith(".png") ? "image/png" : "image/jpeg",
            buffer: source,
          },
        },
      });
      const record = {
        sample,
        source_path: sourceRelativePath,
        source_sha256: sha256(source),
        source_language: fixtureLanguage,
        series_id: seriesId,
        chapter_id: chapterId,
        page_id: upload.pageId,
        image_id: upload.imageId,
        pipeline: {
          started_at: pipelineStartedAt,
          outcome: "running",
          stage_outcomes: "unavailable: page API exposes final state, not per-stage provider timing/token/retry telemetry",
          provider_calls: "unavailable: runner has no provider accounting API",
        },
      };
      console.log(`${sample}: pipeline running`);
      record.page_snapshot = await waitForPipeline(page, args.base, token, record.page_id, sample);
      record.pipeline.completed_at = new Date().toISOString();
      record.pipeline.outcome = "completed";
      record.pipeline.stage_outcomes = observedPipelineSettings(record.page_snapshot);
      record.pipeline.provider_calls = providerUsage(record.page_snapshot);
      manifest.pages.push(record);
      writeJson(path.join(out, "a03-manifest.partial.json"), manifest);
      console.log(`${sample}: pipeline complete; capturing browser exports`);
      record.a04 = await captureExports(page, browser, args.base, token, record, out, args.skipRendered);
      writeJson(path.join(out, "a04-manifest.partial.json"), manifest);
    }
    manifest.finished_at = new Date().toISOString();
    writeJson(path.join(out, "manifest.json"), manifest);
    for (const name of ["a03-manifest.partial.json", "a04-manifest.partial.json"]) {
      fs.rmSync(path.join(out, name), { force: true });
    }
    console.log(`completed ${fixtures.length} retained baseline(s) and exports: ${out}`);
  } finally {
    await browser.close();
  }
})().catch((error) => {
  console.error(`QUALITY BASELINE FAILED: ${error.message}`);
  process.exit(1);
});
