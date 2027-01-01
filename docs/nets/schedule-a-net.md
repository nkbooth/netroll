---
title: "Schedule a net"
description: "Put a NetRoll net on a one-off or recurring schedule so its upcoming occurrences appear in discovery, with timezone-aware times shown in each viewer's local time."
docType: "howto"
audience: ["operator"]
lastVerified: "2027-01-01"
---

# Schedule a net

Give your net a schedule so operators can find it before it runs. Scheduling generates
*occurrences* — the individual dated instances that appear in the directory.

## Prerequisites

- [A net definition you own](create-a-net.md).

## Steps

### Step 1: Open the schedule

Open your net and go to its schedule.

![The Schedule section of the net's edit page, under Geography, with the One-off and Recurring choice](../assets/screenshots/schedule-a-net-step-1.png)

### Step 2: Choose one-off or recurring

For a net that runs once, set a single start time. NetRoll records one upcoming occurrence.

For a net that runs regularly, choose daily, weekly, or monthly recurrence. NetRoll generates
upcoming occurrences from the pattern.

![The Schedule section with Recurring selected and Frequency set to weekly](../assets/screenshots/schedule-a-net-step-2.png)

### Step 3: Set the timezone

Enter the start time with its timezone. Schedule in the timezone the net is *run* in, not the
one you happen to be sitting in — that way the net stays correct across daylight-saving
changes.

![The Schedule section with Timezone America/New_York, Time of day 7:30 PM and Weekday wednesday](../assets/screenshots/schedule-a-net-step-3.png)

Every viewer sees the occurrence in their own local time and in UTC, and for a net starting
today, how long until it starts ("in 2 hr 27 min").

### Step 4: Save

Save the schedule. Occurrences in the coming week appear in the directory, in the section for
when each starts, provided the net is [Listed](net-visibility.md).

![The saved schedule with its Upcoming occurrences listed every Wednesday at 7:30 PM](../assets/screenshots/schedule-a-net-step-4.png)

## Verify

Open the directory and find your net in the section for when it next runs. The time shown should
be your own local equivalent of the time you entered.

![The directory's This week section listing Valley Wednesday Net at Wed 7:30 PM, with the UTC time beneath](../assets/screenshots/schedule-a-net-verify.png)

## Troubleshooting

**Save schedule is unavailable and the panel shows Try again.** The panel could not read this
net's stored schedule, and the message above the button says why. Save schedule and Clear
schedule stay unavailable until it has, because saving the starting values would replace the
stored schedule. Choose **Try again**; once the stored schedule appears, the panel works as usual.

**Duplicate occurrences.** The occurrence-generation job is idempotent — it's unique on the
combination of definition and scheduled start time, so re-running it never creates a duplicate.
A net has one schedule, so two entries at the same time are two different nets.

**An edit didn't move a running session.** That's the definition-to-session boundary working as
designed. A session that has already started renders from its own snapshot; only future
occurrences pick up the edit. See [create a net](create-a-net.md#editing-a-net-later).

## Related guides

- [Create a net](create-a-net.md)
- [Net visibility](net-visibility.md)
- [Start and close a session](../live-sessions/start-and-close-a-session.md)
