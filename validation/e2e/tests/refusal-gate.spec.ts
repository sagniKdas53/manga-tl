/**
 * Browser release gate, refusal plan §8: the four §1 refusal traces through the real stack.
 *
 * For each case a fresh synthetic page is uploaded through the chapter page, and the real
 * pipeline runs it: panel detection, OCR (local text detection, the scripted OCR model), contextual
 * translation and the refusal ladder, render and hybrid QA. Every model answer comes from the
 * mock router; nothing here intercepts the app's API or writes a translation or QA row itself.
 * The assertions read the mock router's journal (what actually went on the wire) and the app's
 * durable state, then check the Queue and the Reader show the outcome.
 */
import { expect, test } from "@playwright/test";
import { writeFileSync } from "node:fs";
import {
  clearJournal,
  evidencePath,
  mockControl,
  mockJournal,
  saveEvidence,
  shape,
  translationCalls,
  type Journal,
} from "./gate";
import { F, Gate, P } from "./harness";

interface GateCase {
  name: string;
  alternates: string[];
  /** Expected translation calls in order; a nested list may arrive in either order. */
  trace: (string | string[])[];
  /** Final text per target, or null for a decline left open for review. */
  outcome: Record<string, string | null>;
}

const CASES: GateCase[] = [
  {
    name: "alternate-answers-both",
    alternates: [F],
    trace: [`${P} full A+B+C+D`, `${F} full B+C`],
    outcome: { A: "Line A", B: "Line B from F", C: "Line C from F", D: "Line D" },
  },
  {
    name: "alternate-answers-b-declines-c",
    alternates: [F],
    trace: [`${P} full A+B+C+D`, `${F} full B+C`, `${F} bare C`],
    outcome: { A: "Line A", B: "Line B from F", C: "Line C bare from F", D: "Line D" },
  },
  {
    name: "alternate-declines-both",
    alternates: [F],
    trace: [`${P} full A+B+C+D`, `${F} full B+C`, [`${F} bare B`, `${F} bare C`]],
    outcome: { A: "Line A", B: null, C: null, D: "Line D" },
  },
  {
    name: "no-eligible-alternate",
    alternates: [],
    trace: [`${P} full A+B+C+D`, [`${P} bare B`, `${P} bare C`]],
    outcome: { A: "Line A", B: "Line B bare from P", C: null, D: "Line D" },
  },
];

function flattenTrace(trace: GateCase["trace"]) {
  // Unordered groups compare as sorted runs, so either order passes.
  const out: string[] = [];
  for (const step of trace) out.push(...(Array.isArray(step) ? [...step].sort() : [step]));
  return out;
}

function observedTrace(journal: Journal, expected: GateCase["trace"]) {
  const calls = translationCalls(journal).map(shape);
  const out: string[] = [];
  let i = 0;
  for (const step of expected) {
    const width = Array.isArray(step) ? step.length : 1;
    const run = calls.slice(i, i + width);
    out.push(...(Array.isArray(step) ? run.sort() : run));
    i += width;
  }
  out.push(...calls.slice(i));
  return out;
}

let gate: Gate;
let chapterNumber = 0;

test.describe.configure({ mode: "serial" });

test.beforeAll(async () => {
  gate = await Gate.open("Refusal gate", "setup");
});

test.afterAll(async () => {
  await gate?.close();
});

for (const refusalFields of [true, false]) {
  for (const gateCase of CASES) {
    const label = `${gateCase.name} (refusal reasons ${refusalFields ? "on" : "off"})`;
    const dir = `${gateCase.name}-reasons-${refusalFields ? "on" : "off"}`;

    test(label, async ({ page }) => {
      const { api: request, app, session } = gate;
      chapterNumber += 1;
      await mockControl(request, { action: "load", file: "refusal-gate.json", case: gateCase.name });
      await clearJournal(request);
      const settings = await app.updateSettings({
        tlRefusalFallbackModels: gateCase.alternates,
        refusalFields,
      });
      saveEvidence(dir, "settings.json", {
        scenario: { file: "refusal-gate.json", case: gateCase.name },
        settings,
      });
      expect(settings.tlRefusalFallbackModels).toEqual(gateCase.alternates);
      expect(settings.refusalFields).toBe(refusalFields);

      // Upload through the chapter page, as a person would; a fresh image every case.
      const { chapterId, pageId, imageId } = await gate.uploadPage(page, chapterNumber, label, chapterNumber);

      const expectedCalls = flattenTrace(gateCase.trace).length;
      const leftover = await gate.waitForQuiet(imageId, expectedCalls);
      const journal = await mockJournal(request);
      const detail = await app.page(pageId);
      saveEvidence(dir, "journal.json", journal);
      saveEvidence(dir, "page.json", detail);
      saveEvidence(dir, "active-jobs.json", leftover);

      // Nothing unscripted reached the provider, and every scripted step was used.
      expect(journal.unexpected, "unexpected (unscripted) provider calls").toBe(0);
      expect(journal.exhausted, "fixture lists run past their end").toEqual([]);
      expect(journal.unconsumedRequired, "required fixtures never used").toEqual([]);

      // Translation requests, counted apart from OCR and QA, in the §1 order.
      expect(observedTrace(journal, gateCase.trace)).toEqual(flattenTrace(gateCase.trace));
      for (const call of translationCalls(journal)) {
        expect(call.refusalFields, "refusal fields asked for exactly when enabled").toBe(refusalFields);
      }
      // Hybrid QA ran, text and vision.
      expect(journal.requests.some((r) => r.task === "qa_text"), "text QA call").toBeTruthy();
      expect(journal.requests.some((r) => r.task === "qa_vision"), "vision QA call").toBeTruthy();

      // Durable state: each region's final text, and declines kept out of the text.
      const byTarget = await gate.regions(pageId);
      expect(Object.keys(byTarget).sort()).toEqual(["A", "B", "C", "D"]);
      for (const [target, text] of Object.entries(gateCase.outcome)) {
        const region = byTarget[target];
        if (text === null) {
          expect(region.translationFailed, `${target} stays declined`).toBe(true);
          expect(region.translatedText ?? "", `${target} has no decline in its text`).toBe("");
        } else {
          expect(region.translatedText, `${target} text`).toBe(text);
          expect(region.translationFailed ?? false, `${target} not failed`).toBe(false);
        }
      }

      // The final render.
      await gate.waitForRender(chapterId);
      const rendered = await request.get(`api/pages/${pageId}/rendered`, {
        headers: { Authorization: `Bearer ${session.token}` },
      });
      // "ready" is the render job's row; the user gets the artifact only if it downloads.
      expect(rendered.ok(), `rendered page: ${rendered.status()}`).toBeTruthy();
      const png = await rendered.body();
      expect(png.subarray(0, 8).toString("hex"), "rendered page is a PNG").toBe("89504e470d0a1a0a");
      writeFileSync(evidencePath(dir, "rendered.png"), png);

      // The Queue, and from it the Reader for a page with an open decline.
      const open = Object.values(gateCase.outcome).some((v) => v === null);
      if (!open) {
        await gate.openQueue(page, chapterId);
        await page.screenshot({ path: evidencePath(dir, "queue.png") });
      } else {
        await gate.openReaderFromQueue(page, chapterId, label, evidencePath(dir, "queue.png"));
        // With nothing selected the inspector's Review tab lists the page's issues, one per open
        // decline (its tab badge counts them).
        const openCount = Object.values(gateCase.outcome).filter((v) => v === null).length;
        const issues = await gate.reviewList(page, openCount);
        await page.screenshot({ path: evidencePath(dir, "reader.png") });
        // Select a declined bubble from the list (it has no element: nothing was translated), and
        // its card offers "Try another model", or says why it can't.
        await issues.first().click();
        await expect(page.getByText(/Try another model/).first()).toBeVisible();
        await page.screenshot({ path: evidencePath(dir, "inspector.png") });
      }
    });
  }
}
