---
title: "Create an account"
description: "Create your NetRoll account: request a magic link, verify your email, accept the terms, and reserve your callsign. Everything else in NetRoll starts here."
docType: "quickstart"
audience: ["participant", "operator"]
lastVerified: "2026-08-01"
---

# Create an account

Get a working NetRoll account. This is the first thing to do whether you plan to run nets or
just check in to them — both paths start here.

**Time:** ~3 minutes

## Do you actually need one?

Reading is open to everyone. You only need an account for the things that write to a net.

| You want to | Account | Callsign |
|-------------|:-------:|:--------:|
| Browse and filter nets | — | — |
| Watch a live net | — | — |
| Favorite a net, use **My Nets** | ✅ | — |
| Check yourself in to a net | ✅ | ✅ |
| Own and run a net | ✅ | ✅ |

If you only want to watch, stop here and go straight to [join a net](join-a-net.md).

## Prerequisites

- An email address you can read right now.
- Your callsign, if you intend to check in or run nets.

## Steps

### Step 1: Request a magic link

Open the instance and choose **Sign in**. Enter your email address and request a link.

![The Sign in to NetRoll card with n0xxx@example.com in the Email field and the Email me a sign-in link button](../assets/screenshots/create-an-account-step-1.png)

NetRoll has no passwords. The same flow registers a new account and signs in an existing one,
so there's no separate sign-up form to find.

### Step 2: Open the link

Open the email and follow the link, in the browser you want to be signed in to.

![The Almost there page a sign-in link opens, with its Sign in button](../assets/screenshots/create-an-account-step-2.png)

The link is single-use and short-lived. It opens an **Almost there** page; choosing **Sign in**
there verifies your email and signs you in. Nothing about your account is usable until you do.

### Step 3: Accept the terms

On first sign-in you're asked to accept the terms. Consent is recorded with a timestamp.

![The Before you check in card with both agreement boxes ticked and the Agree & continue button](../assets/screenshots/create-an-account-step-3.png)

This gate is deliberate: actions that write to a net stay blocked until you pass it. You won't
be asked again.

### Step 4: Reserve your callsign

Go to **Profile** and enter your callsign.

![The Warning banner saying no callsign is set, above the Profile page with N0XXX typed in the Callsign field beside Save callsign](../assets/screenshots/create-an-account-step-4.png)

Until you do, every page of the app shows a **Warning** banner under the header: no callsign is set, so many
features are unavailable. Its **your profile** link takes you to Profile; on Profile itself it
moves focus to the callsign field. The banner cannot be dismissed, and it goes away as soon as
your callsign is saved.

NetRoll validates international formats and normalizes portable suffixes (`/P`, `/M`). A
callsign another account already holds is rejected.

Callsigns are self-asserted — NetRoll doesn't check licence records. Reserving one means you got
there first on this instance, nothing more.

### Step 5: Fill in your profile

Set your display name, location, and Maidenhead grid while you're here. Your avatar defaults to
Gravatar from your account email; upload one to override it.

![The Display & location section of Profile filled in with Alex, Danbury, CT and grid FN31, with the Save profile button](../assets/screenshots/create-an-account-step-5.png)

This matters more than it looks. **When staff log a check-in for you, your profile values
override whatever the callbook lookup returns** — so this is how you control the way you appear
in other operators' logs.

## Verify

Open your profile. Your email address shows under **Email**, and your callsign is reserved.

![Profile showing the reserved callsign N0XXX marked Valid format, self-asserted, and the account email n0xxx@example.com](../assets/screenshots/create-an-account-verify.png)

Then open any live net. The **Check in** action is available rather than routing you back to
callsign setup — that's the signal everything is in place.

![A live net's page for a signed-in account with a callsign, with the Check in button available under the roster](../assets/screenshots/create-an-account-verify-check-in.png)

## Next steps

Pick the path that matches why you're here:

- **[Run your first net](run-your-first-net.md)** — create a net, take it live, log check-ins.
- **[Join a net](join-a-net.md)** — find a running net and check yourself in.

Ongoing account management lives in [your account](../account/index.md): changing your email,
storing QRZ credentials, exporting or deleting your data.

If a link never arrived or was rejected, see
[troubleshoot signing in](../troubleshooting/signing-in.md).
