// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";
import type { ReactElement } from "react";

import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";
import { CLEAR_THEN_WRITE_MS } from "./alertQueue";
import type { ChannelLine } from "./alertQueue";

/** Which live-session channel a region carries: 3 is connection, 4 is alert. */
export type LiveChannel = 3 | 4;

/** What a channel region shows. */
export interface LiveChannelRegionProps {
  readonly channel: LiveChannel;
  readonly line: ChannelLine;
  /** Whether this copy takes new lines; an inactive one writes nothing, being hidden from a screen reader. */
  readonly active?: boolean;
}

// The lines some copy finished writing, shared by every copy of a channel: a dialog's copy and
// the page's take turns, and a line is said once, by whichever is active when its write lands.
const writtenLines = new WeakSet<ChannelLine>();

/**
 * A visually hidden live region for channel 3 or 4, mounted empty. Each new
 * line empties it and is written a moment later, so the same words twice are
 * two changes and both are spoken.
 */
export function LiveChannelRegion({ channel, line, active = true }: LiveChannelRegionProps): ReactElement {
  const [text, setText] = useState("");

  useEffect(() => {
    // `seq` 0 is the line before any write: there is nothing to say.
    if (!active || line.seq === 0 || writtenLines.has(line)) {
      return;
    }
    setText("");
    const timer = window.setTimeout(() => {
      writtenLines.add(line);
      setText(line.text);
    }, CLEAR_THEN_WRITE_MS);
    // A copy that goes inactive or unmounts inside the gap leaves the line unwritten, so the
    // copy that takes over says it; a newer line replaces a pending one the same way.
    return () => window.clearTimeout(timer);
  }, [line, active]);

  return (
    <div role={channel === 4 ? "alert" : "status"} data-channel={channel} style={visuallyHiddenStyle}>
      {text}
    </div>
  );
}
