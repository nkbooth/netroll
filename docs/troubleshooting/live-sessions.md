---
title: "Troubleshoot live sessions"
description: "Fix NetRoll live session problems: rosters that stop updating, paused nets, rows locked by another operator, rejected edits, and check-ins that won't commit."
docType: "troubleshooting"
audience: ["operator", "participant"]
lastVerified: "2027-01-01"
---

# Troubleshoot live sessions

Problems that show up while a net is running, grouped by what's on your screen. Most of them are
the system telling you something deliberately rather than failing.

## "Reconnecting — catching up…"

**Symptoms:** The banner says catching up and the connection pill reads *catching up*.

**Cause:** Your connection dropped. The page is reconnecting and fetching the events it missed
since its last known `seq`.

**Fix:**

1. Wait. The replay is automatic and usually takes a moment.
2. Don't refresh — refreshing throws away the resume cursor and forces a full snapshot instead.

**Verify:** The pill returns to *live* and the roster matches what other operators see.

---

## "Lost the server. Showing the last known roster."

**Symptoms:** The banner offers **Resync** and the pill reads *out of sync*. A screen reader
says the banner's words about a second after it appears (later if another alert was just said),
unless the connection comes back first.

**Cause:** The client can't reach the server at all. What you're looking at is the last state it
folded, held deliberately rather than blanked.

**Fix:**

1. Check your own network first.
2. Press **Resync** on the banner.
3. If resync keeps failing, the instance is down. Nothing is lost — the event log is
   authoritative in Postgres and the roster rebuilds from it when the server returns.

**Verify:** The pill returns to *live*.

---

## The net is paused and the roster is frozen

**Symptoms:** Everyone's status reads **Paused**. Writes are refused.

**Cause:** This is not a connection problem. Net control's heartbeat stopped, so NetRoll paused
the session to keep the log consistent. A server restart, for an upgrade for example, pauses every
live net the same way.

**Fix:**

1. If you're the NCS and you have reconnected, wait: the session resumes by itself within about
   30 seconds. If the strip still offers **Take control**, choose it.
2. If you're an owner, another NCS or a Logger and the NCS isn't coming back, choose **Take
   control**. The session resumes under you.
3. If nobody takes control, a background job closes the session after 15 minutes and produces
   its summary.

**Verify:** The paused status clears and check-ins commit again.

See [hand off net control](../live-sessions/hand-off-net-control.md).

---

## A row's State says another operator is editing

**Symptoms:** You can't edit a check-in; its State column says **editing**, and the tooltip names
someone else.

**Cause:** They hold the soft lock on that entry. It lasts as long as they keep the entry open.

**Fix:**

1. Wait for them to finish. The lock releases on its own.
2. If they close the entry or their page disconnects, the lock is released at once. If their
   connection goes silent, it runs out within about 15 seconds.

**Verify:** The row becomes editable.

---

## Your edit was rejected with a conflict

**Symptoms:** Saving an entry returns HTTP 409 or a conflict message.

**Cause:** Two operators committed against the same version of that entry. NetRoll rejects the
stale write rather than silently discarding someone's edit.

A change you set from the now-working strip (report, staying status, precedence or traffic), or
with **Set precedence…** or **Add traffic…** in the magic bar, is sent once more for you when the conflict came from a change to another field, such as the
callbook filling in the name after the check-in. It is not resent when someone else changed the
same field or the callsign; you then see the conflict.

**Fix:**

1. Re-open the entry to see the current server state.
2. Re-apply your change on top of what's there.
3. Save again.

**Verify:** The save succeeds and the entry shows both changes.

---

## A check-in won't commit

**Symptoms:** Your entry stays pending, or the commit is refused.

**Cause:** Several distinct causes look the same on screen.

**Fix:**

1. Check the connection pill. An entry that stays pending is waiting for the connection: it is
   sent when the status is **Live** again.
2. If the bar said the server didn't answer in time, NetRoll gave up waiting after 10 seconds.
   The callsign and what you typed with it are back in the bar unless you had started typing
   something else, but the check-in may still have landed: look for it on the roster before
   you press `Enter` again. "No confirmation from the server yet" means the same: check the
   roster first.
3. Check whether the net is paused. Writes are suspended while it is.
4. Check whether the session is closed. A closed session accepts no further mutations.
5. If you're checking yourself in, confirm you have a verified email and a reserved callsign.
6. If you're logging for someone else, confirm your role allows it — see
   [roles and permissions](../reference/roles-and-permissions.md).

**Verify:** The entry appears in the roster with the correct source badge.

---

## Viewers see a different roster from yours

**Symptoms:** Your console shows an entry that other people don't.

**Cause:** Almost always the pending state working as designed. The client that added a check-in
shows its own entry as pending immediately; viewers render authoritative events only, so nobody ever
sees another client's unconfirmed write.

**Fix:**

1. Wait for the entry to settle from pending to confirmed.
2. If it stays pending, treat it as a check-in that won't commit, above.

**Verify:** The entry is present for everyone with the same `seq` ordering.

---

## Export is refused

**Symptoms:** Downloading CSV or ADIF returns HTTP 403.

**Cause:** Only an owner or the NCS role can export. The download buttons appear once the session
is closed.

**Fix:**

1. Confirm you hold the NCS or Owner role on the session.
2. If you need the log but not the role, ask an owner to [configure
   delivery](../nets/configure-delivery.md) so summaries reach you automatically.

**Verify:** The download starts and its row count matches the on-screen summary.

---

## Get help

File an issue at
[github.com/nkbooth/netroll/issues](https://github.com/nkbooth/netroll/issues).
Include the session's state at the time, what the connection pill read, and whether other
viewers saw the same thing.

## Related pages

- [Live updates](../live-sessions/live-updates.md)
- [Session lifecycle](../live-sessions/session-lifecycle.md)
- [Hand off net control](../live-sessions/hand-off-net-control.md)
- [Roles and permissions](../reference/roles-and-permissions.md)
