/**
 * Helpers for the refusal gate: the app's own REST API (the same calls the SPA makes, never
 * intercepted), the mock router's control surface and journal, and evidence files.
 */
import { expect, type APIRequestContext } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const BASE_URL = `${(process.env.GATE_BASE_URL ?? "http://127.0.0.1:18098/tlhub").replace(/\/$/, "")}/`;
export const MOCK_URL = process.env.GATE_MOCK_URL ?? "http://127.0.0.1:18099";
export const EVIDENCE_DIR = process.env.GATE_EVIDENCE_DIR ?? "test-results/evidence";
export const PAGES_DIR = process.env.GATE_PAGES_DIR ?? "../.runs/pages";

export interface Session {
  token: string;
  id: string;
  email: string;
  displayName: string;
  role: string;
}

export interface JournalEntry {
  model: string;
  task: string;
  targets: string[];
  context: "full" | "bare";
  image: boolean;
  refusalFields: boolean;
  status?: number;
  unexpected?: boolean;
  outcomes?: Record<string, string>;
}

export interface Journal {
  requests: JournalEntry[];
  unexpected: number;
  exhausted: unknown[];
  unconsumedRequired: unknown[];
}

export interface Region {
  id: string;
  text: string | null;
  translatedText: string | null;
  translationFailed: boolean | null;
  translationFailureReason: string | null;
  qaStatus: string | null;
  bboxX: number;
  bboxY: number;
  bboxW: number;
  bboxH: number;
}

export function saveEvidence(caseDir: string, name: string, data: unknown) {
  const dir = join(EVIDENCE_DIR, caseDir);
  mkdirSync(dir, { recursive: true });
  writeFileSync(
    join(dir, name),
    typeof data === "string" ? data : JSON.stringify(data, null, 2),
  );
}

export function evidencePath(caseDir: string, name: string) {
  const dir = join(EVIDENCE_DIR, caseDir);
  mkdirSync(dir, { recursive: true });
  return join(dir, name);
}

export class App {
  constructor(
    private readonly request: APIRequestContext,
    private readonly session: Session,
  ) {}

  private headers() {
    return { Authorization: `Bearer ${this.session.token}` };
  }

  async get<T>(path: string): Promise<T> {
    const res = await this.request.get(`api/${path}`, { headers: this.headers() });
    expect(res.ok(), `GET ${path}: ${res.status()} ${await res.text()}`).toBeTruthy();
    return (await res.json()) as T;
  }

  async send<T>(method: "POST" | "PUT", path: string, data: unknown): Promise<T> {
    const res = await this.request.fetch(`api/${path}`, {
      method,
      headers: this.headers(),
      data,
    });
    expect(res.ok(), `${method} ${path}: ${res.status()} ${await res.text()}`).toBeTruthy();
    const body = await res.text();
    return (body ? JSON.parse(body) : {}) as T;
  }

  /** Read the global settings, apply `changes`, save them back whole (the PUT takes the DTO). */
  async updateSettings(changes: Record<string, unknown>) {
    const current = await this.get<Record<string, unknown>>("settings");
    const next = { ...current, ...changes };
    await this.send("PUT", "settings", next);
    return this.get<Record<string, unknown>>("settings");
  }

  async page(pageId: string) {
    return this.get<{ ocrRegions?: Region[]; renderStatus?: string } & Record<string, unknown>>(
      `pages/${pageId}`,
    );
  }

  async activeJobs() {
    return this.get<{
      jobs: { id: string; type: string; status: string; imageId: string | null; error: string | null }[];
      reviewPages: unknown;
    }>("jobs");
  }
}

/** Register the run's throwaway admin (the first account on a fresh stack becomes admin). */
export async function registerAdmin(request: APIRequestContext): Promise<Session> {
  const stamp = Date.now().toString(36);
  const res = await request.post("api/auth/register", {
    data: {
      email: `gate-${stamp}@gate.invalid`,
      password: `gate-${stamp}-${Math.random().toString(36).slice(2)}`,
      displayName: "Gate",
      role: "admin",
    },
  });
  expect(res.ok(), `register: ${res.status()} ${await res.text()}`).toBeTruthy();
  const session = (await res.json()) as Session;
  expect(session.role.toLowerCase()).toBe("admin");
  return session;
}

export async function mockControl(request: APIRequestContext, body: unknown) {
  const res = await request.post(`${MOCK_URL}/__control`, { data: body });
  expect(res.ok(), `mock control: ${res.status()} ${await res.text()}`).toBeTruthy();
}

export async function mockJournal(request: APIRequestContext): Promise<Journal> {
  const res = await request.get(`${MOCK_URL}/__requests`);
  expect(res.ok()).toBeTruthy();
  return (await res.json()) as Journal;
}

export async function clearJournal(request: APIRequestContext) {
  const res = await request.delete(`${MOCK_URL}/__requests`);
  expect(res.ok()).toBeTruthy();
}

export function translationCalls(journal: Journal) {
  return journal.requests.filter((r) => r.task === "translate");
}

/** One call's shape for comparing traces: model, context and the sorted fixture targets. */
export function shape(entry: Pick<JournalEntry, "model" | "context" | "targets">) {
  return `${entry.model} ${entry.context} ${[...entry.targets].sort().join("+")}`;
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
