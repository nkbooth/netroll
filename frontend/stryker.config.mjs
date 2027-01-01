// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// Stryker mutation testing over the Vitest suite. Scope every run to the files a change
// touched: `npx --no-install stryker run --mutate "src/a.ts,src/b.tsx"`.

/** @type {import('@stryker-mutator/api/core').PartialStrykerOptions} */
export default {
  testRunner: 'vitest',
  // No typescript checker: `npm run build` already gates types, and the checker multiplies
  // the run time by type-checking every mutant.
  reporters: ['clear-text', 'progress', 'html', 'json'],
  htmlReporter: { fileName: 'reports/mutation/mutation.html' },
  jsonReporter: { fileName: 'reports/mutation/mutation.json' },
  tempDirName: '.stryker-tmp',
  // In place, not in a sandbox copy: parity and token tests read fixtures and templates under
  // ../backend by a path relative to the checkout, which a copy under .stryker-tmp breaks.
  // Stryker restores the files when the run ends or is interrupted; start from a clean
  // `git status -- src` so a restore can be checked.
  inPlace: true,
}
