import { defineConfig } from "@playwright/test";
import { BASE_URL } from "./tests/gate";

// Started by ../run-refusal-e2e.sh against the isolated validation stack; never against a real
// deployment. The scenarios share one stack and one mock router, so they run one at a time.
const evidence = process.env.GATE_EVIDENCE_DIR ?? "test-results/evidence";

export default defineConfig({
  testDir: "./tests",
  fullyParallel: false,
  workers: 1,
  retries: 0,
  timeout: 15 * 60 * 1000,
  expect: { timeout: 30_000 },
  outputDir: `${evidence}/playwright`,
  reporter: [["list"], ["html", { outputFolder: `${evidence}/report`, open: "never" }]],
  use: {
    // Trailing slash: the tests use relative paths ("api/...", "chapters/..."), resolved under /tlhub/.
    baseURL: BASE_URL,
    viewport: { width: 1440, height: 1000 },
    screenshot: "only-on-failure",
    trace: "off",
    // Fail an action on its own clock, so the failure keeps a page snapshot (a test timeout does not).
    actionTimeout: 30_000,
    navigationTimeout: 60_000,
  },
});
