// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

import { describe, expect, it } from "vitest";

/**
 * Labels are sentence case, and radio data (bands, callsigns, grids,
 * frequencies) keeps its own case: an uppercased header turns the band "2m"
 * into "2M", which names a different thing. So no source may apply a case
 * transform; `textTransform: "none"` (a reset) is the only value allowed.
 */

const sourceRoot = (): string => {
  const testPath = expect.getState().testPath;
  if (!testPath) {
    throw new Error("vitest testPath unavailable — cannot locate src/");
  }
  return resolve(dirname(testPath), "..", "..");
};

const walk = (dir: string): readonly string[] =>
  readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    return entry.isDirectory() ? walk(path) : [path];
  });

const isSource = (path: string): boolean =>
  /\.(m?[jt]sx?|css)$/.test(path) && !/\.test\.tsx?$/.test(path);

// The value may sit behind a quoted key or a conditional, and small caps
// mangle "2m" exactly as uppercase does.
const CASE_TRANSFORM = new RegExp(
  [
    String.raw`text-?transform["']?\s*:[^;,\n}]*?\b(?:uppercase|lowercase|capitalize)\b`,
    String.raw`font-?variant(?:-?caps)?["']?\s*:[^;,\n}]*?(?:small-caps|petite-caps|unicase|titling-caps)`,
  ].join("|"),
  "gi",
);

describe("the case-transform pattern", () => {
  const caught = (source: string): boolean => [...source.matchAll(CASE_TRANSFORM)].length > 0;

  it.each([
    'textTransform: "uppercase",',
    "text-transform: capitalize;",
    '"textTransform": "lowercase",',
    'textTransform: compact ? "uppercase" : "none",',
    "font-variant: small-caps;",
    'fontVariantCaps: "all-small-caps",',
    'fontVariant: "all-petite-caps",',
  ])("catches %s", (planted) => {
    expect(caught(planted)).toBe(true);
  });

  it.each(['textTransform: "none",', "text-transform: none;", 'fontVariant: "tabular-nums",'])(
    "lets the reset or a non-case variant %s through",
    (allowed) => {
      expect(caught(allowed)).toBe(false);
    },
  );
});

describe("case transforms", () => {
  const files = walk(sourceRoot()).filter(isSource);

  it("scans a non-trivial slice of the app", () => {
    expect(files.length).toBeGreaterThan(50);
  });

  it("applies no case transform anywhere in the app", () => {
    const offenders = files.flatMap((path) =>
      [...readFileSync(path, "utf8").matchAll(CASE_TRANSFORM)].map(
        (match) => `${path.slice(sourceRoot().length + 1)}: ${match[0]}`,
      ),
    );

    expect(offenders).toEqual([]);
  });
});
