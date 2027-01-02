/**
 * The gate's shared flow: one throwaway admin per run, a series per spec file, uploading a
 * synthetic page through the chapter page, waiting for the real pipeline to settle, and reaching
 * the Reader from the review list. Every step goes through the app as a person or the SPA would.
 */
import {
  expect,
  request as apiRequest,
  type APIRequestContext,
  type Page,
} from "@playwright/test";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import {
  App,
  BASE_URL,
  PAGES_DIR,
  evidencePath,
  mockJournal,
  saveEvidence,
  sleep,
  translationCalls,
  type Region,
  type Session,
} from "./gate";

export const P = "fixture/primary-p";
export const F = "fixture/alternate-f";
export const SOURCES: Record<string, string> = {
  A: "あいうえお",
  B: "かきくけこ",
  C: "さしすせそ",
  D: "たちつてと",
};

export const targetOf = (region: Region) =>
  Object.keys(SOURCES).find((t) => SOURCES[t] === (region.text ?? "").trim());

/** The settings every gate case starts from: the fixture models, hybrid QA, nothing local. */
export const FIXTURE_SETTINGS = {
  ocrProvider: "openrouter",
  ocrModel: "fixture/ocr",
  tlProvider: "openrouter",
  tlModel: P,
  qaProvider: "openrouter",
  qaLlmModel: P,
  qaVlmModel: P,
  qaMode: "hybrid",
  disableLocalOcr: true,
  disableLocalLlm: true,
  useFallbackModels: true,
};

const CREDENTIALS = join(process.env.GATE_RUN_DIR ?? tmpdir(), "gate-admin.json");

/** The run's admin: registered by the first spec file (the first account becomes admin), then
 * signed in by the rest. The credentials stay in the run directory, never in the evidence. */
async function adminSession(api: APIRequestContext): Promise<Session> {
  if (existsSync(CREDENTIALS)) {
    const { email, password } = JSON.parse(readFileSync(CREDENTIALS, "utf8"));
    const res = await api.post("api/auth/login", { data: { email, password } });
    expect(res.ok(), `login: ${res.status()} ${await res.text()}`).toBeTruthy();
    return (await res.json()) as Session;
  }
  const stamp = Date.now().toString(36);
  const email = `gate-${stamp}@gate.invalid`;
  const password = `gate-${stamp}-${Math.random().toString(36).slice(2)}`;
  const res = await api.post("api/auth/register", {
    data: { email, password, displayName: "Gate", role: "admin" },
  });
  expect(res.ok(), `register: ${res.status()} ${await res.text()}`).toBeTruthy();
  const session = (await res.json()) as Session;
  expect(session.role.toLowerCase()).toBe("admin");
  mkdirSync(dirname(CREDENTIALS), { recursive: true });
  writeFileSync(CREDENTIALS, JSON.stringify({ email, password }), { mode: 0o600 });
  return session;
}

export interface ListedPage {
  id: string;
  imageId: string;
  renderStatus: string;
  renderRevision: number;
}

/** The current page scene, as far as the gate reads it: what each region's owner draws. */
interface Scene {
  fragments?: { fragment_id: string; text: string }[];
  owners?: { owner_id: string; fragment_ids: string[] }[];
  objects?: { kind: string; owner_id: string | null; text?: string; visible?: boolean }[];
}

/** The page as the renderer was asked to draw it: revision, drawn text by fixture target, and the
 * rendered PNG's digest. */
export interface RenderedPage {
  revision: number;
  drawn: Record<string, string>;
  pngSha256: string;
}

export interface UploadedPage {
  chapterId: string;
  pageId: string;
  imageId: string;
}

export class Gate {
  private constructor(
    readonly api: APIRequestContext,
    readonly session: Session,
    readonly app: App,
    readonly seriesId: string,
  ) {}

  /** Sign in (registering the run's admin on first use), pin the fixture settings, and create
   * this spec file's series. */
  static async open(seriesTitle: string, evidenceDir: string): Promise<Gate> {
    // One API context per file: the app's REST calls and the mock router's journal.
    const api = await apiRequest.newContext({ baseURL: BASE_URL });
    const session = await adminSession(api);
    const app = new App(api, session);
    saveEvidence(evidenceDir, "settings.json", await app.updateSettings(FIXTURE_SETTINGS));
    const series = await app.send<{ id: string }>("POST", "series", {
      title: seriesTitle,
      readingDirection: "rightToLeft",
    });
    return new Gate(api, session, app, series.id);
  }

  async close() {
    await this.api.dispose();
  }

  async signIn(page: Page) {
    await page.addInitScript((user) => {
      window.localStorage.setItem("manga_user", JSON.stringify(user));
    }, this.session);
  }

  async chapterPages(chapterId: string): Promise<ListedPage[]> {
    const listed = await this.app.get<{ content?: ListedPage[] } | ListedPage[]>(
      `chapters/${chapterId}/pages`,
    );
    return Array.isArray(listed) ? listed : (listed.content ?? []);
  }

  /** A new chapter holding one fresh synthetic page, uploaded through the chapter page. */
  async uploadPage(page: Page, chapterNumber: number, title: string, variant: number): Promise<UploadedPage> {
    const chapter = await this.app.send<{ id: string }>("POST", `series/${this.seriesId}/chapters`, {
      chapterNumber,
      title,
    });
    await this.signIn(page);
    await page.goto(`chapters/${chapter.id}`);
    await page.locator("#file-upload").setInputFiles(join(PAGES_DIR, `page-${variant}.png`));
    let listed: ListedPage | undefined;
    await expect
      .poll(
        async () => {
          [listed] = await this.chapterPages(chapter.id);
          return listed ? 1 : 0;
        },
        { timeout: 60_000 },
      )
      .toBe(1);
    return { chapterId: chapter.id, pageId: listed!.id, imageId: listed!.imageId };
  }

  /** Wait until the image's work has gone quiet (no pending or running job) after at least
   * `minTranslations` translation calls reached the mock router (counting from journal entry
   * `sinceRequest`, so a later step can wait for its own calls without clearing the journal,
   * which would also reset the scenario's staged answers). */
  async waitForQuiet(imageId: string, minTranslations: number, sinceRequest = 0) {
    const deadline = Date.now() + Number(process.env.GATE_PIPELINE_TIMEOUT_S ?? 600) * 1000;
    let quietSince = 0;
    for (;;) {
      const { jobs } = await this.app.activeJobs();
      const mine = jobs.filter((j) => j.imageId === imageId);
      const running = mine.filter((j) => j.status === "PENDING" || j.status === "PROCESSING");
      const journal = await mockJournal(this.api);
      const recent = { ...journal, requests: journal.requests.slice(sinceRequest) };
      const enough = translationCalls(recent).length >= minTranslations;
      if (running.length === 0 && enough) {
        quietSince ||= Date.now();
        if (Date.now() - quietSince > 8000) return mine;
      } else {
        quietSince = 0;
      }
      if (Date.now() > deadline) {
        throw new Error(
          `work did not settle: ${JSON.stringify(mine)}; ${translationCalls(journal).length} translation calls`,
        );
      }
      await sleep(1500);
    }
  }

  async regions(pageId: string): Promise<Record<string, Region>> {
    const detail = await this.app.page(pageId);
    const out: Record<string, Region> = {};
    for (const region of detail.ocrRegions ?? []) {
      const target = targetOf(region);
      if (target) out[target] = region;
    }
    return out;
  }

  async waitForRender(chapterId: string) {
    await expect
      .poll(async () => (await this.chapterPages(chapterId))[0]?.renderStatus, { timeout: 120_000 })
      .toBe("ready");
  }

  /** What the current scene draws for each fixture target (by the owner's source fragment). */
  async drawnText(pageId: string): Promise<Record<string, string>> {
    const scene = await this.app.get<Scene>(`pages/${pageId}/scene`);
    const source = new Map((scene.fragments ?? []).map((f) => [f.fragment_id, f.text]));
    const targetOfOwner = new Map(
      (scene.owners ?? []).map((o) => [
        o.owner_id,
        Object.keys(SOURCES).find((t) => o.fragment_ids.some((id) => (source.get(id) ?? "").trim() === SOURCES[t])),
      ]),
    );
    const drawn: Record<string, string> = {};
    for (const object of scene.objects ?? []) {
      if (object.visible === false || object.text === undefined || !object.owner_id) continue;
      const target = targetOfOwner.get(object.owner_id);
      if (target) drawn[target] = object.text;
    }
    return drawn;
  }

  /**
   * The render matches the accepted layers (refusal plan §8): the current scene draws exactly the
   * text each region has settled on, and nothing for a region left open (its original shows); the
   * ready artifact is that scene's revision and downloads as a PNG. Saves the evidence.
   */
  async renderMatchesLayers(dir: string, chapterId: string, pageId: string): Promise<RenderedPage> {
    const regions = await this.regions(pageId);
    const expected: Record<string, string> = {};
    for (const [target, region] of Object.entries(regions)) {
      const text = (region.translatedText ?? "").trim();
      if (text) expected[target] = region.translatedText as string;
    }
    // The scene is rebuilt after an edit lands, so poll until it has caught up.
    await expect.poll(() => this.drawnText(pageId), { timeout: 60_000 }).toEqual(expected);
    await this.waitForRender(chapterId);
    const [listed] = await this.chapterPages(chapterId);
    const drawn = await this.drawnText(pageId);
    expect(drawn, "the scene did not move while the render settled").toEqual(expected);
    const rendered = await this.app.fetch(`pages/${pageId}/rendered?revision=${listed.renderRevision}`);
    expect(rendered.status(), "the ready render is the current revision's").toBe(200);
    const png = await rendered.body();
    expect(png.subarray(0, 8).toString("hex"), "rendered page is a PNG").toBe("89504e470d0a1a0a");
    const result = {
      revision: listed.renderRevision,
      drawn,
      pngSha256: createHash("sha256").update(png).digest("hex"),
    };
    saveEvidence(dir, `render-r${listed.renderRevision}.json`, { ...result, expected });
    writeFileSync(evidencePath(dir, `rendered-r${listed.renderRevision}.png`), png);
    return result;
  }

  /** Open the Queue drawer from the chapter page. */
  async openQueue(page: Page, chapterId: string) {
    await page.goto(`chapters/${chapterId}`);
    await page.getByRole("button", { name: "Queue Manager" }).click();
  }

  /**
   * Open the notification drawer's "Needs review" list, where pages with open declines are listed
   * (they left the Queue in #423). Returns once the server's list has arrived, so an assertion
   * that a row is absent cannot pass on a list that has not loaded.
   */
  async openReviewPages(page: Page, chapterId: string) {
    const listed = page.waitForResponse((r) => r.url().includes("/api/jobs/review-pages") && r.ok());
    await page.goto(`chapters/${chapterId}`);
    await page.getByRole("button", { name: "Notifications", exact: true }).click();
    await page.getByRole("tab", { name: /^Needs review/ }).click();
    await listed;
    await expect(page.getByRole("region", { name: "Needs review" })).toBeVisible();
  }

  /**
   * After a look at the Queue (screenshot only), open this chapter's page in the Reader from its
   * "Needs review" row.
   */
  async openReaderFromQueue(page: Page, chapterId: string, chapterTitle: string, queueShot?: string) {
    if (queueShot) {
      await this.openQueue(page, chapterId);
      await page.screenshot({ path: queueShot });
    }
    await this.openReviewPages(page, chapterId);
    // Earlier pages keep their open declines, so pick this chapter's row by its title.
    const escaped = chapterTitle.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const review = page.getByRole("button", {
      name: new RegExp(`^Open page 1 of .* · ${escaped} in Reader$`),
    });
    await expect(review).toBeVisible();
    await review.click();
    await expect(page).toHaveURL(/reader/);
    await page.waitForLoadState("networkidle");
  }

  /** The Reader inspector's Review tab, opened, and its list of the page's open issues. */
  async reviewList(page: Page, openCount: number) {
    await page.getByRole("tab", { name: new RegExp(`^Review\\s*${openCount || ""}$`) }).click();
    const issues = page.getByRole("list", { name: "Issues on this page" }).getByRole("button");
    await expect(issues).toHaveCount(openCount);
    return issues;
  }
}
