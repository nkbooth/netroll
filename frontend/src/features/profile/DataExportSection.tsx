// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement } from "react";

import { exportUrl } from "./dataExportApi";
import {
  dividedSectionStyle,
  eyebrowStyle,
  hintStyle,
  rowStyle,
} from "./profileStyles";

// The non-destructive data-export action: an outlined link styled like the
// secondary buttons (a plain `<a download href>` needs no fetch/confirm), which
// the page puts before the destructive delete section (export first).
const downloadLinkStyle: CSSProperties = {
  display: "inline-block",
  padding: "var(--space-2) var(--space-4)",
  background: "transparent",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  textDecoration: "none",
  cursor: "pointer",
};

/** The account's data as one JSON download. */
export function DataExportSection(): ReactElement {
  return (
    <section style={dividedSectionStyle}>
      <h2 style={eyebrowStyle}>Download your data</h2>
      <p style={hintStyle}>
        Download everything NetRoll holds about you &mdash; your
        profile, callsign, favorites, the nets you own, and your own
        check-in history &mdash; as a JSON file.
      </p>
      <div style={rowStyle}>
        <a href={exportUrl()} download style={downloadLinkStyle}>
          Download your data
        </a>
      </div>
    </section>
  );
}
