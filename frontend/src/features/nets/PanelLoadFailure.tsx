// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import type { Problem } from "../auth/authApi";
import { errorStyle, secondaryButtonStyle } from "./netFormStyles";

/** A panel's failed read: the reason, and a way to read it again. */
export function PanelLoadFailure({
  problem,
  onRetry,
}: {
  problem: Problem | undefined;
  onRetry: () => void;
}): ReactElement {
  return (
    <div>
      <p role="alert" style={errorStyle}>
        {messageForProblem(problem)}
      </p>
      <button type="button" onClick={onRetry} style={secondaryButtonStyle}>
        Try again
      </button>
    </div>
  );
}
