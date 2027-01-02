// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { Page } from "@playwright/test";

/**
 * The WCAG 2.1 A/AA rule ids axe reports against the element `selector`
 * names, less anything `exclude` names, in the real browser. Every console
 * spec runs its axe pass through here, so the rule set cannot drift between
 * them.
 */
export async function axeViolations(page: Page, selector: string, exclude: readonly string[] = []): Promise<string[]> {
  await page.addScriptTag({ path: "node_modules/axe-core/axe.min.js" });
  return page.evaluate(async ({ scope, skipped }) => {
    const axe = (window as unknown as {
      axe: { run: (context: unknown, options: unknown) => Promise<{ violations: { id: string }[] }> };
    }).axe;
    const context = { include: [scope], exclude: skipped.map((name) => [name]) };
    const result = await axe.run(context, {
      runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"] },
      // On by default since axe 4.14. Passing it renames controls that screen reader users know,
      // which is a design decision and not part of an update.
      rules: { "label-content-name-mismatch": { enabled: false } },
    });
    return result.violations.map((violation) => violation.id);
  }, { scope: selector, skipped: [...exclude] });
}
