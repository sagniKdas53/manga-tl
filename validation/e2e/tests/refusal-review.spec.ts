/**
 * Browser release gate, refusal plan §8 items 2-4: what a person does with an open decline.
 *
 * Every redo case starts from the same page (scenario `refusal-redo.json`): P translates A and D,
 * declines B and C in context, and the alternate F declines both in context and bare, so B and C
 * are left open for review. From the real review list the page opens in the Reader, the declined bubble
 * is selected from the issue list (it has no element), and one redo runs from its card. The
 * assertions read what went on the wire (the mock router's journal) and the app's durable state.
 * After every redo the render must draw what the layers hold (`renderMatchesLayers`). One case
 * cuts a redo off at the output limit and checks the kept text, its history and the render do not
 * move. The last two drive the retry disclosure by keyboard at narrow width, and run two
 * same-kind redos from two tabs, one held at the mock, to show neither ends the other's wait.
 */
import { expect, test, type Page } from "@playwright/test";
import {
  clearJournal,
  evidencePath,
  mockControl,
  mockJournal,
  saveEvidence,
  shape,
  translationCalls,
  type Region,
} from "./gate";
import { F, Gate, P } from "./harness";

const SCENARIO = "refusal-redo.json";
// Page variants 1-16 belong to refusal-gate.spec.ts.
const VARIANT_BASE = 16;
const BASE_TRACE = [`${P} full A+B+C+D`, `${F} full B+C`, `${F} bare B`, `${F} bare C`];
const DECLINED = "Model declined this region";

let gate: Gate;
// Each test owns its page variants (a fresh image each, never deduplicated) and chapter numbers,
// so a retry or a restarted worker cannot reuse one.
const slot = (test: number, page = 0) => VARIANT_BASE + test * 2 + page;

test.beforeAll(async () => {
  gate = await Gate.open("Refusal review", "review-setup");
});

test.afterAll(async () => {
  await gate?.close();
});

const inspector = (page: Page) => page.getByRole("complementary", { name: "Inspector" });

/** Upload a fresh page under `scenarioCase` and wait for the pipeline to settle. */
async function uploadUnder(
  page: Page,
  scenarioCase: string,
  title: string,
  alternates: string[],
  variant: number,
  settings: Record<string, unknown> = {},
) {
  await mockControl(gate.api, { action: "load", file: SCENARIO, case: scenarioCase });
  await clearJournal(gate.api);
  await gate.app.updateSettings({
    tlRefusalFallbackModels: alternates,
    refusalFields: true,
    useFallbackModels: true,
    ...settings,
  });
  return gate.uploadPage(page, variant, title, variant);
}

/** The shared starting point: a page with B and C declined everywhere and open for review. */
async function pageWithOpenDeclines(
  page: Page,
  scenarioCase: string,
  title: string,
  dir: string,
  variant: number,
) {
  const uploaded = await uploadUnder(page, scenarioCase, title, [F], variant);
  await gate.waitForQuiet(uploaded.imageId, BASE_TRACE.length);
  const journal = await mockJournal(gate.api);
  saveEvidence(dir, "journal-initial.json", journal);
  const calls = translationCalls(journal).map(shape);
  expect([calls[0], calls[1], ...calls.slice(2).sort()]).toEqual(BASE_TRACE);
  const regions = await gate.regions(uploaded.pageId);
  expect(regions.B.translationFailed).toBe(true);
  expect(regions.C.translationFailed).toBe(true);
  await gate.waitForRender(uploaded.chapterId);
  return { ...uploaded, regions };
}

/** Open regions on a page by the server's review rows (0 when the page has none). */
async function openRegions(pageId: string): Promise<number> {
  const { reviewPages } = await gate.app.activeJobs();
  const rows = (Array.isArray(reviewPages) ? reviewPages : []) as { pageId: string; openRegions: number }[];
  return rows.find((r) => r.pageId === pageId)?.openRegions ?? 0;
}

async function selectIssue(page: Page, region: Region) {
  await page
    .getByRole("list", { name: "Issues on this page" })
    .getByRole("button", { name: `#${region.bubbleReadingOrder}: ${DECLINED}` })
    .click();
}

async function moreRetryOptions(page: Page) {
  const toggle = inspector(page).getByRole("button", { name: /^More retry options/ });
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
}

interface RedoCase {
  name: string;
  scenarioCase: string;
  run: (page: Page) => Promise<void>;
  /** The redo's translation calls, in order; every one must target C alone. */
  trace: string[];
  /** C's text afterwards, or null when it stays declined. */
  result: string | null;
}

const REDOS: RedoCase[] = [
  {
    name: "default redo",
    scenarioCase: "redo-default",
    run: (page) => inspector(page).getByRole("button", { name: "Redo translation", exact: true }).click(),
    trace: [`${P} full C`],
    result: "Line C redo",
  },
  {
    name: "bare redo (no context)",
    scenarioCase: "redo-bare",
    run: async (page) => {
      await moreRetryOptions(page);
      await inspector(page).getByRole("button", { name: "No context", exact: true }).click();
    },
    trace: [`${P} bare C`],
    result: "Line C bare redo",
  },
  {
    name: "alternate redo (try another model)",
    scenarioCase: "redo-alternate",
    run: (page) => inspector(page).getByRole("button", { name: "Try another model", exact: true }).click(),
    trace: [`${F} full C`, `${F} bare C`],
    result: "Line C redo from F",
  },
  {
    name: "combined redo (no context + fallback)",
    scenarioCase: "redo-combined",
    run: async (page) => {
      await moreRetryOptions(page);
      await inspector(page).getByRole("button", { name: "No context + fallback", exact: true }).click();
    },
    trace: [`${F} bare C`],
    result: null,
  },
];

for (const [index, redo] of REDOS.entries()) {
  test(`redo from the Reader: ${redo.name}`, async ({ page }) => {
    const dir = `review-${redo.scenarioCase}`;
    const title = `review ${redo.name}`;
    const { chapterId, pageId, imageId, regions: before } = await pageWithOpenDeclines(
      page,
      redo.scenarioCase,
      title,
      dir,
      slot(index),
    );

    await gate.openReaderFromQueue(page, chapterId, title);
    await gate.reviewList(page, 2);
    await selectIssue(page, before.C);
    await page.screenshot({ path: evidencePath(dir, "selected.png") });

    // Not cleared: clearing would also reset the scenario's staged answers. The redo's calls are
    // the journal entries after this point.
    const since = (await mockJournal(gate.api)).requests.length;
    const redoResponse = page.waitForResponse(
      (r) => r.url().includes(`/ocr-regions/${before.C.id}/redo`) && r.request().method() === "POST",
    );
    await redo.run(page);
    const response = await redoResponse;
    expect(response.ok(), `redo request: ${response.status()}`).toBeTruthy();
    saveEvidence(dir, "redo-request.json", {
      url: response.url().replace(/^.*\/api\//, "api/"),
      status: response.status(),
      body: await response.json().catch(() => null),
    });

    await gate.waitForQuiet(imageId, redo.trace.length, since);
    const journal = await mockJournal(gate.api);
    saveEvidence(dir, "journal-redo.json", journal);
    expect(journal.unexpected).toBe(0);
    expect(journal.exhausted).toEqual([]);
    // The wire: exactly the redo's requests, each for C alone.
    const redoCalls = translationCalls({ ...journal, requests: journal.requests.slice(since) });
    expect(redoCalls.map(shape)).toEqual(redo.trace);

    const after = await gate.regions(pageId);
    saveEvidence(dir, "regions-after.json", after);
    // Siblings are untouched.
    expect(after.A.translatedText).toBe(before.A.translatedText);
    expect(after.D.translatedText).toBe(before.D.translatedText);
    expect(after.B.translationFailed).toBe(true);
    expect(after.B.translatedText ?? "").toBe("");
    if (redo.result === null) {
      expect(after.C.translationFailed, "C stays declined").toBe(true);
      expect(after.C.translatedText ?? "", "no decline lands in C's text").toBe("");
    } else {
      expect(after.C.translatedText).toBe(redo.result);
      expect(after.C.translationFailed ?? false).toBe(false);
    }

    // The render draws what the layers now hold: C's new text, or still C's original.
    await gate.renderMatchesLayers(dir, chapterId, pageId);

    // After a reload the still-open declines are listed again, and only those.
    await page.reload();
    await page.waitForLoadState("networkidle");
    await gate.reviewList(page, redo.result === null ? 2 : 1);
    await page.screenshot({ path: evidencePath(dir, "after-reload.png") });
  });
}

test("a redo cut off at the output limit leaves the translation, its history and the render alone", async ({
  page,
}) => {
  const dir = "review-redo-truncated";
  const title = "review truncated redo";
  // Fallbacks off: B's decline goes to P bare and stays open, and the redo has no ordinary
  // alternate to fall to, so the wire is exactly one call.
  try {
    const uploaded = await uploadUnder(page, "redo-truncated", title, [], slot(10), { useFallbackModels: false });
    await gate.waitForQuiet(uploaded.imageId, 2);
    const initial = await mockJournal(gate.api);
    saveEvidence(dir, "journal-initial.json", initial);
    expect(translationCalls(initial).map(shape)).toEqual([`${P} full A+B+C+D`, `${P} bare B`]);
    const before = await gate.regions(uploaded.pageId);
    expect(before.C.translatedText).toBe("Line C");
    expect(before.B.translationFailed).toBe(true);
    const renderBefore = await gate.renderMatchesLayers(dir, uploaded.chapterId, uploaded.pageId);
    const elementOf = async (regionId: string) => {
      const detail = await gate.app.page(uploaded.pageId);
      const layers = (detail.layers ?? []) as { elements: { id: string; regionId: string | null }[] }[];
      const element = layers.flatMap((l) => l.elements).find((e) => e.regionId === regionId);
      expect(element, "C has a translation element").toBeTruthy();
      return element!.id;
    };
    const elementId = await elementOf(before.C.id);
    const historyBefore = await gate.app.get<unknown>(`layer-elements/${elementId}/history`);

    // The default redo, as the inspector sends it: no body, the type in the query.
    const since = initial.requests.length;
    const receipt = await gate.app.send<{ jobId: string }>("POST", `ocr-regions/${before.C.id}/redo?type=translation`, {});
    expect(receipt.jobId).toBeTruthy();
    await gate.waitForQuiet(uploaded.imageId, 1, since);
    const journal = await mockJournal(gate.api);
    saveEvidence(dir, "journal-redo.json", journal);
    expect(journal.unexpected).toBe(0);
    expect(journal.unconsumedRequired).toEqual([]);
    const redoRequests = journal.requests.slice(since);
    const redoCalls = translationCalls({ ...journal, requests: redoRequests });
    // One call, cut off, and nothing re-sent: a truncated reply is not retried on the same model.
    expect(redoCalls.map(shape)).toEqual([`${P} full C`]);
    expect(redoCalls[0].finish).toBe("length");

    const after = await gate.regions(uploaded.pageId);
    saveEvidence(dir, "regions-after.json", after);
    expect(after.C.translatedText, "the kept translation is untouched").toBe("Line C");
    expect(after.C.translationFailed ?? false, "a kept translation is not marked failed").toBe(false);
    expect(after.A.translatedText).toBe(before.A.translatedText);
    expect(after.D.translatedText).toBe(before.D.translatedText);
    expect(after.B.translationFailed).toBe(true);
    expect(await elementOf(before.C.id), "the element is the same one").toBe(elementId);
    expect(await gate.app.get<unknown>(`layer-elements/${elementId}/history`), "no history entry").toEqual(
      historyBefore,
    );
    // Nothing changed, so there is no new revision and the same pixels.
    const renderAfter = await gate.renderMatchesLayers(dir, uploaded.chapterId, uploaded.pageId);
    expect(renderAfter.revision).toBe(renderBefore.revision);
    expect(renderAfter.pngSha256).toBe(renderBefore.pngSha256);

    // The Reader lists only B: the failed redo did not open an issue on C.
    await gate.openReaderFromQueue(page, uploaded.chapterId, title);
    await gate.reviewList(page, 1);
    await page.screenshot({ path: evidencePath(dir, "reader.png") });
  } finally {
    await gate.app.updateSettings({ useFallbackModels: true });
  }
});

test("fallback off and an empty list each explain why, and send nothing", async ({ page }) => {
  const dir = "review-unavailable";
  const title = "review unavailable alternates";
  const { chapterId, regions } = await pageWithOpenDeclines(page, "open-declines", title, dir, slot(4));
  await clearJournal(gate.api);

  const cases = [
    {
      changes: { useFallbackModels: false },
      reason: "Use Fallback Models is off for this chapter.",
      shot: "fallbacks-off.png",
    },
    {
      changes: { useFallbackModels: true, tlRefusalFallbackModels: [] },
      reason: "No distinct fallback model is configured for this provider.",
      shot: "empty-list.png",
    },
  ];
  await gate.openReaderFromQueue(page, chapterId, title);
  for (const c of cases) {
    await gate.app.updateSettings(c.changes);
    await page.reload();
    await page.waitForLoadState("networkidle");
    await gate.reviewList(page, 2);
    await selectIssue(page, regions.C);
    const button = inspector(page).getByRole("button", { name: "Try another model", exact: true });
    await expect(button).toBeDisabled();
    await expect(inspector(page).getByText(`Try another model is unavailable: ${c.reason}`)).toBeVisible();
    await page.screenshot({ path: evidencePath(dir, c.shot) });
  }
  // A disabled control sends nothing: no alternate (or any translation) call went out.
  await page.waitForTimeout(3000);
  expect(translationCalls(await mockJournal(gate.api))).toEqual([]);
});

test("resolving the last open decline clears its review row without new work", async ({ page }) => {
  const dir = "review-resolve";
  const title = "review resolve last";
  const { chapterId, pageId, imageId, regions } = await pageWithOpenDeclines(
    page,
    "open-declines",
    title,
    dir,
    slot(5),
  );
  await clearJournal(gate.api);
  expect(await openRegions(pageId)).toBe(2);

  await gate.openReaderFromQueue(page, chapterId, title);
  await gate.reviewList(page, 2);
  for (const [target, remaining] of [
    ["B", 1],
    ["C", 0],
  ] as const) {
    await selectIssue(page, regions[target]);
    await inspector(page).getByRole("button", { name: "Keep original", exact: true }).click();
    // The server's count of open regions on this page (the review list's rows) drops.
    await expect.poll(() => openRegions(pageId), { timeout: 30_000 }).toBe(remaining);
    await page.reload();
    await page.waitForLoadState("networkidle");
    await gate.reviewList(page, remaining);
  }
  await page.screenshot({ path: evidencePath(dir, "all-settled.png") });

  // The review row for this page is gone, and resolving started no job and no call.
  await gate.openReviewPages(page, chapterId);
  await expect(page.getByRole("button", { name: new RegExp(`· ${title} in Reader$`) })).toHaveCount(0);
  await page.screenshot({ path: evidencePath(dir, "review-list.png") });
  const { jobs } = await gate.app.activeJobs();
  expect(jobs.filter((j) => j.imageId === imageId)).toEqual([]);
  expect(translationCalls(await mockJournal(gate.api))).toEqual([]);
});

test("a provider block on one page does not park the next clean page", async ({ page }) => {
  const dir = "review-blocked-then-clean";
  const first = await uploadUnder(page, "blocked-then-clean", "review blocked page", [F], slot(6));
  await gate.waitForQuiet(first.imageId, 1);
  let journal = await mockJournal(gate.api);
  saveEvidence(dir, "journal-blocked.json", journal);
  // The block stops the page's scope: one call, no alternate, no bare retries.
  expect(translationCalls(journal).map(shape)).toEqual([`${P} full A+B+C+D`]);
  expect(journal.unconsumedRequired).toEqual([]);
  const blocked = await gate.regions(first.pageId);
  saveEvidence(dir, "regions-blocked.json", blocked);
  for (const region of Object.values(blocked)) {
    expect(region.translationFailed).toBe(true);
    expect(region.translatedText ?? "").toBe("");
  }

  // The next page, uploaded straight after, is translated on the same provider.
  // The journal is not cleared: that would also re-arm the one-shot 403.
  const since = journal.requests.length;
  const second = await gate.uploadPage(page, slot(6, 1), "review clean page", slot(6, 1));
  await gate.waitForQuiet(second.imageId, 1, since);
  journal = await mockJournal(gate.api);
  saveEvidence(dir, "journal-clean.json", journal);
  const cleanCalls = translationCalls({ ...journal, requests: journal.requests.slice(since) });
  expect(cleanCalls.map(shape)).toEqual([`${P} full A+B+C+D`]);
  const clean = await gate.regions(second.pageId);
  for (const target of ["A", "B", "C", "D"]) {
    expect(clean[target].translatedText).toBe(`Line ${target}`);
  }
});

test("hybrid QA: a missing vision verdict fails incomplete and keeps the prepared edit", async ({ page }) => {
  const dir = "review-hybrid-missing-vision";
  const uploaded = await uploadUnder(page, "hybrid-missing-vision", "review hybrid missing vision", [], slot(7));
  await gate.waitForQuiet(uploaded.imageId, 1);
  await expect
    .poll(async () => (await mockJournal(gate.api)).requests.some((r) => r.task === "qa_vision"), { timeout: 120_000 })
    .toBe(true);
  await gate.waitForQuiet(uploaded.imageId, 1);
  const journal = await mockJournal(gate.api);
  saveEvidence(dir, "journal.json", journal);
  const tasks = journal.requests.map((r) => r.task);
  // Text QA, then the bound render is judged by vision QA (an image on the request).
  expect(tasks.indexOf("qa_text")).toBeGreaterThanOrEqual(0);
  expect(tasks.indexOf("qa_vision")).toBeGreaterThan(tasks.indexOf("qa_text"));
  expect(journal.requests.find((r) => r.task === "qa_vision")?.image).toBe(true);

  const regions = await gate.regions(uploaded.pageId);
  const { jobs } = await gate.app.activeJobs();
  saveEvidence(dir, "regions.json", regions);
  saveEvidence(dir, "active-jobs.json", jobs.filter((j) => j.imageId === uploaded.imageId));
  console.log(
    "hybrid missing vision:",
    JSON.stringify({
      qa: Object.fromEntries(Object.entries(regions).map(([t, r]) => [t, [r.qaStatus, r.translatedText]])),
      jobs: jobs.filter((j) => j.imageId === uploaded.imageId).map((j) => [j.type, j.status, j.error]),
    }),
  );
  // Without every vision verdict the QA job fails as incomplete. The prepared fix is a newer
  // revision, which gets its own QA run; that one is left without vision verdicts too, and its
  // text pass changes nothing more, so there is no third.
  const qaJobs = jobs.filter((j) => j.imageId === uploaded.imageId && j.type === "qa");
  expect(qaJobs.length).toBeGreaterThanOrEqual(1);
  expect(qaJobs.length).toBeLessThanOrEqual(2);
  for (const job of qaJobs) {
    expect(job.status).toBe("FAILED");
    expect(job.error ?? "").toMatch(/^QA incomplete/);
  }
  // ...and the text pass's prepared fix stays: nothing is undone.
  expect(regions.A.translatedText).toBe("Line A fixed");
  expect(regions.A.qaStatus).toBe("fixed");
});

test("the retry disclosure works by keyboard at narrow width", async ({ page }) => {
  const dir = "review-keyboard-narrow";
  const title = "review keyboard narrow";
  await page.setViewportSize({ width: 820, height: 1000 });
  const { chapterId, pageId, imageId, regions: before } = await pageWithOpenDeclines(
    page,
    "redo-bare",
    title,
    dir,
    slot(8),
  );

  await gate.openReaderFromQueue(page, chapterId, title);
  await gate.reviewList(page, 2);
  const issue = page
    .getByRole("list", { name: "Issues on this page" })
    .getByRole("button", { name: `#${before.C.bubbleReadingOrder}: ${DECLINED}` });
  await issue.focus();
  await page.keyboard.press("Enter");

  const toggle = inspector(page).getByRole("button", { name: /^More retry options/ });
  const noContext = inspector(page).getByRole("button", { name: "No context", exact: true });
  await toggle.focus();
  await expect(toggle).toBeFocused();
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  // Shut, the options are not in the tab order at all.
  await expect(noContext).toHaveCount(0);
  await page.keyboard.press("Enter");
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("Enter");
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await expect(noContext).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  // The group it controls is the one that opened, and Tab moves straight into it.
  const panelId = await toggle.getAttribute("aria-controls");
  await expect(page.locator(`[id="${panelId}"]`)).toBeVisible();
  await page.keyboard.press("Tab");
  await expect(noContext).toBeFocused();
  await expect(noContext).toBeInViewport();
  await page.screenshot({ path: evidencePath(dir, "disclosure-open.png") });

  const since = (await mockJournal(gate.api)).requests.length;
  const redoResponse = page.waitForResponse(
    (r) => r.url().includes(`/ocr-regions/${before.C.id}/redo`) && r.request().method() === "POST",
  );
  await page.keyboard.press("Enter");
  const response = await redoResponse;
  expect(response.ok(), `redo request: ${response.status()}`).toBeTruthy();
  expect(new URL(response.url()).searchParams.get("bareContext")).toBe("true");
  expect(new URL(response.url()).searchParams.get("startAtFallback")).toBeNull();

  await gate.waitForQuiet(imageId, 1, since);
  const journal = await mockJournal(gate.api);
  saveEvidence(dir, "journal-redo.json", journal);
  expect(journal.unexpected).toBe(0);
  const redoCalls = translationCalls({ ...journal, requests: journal.requests.slice(since) });
  expect(redoCalls.map(shape)).toEqual([`${P} bare C`]);
  const after = await gate.regions(pageId);
  expect(after.C.translatedText).toBe("Line C bare redo");
  await gate.reviewList(page, 1);
  await page.screenshot({ path: evidencePath(dir, "after-redo.png") });
});

test("two same-kind redos from different tabs each wait for their own job", async ({ page }) => {
  const dir = "review-two-tabs";
  const title = "review two tabs";
  const { chapterId, pageId, imageId, regions: before } = await pageWithOpenDeclines(
    page,
    "two-tabs",
    title,
    dir,
    slot(9),
  );
  const since = (await mockJournal(gate.api)).requests.length;
  const pending = (tab: Page, region: Region) =>
    // The pending line itself, not the issue card's own status box that holds it.
    inspector(tab).getByText(new RegExp(`^Redoing translation on #${region.bubbleReadingOrder}…$`));
  const redoOf = (tab: Page, region: Region) =>
    tab.waitForResponse((r) => r.url().includes(`/ocr-regions/${region.id}/redo`) && r.request().method() === "POST");
  const redoButton = (tab: Page) => inspector(tab).getByRole("button", { name: "Redo translation", exact: true });
  const redoCalls = async () => {
    const journal = await mockJournal(gate.api);
    return translationCalls({ ...journal, requests: journal.requests.slice(since) }).map(shape);
  };

  // Both tabs are on the page with their bubble selected before either redo starts.
  await gate.openReaderFromQueue(page, chapterId, title);
  await gate.reviewList(page, 2);
  await selectIssue(page, before.B);
  const second = await page.context().newPage();
  try {
    await second.goto(page.url());
    await second.waitForLoadState("networkidle");
    await gate.reviewList(second, 2);
    await selectIssue(second, before.C);

    // Tab 1 redoes B; the model's answer is held, so its job stays running.
    const firstPost = redoOf(page, before.B);
    await redoButton(page).click();
    const first = await (await firstPost).json();
    await expect(pending(page, before.B)).toBeVisible();
    await expect.poll(redoCalls, { timeout: 60_000 }).toEqual([`${P} full B`]);

    // Tab 2, same page, redoes C the same way; nothing holds it.
    const secondPost = redoOf(second, before.C);
    await redoButton(second).click();
    const secondBody = await (await secondPost).json();
    expect(secondBody.jobId, "each redo has its own job").not.toBe(first.jobId);

    // C's job finishes and tab 2's wait ends; tab 1 is still waiting on B's.
    await expect(pending(second, before.C)).toHaveCount(0, { timeout: 60_000 });
    await expect.poll(async () => (await gate.regions(pageId)).C.translatedText, { timeout: 30_000 }).toBe("Line C redo");
    await page.waitForTimeout(3000);
    await expect(pending(page, before.B), "C's completion does not end B's wait").toBeVisible();
    await page.screenshot({ path: evidencePath(dir, "tab1-still-waiting.png") });
    await second.screenshot({ path: evidencePath(dir, "tab2-done.png") });
    const receipt = await gate.app.get<{ status: string }>(`jobs/${first.jobId}`);
    expect(receipt.status, "B's job is still running").not.toBe("COMPLETED");

    // Release B: now tab 1's wait ends too.
    await mockControl(gate.api, { action: "release", event: "release-b" });
    await expect(pending(page, before.B)).toHaveCount(0, { timeout: 60_000 });
    await gate.waitForQuiet(imageId, 2, since);
    const journal = await mockJournal(gate.api);
    saveEvidence(dir, "journal-redo.json", journal);
    expect(journal.unexpected).toBe(0);
    expect(journal.unconsumedRequired).toEqual([]);
    const held = journal.requests.slice(since).find((r) => r.held === "release-b");
    expect(held?.released, "B's reply was released by the gate, not by the hold timeout").toBe(true);
    expect(await redoCalls()).toEqual([`${P} full B`, `${P} full C`]);
    const after = await gate.regions(pageId);
    saveEvidence(dir, "regions-after.json", after);
    expect(after.B.translatedText).toBe("Line B redo");
    expect(after.C.translatedText).toBe("Line C redo");
    expect(after.A.translatedText).toBe(before.A.translatedText);
    expect(after.D.translatedText).toBe(before.D.translatedText);
  } finally {
    await second.close();
  }
});
