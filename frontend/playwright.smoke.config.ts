// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { defineConfig, devices } from "@playwright/test";

const baseURL = process.env.SMOKE_BASE_URL;
if (baseURL === undefined || process.env.SMOKE_MAILPIT_URL === undefined) {
  throw new Error("SMOKE_BASE_URL and SMOKE_MAILPIT_URL must name a running stack; scripts/smoke.sh starts one");
}

/**
 * The lane with no mocked transport: a real browser against the release image,
 * its Postgres and Mailpit, which `scripts/smoke.sh` or CI's `deploy-smoke` job
 * has already started. `playwright.config.ts` is the mocked lane.
 */
export default defineConfig({
  testDir: "./e2e-smoke",
  // One level down: Playwright empties the directory first, and must not take
  // the mocked lane's results, or the mount point scripts/smoke.sh gives it.
  outputDir: "./test-results/smoke",
  forbidOnly: !!process.env.CI,
  // A retry would hide a flake in a required check, and could not pass anyway:
  // the first try has already reserved the callsign.
  retries: 0,
  reporter: "list",
  timeout: 60_000,
  expect: { timeout: 10_000 },
  use: {
    baseURL,
    // Without limits of their own, one wrong selector or one navigation that
    // never comes waits out the whole test, and the failure names no cause.
    actionTimeout: 8_000,
    navigationTimeout: 15_000,
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
});
