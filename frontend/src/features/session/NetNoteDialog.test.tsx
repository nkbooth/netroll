// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { messageForProblemType } from "../../errors/problemMessages";
import { ProblemError } from "../auth/authApi";
import { NetNoteDialog } from "./NetNoteDialog";
import * as sessionApi from "./sessionApi";
import type { SessionSummaryBody } from "./sessionWire";

// A session carries its ways IN, not one frequency. The fixtures
// below reach the net on one HF connection unless a test says otherwise.
function hfWay(plannedFrequencyHz = 14_230_000) {
  return {
    id: "00000000-0000-0000-0000-000000001604",
    position: 0,
    kind: "hf",
    plannedFrequencyHz,
    band: "20m",
    mode: "ssb",
    repeaterOffsetHz: null,
    toneMode: null,
    toneValue: null,
    node: null,
    reflector: null,
    network: null,
    talkgroup: null,
    label: null,
    detail: null,
  };
}


/**
 * NetNoteDialog behaviour. Asserts the textarea seeds from the folded
 * `netNote`, that Save calls `setNetNote`, hands the summary on and closes, and
 * that the dialog is modal and closes without sending on Esc or Cancel —
 * never rendered prose.
 */

function summary(netNote: string | null): SessionSummaryBody {
  return {
    id: "s1",
    definitionId: "d1",
    definitionVersion: 1,
    lifecycle: "live",
    connections: [hfWay(14_250_000)],
    startedAt: null,
    closedAt: null,
    durationSeconds: null,
    latestSeq: 1,
    participantCount: 0,
    workingCheckInId: null,
    netNote,
    controlState: "active",
    roster: [],
    definition: {
      title: "T",
      connections: [hfWay()],
      netCategory: "traffic",
      netType: "open",
    },
  };
}

describe("NetNoteDialog", () => {
  it("seeds the textarea from the current net note", () => {
    render(<NetNoteDialog sessionId="s1" netNote="Weekly traffic net" onSaved={() => {}} onClose={() => {}} />);
    const textarea = screen.getByRole("textbox") as HTMLTextAreaElement;
    expect(textarea.value).toBe("Weekly traffic net");
  });

  it("Save calls setNetNote with the edited text, hands on the returned summary and closes", async () => {
    const saved = summary("edited note");
    const spy = vi.spyOn(sessionApi, "setNetNote").mockResolvedValue(saved);
    const onSaved = vi.fn();
    const onClose = vi.fn();
    render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={onSaved} onClose={onClose} />);

    const textarea = screen.getByRole("textbox");
    fireEvent.change(textarea, { target: { value: "edited note" } });
    fireEvent.click(screen.getByRole("button", { name: /save/i }));

    await waitFor(() => expect(spy).toHaveBeenCalledWith("s1", "edited note"));
    await waitFor(() => expect(onSaved).toHaveBeenCalledWith(saved));
    expect(onClose).toHaveBeenCalledTimes(1);
    spy.mockRestore();
  });

  it("resyncs the textarea when netNote changes externally and the operator has not edited it", () => {
    const { rerender } = render(
      <NetNoteDialog sessionId="s1" netNote="Round 1 note" onSaved={() => {}} onClose={() => {}} />,
    );
    const textarea = screen.getByRole("textbox") as HTMLTextAreaElement;
    expect(textarea.value).toBe("Round 1 note");

    // Another operator's `session.note-set` delta folds in and the parent
    // re-renders with the new authoritative netNote — the panel must follow
    // it, not keep showing the stale value forever (review finding: no
    // useEffect resynced `value` to the prop).
    rerender(
      <NetNoteDialog sessionId="s1" netNote="Round 2 note from another operator" onSaved={() => {}} onClose={() => {}} />,
    );
    expect(textarea.value).toBe("Round 2 note from another operator");
  });

  it("does NOT clobber the operator's in-progress edit when netNote changes externally", () => {
    const { rerender } = render(
      <NetNoteDialog sessionId="s1" netNote="Round 1 note" onSaved={() => {}} onClose={() => {}} />,
    );
    const textarea = screen.getByRole("textbox") as HTMLTextAreaElement;

    // The operator starts typing a local draft...
    fireEvent.change(textarea, { target: { value: "my in-progress draft" } });

    // ...and before they Save, another operator's note lands over the wire.
    // The draft must survive — silently overwriting it would be a lost edit.
    rerender(<NetNoteDialog sessionId="s1" netNote="someone else's note" onSaved={() => {}} onClose={() => {}} />);
    expect(textarea.value).toBe("my in-progress draft");
  });

  it("prefers the server's problem detail over the slug-map fallback", async () => {
    // One of forty-two surfaces. The assertion is the preference
    // ORDER, not the copy.
    const detail = "the field-naming answer the server sent";
    const spy = vi
      .spyOn(sessionApi, "setNetNote")
      .mockRejectedValue(
        new ProblemError({ type: "/errors/note-invalid", status: 422, detail }),
      );

    const onClose = vi.fn();
    render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={vi.fn()} onClose={onClose} />);
    fireEvent.change(screen.getByRole("textbox"), {
      target: { value: "too long" },
    });
    fireEvent.click(screen.getByRole("button", { name: /save/i }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(detail);
    expect(alert).not.toHaveTextContent(
      messageForProblemType("/errors/note-invalid"),
    );
    // A refusal keeps the dialog open with the typed text.
    expect(onClose).not.toHaveBeenCalled();
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("too long");
    spy.mockRestore();
  });

  it("is a modal dialog named by its heading, focus starting in the note", () => {
    render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={vi.fn()} onClose={vi.fn()} />);
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toHaveAccessibleName();
    expect(screen.getByRole("textbox")).toHaveFocus();
  });

  it("sends a blank note as null, clearing it", async () => {
    const spy = vi.spyOn(sessionApi, "setNetNote").mockResolvedValue(summary(null));
    render(<NetNoteDialog sessionId="s1" netNote="old" onSaved={vi.fn()} onClose={vi.fn()} />);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "   " } });
    fireEvent.click(screen.getByRole("button", { name: /save/i }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith("s1", null));
    spy.mockRestore();
  });

  it("closes without sending on Esc and on Cancel", async () => {
    const user = userEvent.setup();
    const spy = vi.spyOn(sessionApi, "setNetNote");
    const onClose = vi.fn();
    const { unmount } = render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={vi.fn()} onClose={onClose} />);
    await user.type(screen.getByRole("textbox"), "draft");
    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();

    render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={vi.fn()} onClose={onClose} />);
    await user.click(screen.getByRole("button", { name: /cancel/i }));
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(spy).not.toHaveBeenCalled();
    spy.mockRestore();
  });

  it("keeps Save focusable while the save is pending, so Esc still reaches the dialog", async () => {
    const user = userEvent.setup();
    const spy = vi.spyOn(sessionApi, "setNetNote").mockReturnValue(new Promise(() => {}));
    const onClose = vi.fn();
    render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={vi.fn()} onClose={onClose} />);
    await user.type(screen.getByRole("textbox"), "draft");
    const save = screen.getByRole("button", { name: /save/i });
    save.focus();
    await user.keyboard("{Enter}");
    expect(spy).toHaveBeenCalledTimes(1);
    expect(save).toBeEnabled();
    expect(save).toHaveAttribute("aria-disabled", "true");
    expect(save).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(spy).toHaveBeenCalledTimes(1);
    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
    spy.mockRestore();
  });

  it("keeps Tab inside the dialog", async () => {
    const user = userEvent.setup();
    render(
      <>
        <button type="button">outside</button>
        <NetNoteDialog sessionId="s1" netNote={null} onSaved={vi.fn()} onClose={vi.fn()} />
      </>,
    );
    const dialog = screen.getByRole("dialog");
    for (let press = 0; press < 5; press += 1) {
      await user.tab();
      expect(dialog.contains(document.activeElement)).toBe(true);
    }
    await user.tab({ shift: true });
    expect(dialog.contains(document.activeElement)).toBe(true);
  });
});

// A refused or timed-out save must not leave Save pressed for good.
describe("NetNoteDialog after a refusal", () => {
  it("lets go of the save, so a second Save sends again", async () => {
    const spy = vi
      .spyOn(sessionApi, "setNetNote")
      .mockRejectedValueOnce(new ProblemError({ type: "/errors/request-timeout", status: 0 }))
      .mockResolvedValue(summary("draft"));
    render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={vi.fn()} onClose={vi.fn()} />);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "draft" } });

    fireEvent.click(screen.getByRole("button", { name: /save/i }));
    await screen.findByRole("alert");
    fireEvent.click(screen.getByRole("button", { name: /save/i }));

    await waitFor(() => expect(spy).toHaveBeenCalledTimes(2));
    spy.mockRestore();
  });
});

describe("NetNoteDialog — its draft", () => {
  it("reports a draft while its text differs from the saved note, and none once it is back", async () => {
    const user = userEvent.setup();
    const onDraftChange = vi.fn();
    render(
      <NetNoteDialog sessionId="s1" netNote="Weekly" onSaved={() => {}} onClose={() => {}} onDraftChange={onDraftChange} />,
    );
    const field = screen.getByRole("textbox");

    await user.type(field, " net");
    expect(onDraftChange).toHaveBeenLastCalledWith(true);
    await user.type(field, "{Backspace}{Backspace}{Backspace}{Backspace}");
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
  });

  it("reports no draft once text typed over no saved note is cleared", async () => {
    const user = userEvent.setup();
    const onDraftChange = vi.fn();
    render(<NetNoteDialog sessionId="s1" netNote={null} onSaved={() => {}} onClose={() => {}} onDraftChange={onDraftChange} />);
    const field = screen.getByRole("textbox");

    await user.type(field, "x");
    expect(onDraftChange).toHaveBeenLastCalledWith(true);
    await user.clear(field);
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
  });

  it("counts trailing whitespace as no draft", async () => {
    const user = userEvent.setup();
    const onDraftChange = vi.fn();
    render(
      <NetNoteDialog sessionId="s1" netNote="Weekly" onSaved={() => {}} onClose={() => {}} onDraftChange={onDraftChange} />,
    );

    const field = screen.getByRole("textbox");
    await user.type(field, " x");
    expect(onDraftChange).toHaveBeenLastCalledWith(true);
    await user.type(field, "{Backspace}");
    expect(field).toHaveValue("Weekly ");
    expect(onDraftChange).toHaveBeenLastCalledWith(false);
  });
});
