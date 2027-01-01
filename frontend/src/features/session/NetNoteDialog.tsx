// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useId, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { ProblemError } from "../auth/authApi";
import type { Problem } from "../auth/authApi";
import { tokens } from "../../ui/tokens/tokens";
import { setNetNote } from "./sessionApi";
import type { SessionSummaryBody } from "./sessionWire";
import type { ChannelLine } from "./alertQueue";
import { LiveChannelRegion } from "./LiveChannelRegion";

/**
 * The net note dialog, opened by Net note… in the magic bar or the Session
 * menu: the session-scoped running note, edited in a modal one level deep.
 * Logger and above server-side (`AnnotateSession`).
 */

/** Props. */
export interface NetNoteDialogProps {
  readonly sessionId: string;
  /** The current folded net-level note, or `null`. Seeds the textarea. */
  readonly netNote: string | null;
  /** Invoked with the summary once the note saves; the dialog then closes. */
  readonly onSaved: (summary: SessionSummaryBody) => void;
  /** The dialog closes: saved, cancelled or dismissed. */
  readonly onClose: () => void;
  /** The page's alert line: while open, this dialog carries channel 4, not the page it hides. */
  readonly alertLine?: ChannelLine;
  /** Whether the dialog holds a draft that differs from the saved note, each time that changes. */
  readonly onDraftChange?: (hasDraft: boolean) => void;
}

const FOCUSABLE = "textarea, button:not([disabled])";

const backdropStyle: CSSProperties = {
  position: "fixed",
  inset: 0,
  background: "var(--modal-backdrop)",
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  padding: "var(--space-4)",
  zIndex: 1000,
};

const dialogStyle: CSSProperties = {
  width: "100%",
  maxWidth: "480px",
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-2)",
  padding: "var(--space-4)",
  background: "var(--surface)",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-modal)",
};

const titleStyle: CSSProperties = { margin: 0, fontSize: "16px", fontWeight: 700 };

const labelStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  color: "var(--text-muted)",
};

const textareaStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-2)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  minHeight: "5em",
  resize: "vertical",
};

const buttonStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-4)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  cursor: "pointer",
};

const errorStyle: CSSProperties = { color: "var(--sync-text)", margin: 0 };

/** The net note dialog. */
export function NetNoteDialog({
  sessionId,
  netNote,
  onSaved,
  onClose,
  alertLine,
  onDraftChange,
}: NetNoteDialogProps): ReactElement {
  const ids = useId();
  const titleId = `${ids}-title`;
  const fieldId = `${ids}-field`;
  const [value, setValue] = useState(netNote ?? "");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<Problem | undefined | null>(null);
  // There is no lock on the net note, so another operator's `session.note-set`
  // can fold in while the dialog is open: it follows the fold until the
  // operator types, and never overwrites a draft.
  const [dirty, setDirty] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  const fieldRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    if (!dirty) {
      setValue(netNote ?? "");
    }
  }, [netNote, dirty]);

  useEffect(() => {
    fieldRef.current?.focus();
  }, []);

  // A draft is typed text that differs from the saved note; whitespace at the
  // ends is not a difference anyone would miss.
  const hasDraft = dirty && value.trim() !== (netNote ?? "").trim();
  const onDraftChangeRef = useRef(onDraftChange);
  onDraftChangeRef.current = onDraftChange;
  useEffect(() => {
    onDraftChangeRef.current?.(hasDraft);
  }, [hasDraft]);
  // Closed by cancel or save, the dialog holds no draft any more.
  useEffect(() => () => onDraftChangeRef.current?.(false), []);

  const onSave = async (): Promise<void> => {
    if (busy) {
      return;
    }
    setBusy(true);
    setProblem(null);
    try {
      const summary = await setNetNote(sessionId, value.trim() === "" ? null : value);
      onSaved(summary);
      onClose();
    } catch (error: unknown) {
      setProblem(error instanceof ProblemError ? error.problem : undefined);
      setBusy(false);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if (event.key !== "Tab") {
      return;
    }
    const focusable = dialogRef.current?.querySelectorAll<HTMLElement>(FOCUSABLE);
    const first = focusable?.[0];
    const last = focusable?.[focusable.length - 1];
    if (first === undefined || last === undefined) {
      return;
    }
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  return (
    <div
      style={backdropStyle}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        style={dialogStyle}
        onKeyDown={onKeyDown}
      >
        {alertLine !== undefined && <LiveChannelRegion channel={4} line={alertLine} />}
        <h2 id={titleId} style={titleStyle}>
          Net note
        </h2>
        <label style={labelStyle} htmlFor={fieldId}>
          Net note, for operators only
        </label>
        <textarea
          ref={fieldRef}
          id={fieldId}
          style={textareaStyle}
          value={value}
          onChange={(event) => {
            setDirty(true);
            setValue(event.target.value);
          }}
        />
        {problem !== null && (
          <p role="alert" style={errorStyle}>
            {messageForProblem(problem)}
          </p>
        )}
        <div style={{ display: "flex", gap: "var(--space-2)" }}>
          {/* Not `disabled`: a disabled focused button stops taking keys, and Esc must still close. */}
          <button type="button" style={buttonStyle} aria-disabled={busy || undefined} onClick={() => void onSave()}>
            Save note
          </button>
          <button type="button" style={buttonStyle} onClick={onClose}>
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}
