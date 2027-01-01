// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

import { describe, expect, it } from "vitest";

/**
 * A form control's boundary is the only thing marking an empty field, so it
 * must clear 3:1 (WCAG 1.4.11). The `--border` hairline measures ~1.3:1 and is
 * for decorative dividers only. This walks every <input>/<select>/<textarea>,
 * follows its style object through `...spread`s and relative imports, and fails
 * if the resolved style draws its boundary with `--border`.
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

const isComponent = (path: string): boolean =>
  path.endsWith(".tsx") && !path.endsWith(".test.tsx");

// Native checkboxes draw their own boundary; honeypots are never shown.
const EXEMPT = new Set(["checkboxInputStyle", "honeypotStyle"]);

// The style expression: a named object, a conditional between named objects,
// or an inline literal (possibly spreading a named object).
const CONTROL_STYLE = /<(?:input|select|textarea)\b[^<]*?style=\{(\{[^}]*\}|[^}]*)\}/gs;

const styleNames = (expression: string): readonly string[] =>
  [...expression.matchAll(/\b(\w+Style)\b/g)].map((match) => match[1]);

const styleBody = (source: string, name: string): string | undefined =>
  new RegExp(`const ${name}: CSSProperties = \\{(.*?)\\n\\};`, "s").exec(source)?.[1];

/** The file `path` imports `name` from, when that is a file of this app. */
const importedFrom = (path: string, source: string, name: string): string | undefined => {
  const from = new RegExp(`import \\{[^}]*\\b${name}\\b[^}]*\\} from "(\\.[^"]+)"`).exec(source)?.[1];
  return from === undefined
    ? undefined
    : [".ts", ".tsx"].map((end) => join(dirname(path), from + end)).find((file) => existsSync(file));
};

/** Stands in for a style nobody could find, so that it fails the scan instead of passing it. */
const UNRESOLVED = "unresolved style:";

const resolvedStyle = (path: string, name: string, seen: Set<string> = new Set()): string => {
  const key = `${path}#${name}`;
  if (seen.has(key)) {
    return "";
  }
  seen.add(key);
  const source = readFileSync(path, "utf8");
  const body = styleBody(source, name);
  if (body === undefined) {
    const file = importedFrom(path, source, name);
    if (file !== undefined) {
      return resolvedStyle(file, name, seen);
    }
    // A spread of something else (a prop, a token group) has no constant to find.
    return name.endsWith("Style") ? `${UNRESOLVED} ${name}` : "";
  }
  const spreads = [...body.matchAll(/\.\.\.(\w+)/g)].map((match) => match[1]);
  return [body, ...spreads.map((spread) => resolvedStyle(path, spread, seen))].join("\n");
};

// Any quoting: a template literal choosing between tokens hides a hairline as
// well as a plain string does.
const HAIRLINE_BOUNDARY = /border[^:\n]*:[^,\n]*var\(--border\)/;

describe("the hairline-boundary pattern", () => {
  it.each([
    'border: "1px solid var(--border)",',
    "border: '1px solid var(--border)',",
    'borderColor: "var(--border)",',
    'border: `1px solid ${selected ? "var(--accent)" : "var(--border)"}`,',
  ])("catches %s", (planted) => {
    expect(HAIRLINE_BOUNDARY.test(planted)).toBe(true);
  });

  it.each(['border: "1px solid var(--control-border)",', 'borderRadius: "var(--rounded-md)",'])(
    "lets %s through",
    (allowed) => {
      expect(HAIRLINE_BOUNDARY.test(allowed)).toBe(false);
    },
  );
});

describe("form-control boundaries", () => {
  const files = walk(sourceRoot()).filter(isComponent);

  const controls = files.flatMap((path) => {
    const source = readFileSync(path, "utf8");
    return [...source.matchAll(CONTROL_STYLE)].flatMap((match) => {
      const expression = match[1];
      const at = path.slice(sourceRoot().length + 1);
      const names = styleNames(expression).filter((name) => !EXEMPT.has(name));
      if (styleNames(expression).some((name) => EXEMPT.has(name))) {
        return [];
      }
      const inline = expression.trimStart().startsWith("{")
        ? [{ path: at, name: "inline style", style: [expression, ...names.map((n) => resolvedStyle(path, n))].join("\n") }]
        : [];
      const named = expression.trimStart().startsWith("{")
        ? []
        : names.map((name) => ({ path: at, name, style: resolvedStyle(path, name) }));
      return [...inline, ...named];
    });
  });

  it("finds the app's styled form controls", () => {
    // A broken pattern would make the boundary check vacuously pass.
    expect(controls.length).toBeGreaterThan(15);
    expect(
      controls
        .filter((control) => control.style.includes(UNRESOLVED))
        .map((control) => `${control.path}: ${control.name}`),
    ).toEqual([]);
  });

  it("never draws a form-control boundary with the decorative hairline", () => {
    const offenders = controls
      .filter((control) => HAIRLINE_BOUNDARY.test(control.style))
      .map((control) => `${control.path}: ${control.name}`);

    expect([...new Set(offenders)]).toEqual([]);
  });
});
