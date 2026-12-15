# ADR 0003: Break adherence

Status: accepted 2026-12-15. Break window design approved in Loupe (`ebbrise-break-design-r1`).
Builds on [ADR 0002](0002-modules-and-libraries.md) and [Workrave features](../workrave-features.md).

## Problem

The owner skips most breaks by reflex. Evidence from the owner's own `main.log` and `statistics.json`, 16 Nov to 14 Dec 2026:

| Measure | Value | How it was found |
| --- | --- | --- |
| Long breaks | 630 | `statistics.json`, shown minus postponed re-showings |
| Skipped | 304 (48%) | Same |
| Time from break opening to Postpone or Skip | median 1.7 s, 90% under 10 s | Toast time + 30 s notice interval; the log has no "break shown" line |
| Skips that come right after a Postpone | 292 of 304 (96%) | Button sequence in `main.log` |
| Skip rate while present | about 90% (estimate) | Focus Assist toggles as a presence clue: within ±5 min of 61% of breaks where a button was pressed, but of only 15 of 328 breaks that ran out. Corrected for the clue's misses, about 25 to 32 breaks ran out with the owner present. |

"Completed" today means only that the window timed out. Breaks that time out while the owner is away or asleep count as taken. Before 0.7.1, a connected game controller made idle time read as zero, so no idle-based data exists for that period.

## Decisions

Chosen in Loupe (decisions `ebbrise-adherence-r1` and `ebbrise-mandatory-r2`). Rejected: buttons that appear after a delay; strict mode after a single postpone; two skips in a row as the trigger; every third break as the trigger.

### 1. Presence

EbbRise knows whether the owner is at the PC. The breaks crate computes one presence state from plain values that `platform` reports.

| State | Condition | Counts as |
| --- | --- | --- |
| Active | Mouse or keyboard input in the last 5 s (Raw Input, ADR for 0.7.1) | Present |
| Watching | No input, and a media session is playing or a full-screen app is in front | Present, until 45 min after the last input |
| Dozing | No input and no media | Present, until 10 min after the last input |
| Away | Screen locked, PC suspended, session ended, idle over 10 min with no media, or idle over 45 min with media | Away |

Effects:
- A break never starts while Away. When the owner returns, a new cycle starts: the time away was a break.
- Watching does not count as a natural break.
- Only breaks that start while present count in statistics and in the skip budget.

Presence is always on and has no setting. It does not replace `countActiveTimeOnly` or classic natural breaks; both still work as before. The owner may still choose to make it a setting.

### 2. Break outcomes

Each Long break that starts while present ends in at most one outcome, written when it ends: Taken (ran out with no input, or finished) or Skipped (with a reason). A postponed break that shows again is still one break. These end a break with no outcome: Lock or Suspend, an app exclusion, Pause or Reset, and time away (natural breaks). Locking the PC to walk away is never a skip.

`statistics.json` keeps the outcomes per day in order (`longBreaks`) and the reasons (`skipReasons`). Statistics show the **skip rate while present** in a "Long breaks while present" card (design B, Loupe round `ebbrise-statistics`, approved 2026-12-15): Day shows the rate, "N of M skipped" and the 7-day average; Week and Month add a line with one point per day, with gaps for days without Long breaks, and compare with the week or month before. A stacked bar shows the reasons, most given first. The window opens 1000 px tall and scrolls when shorter.

### 3. Skip asks why (C)

Skip opens four reason chips: In a meeting · Mid-thought · I just moved · No reason. One tap skips. "Back to the break" cancels. Reasons are stored per day and shown in Statistics.

### 4. Leave to finish (D)

Input during a break already holds the countdown (0.7.0). The ring and caption make this explicit: "paused, step away". A break counts as Taken only when its time ran with no input.

### 5. Start it yourself (E)

- The tray shows "Take a long break now" at the top level whenever no break runs. It replaces "Skip to the next ▸ Long break" (same `SkipToLong` action).
- The 30 s warning toast gets two buttons: "Start now" and "In 5 minutes". "In 5 minutes" is a Postpone.
- A break the owner starts counts as Taken and restarts the Long break clock (existing `skip_to_long`).

### 6. Recent breaks (F)

Changed in the design round (`ebbrise-break-design-r1`): the break screen shows one dot for each of the last 5 Long breaks, taken or skipped, and one for the current break. These 6 dots are the budget window of decision 7, so the strip also shows why the label says "1 skip left".

### 7. Skip budget and the mandatory break (M2)

- The budget looks at the last N present long breaks. N = ceil(4.5 h / `longBreakEvery`), at least 3. At most N − ceil(N × 2/3) of them may be skipped. For the owner (45 min): at most 2 skips in any 6 long breaks.
- The window slides. A skip counts until N − 1 more Long breaks follow it, across days and restarts. After 2 skips in a row, up to 4 breaks in a row can be mandatory.
- When a Skip would use the last allowed skip, the break screen says so before the press: "This is your last skip. Use it and the next break is mandatory."
- After the budget is used, the next long break is mandatory: no Postpone, no Skip. The tray status line names it. A toast comes 10 minutes before it, in addition to the normal 30 s warning.
- Pause from the tray stays available as the emergency exit.
- The window, the share and the extra warning time start as fixed values. Settings may expose them later.

## Ownership and interface

The owner assigned all of this work to Claude (override of the usual Codex split, 15 Dec 2026, this feature only).

| Piece | Owner | Crate / file |
| --- | --- | --- |
| Presence state machine, outcome recording, budget, mandatory flag, wait hold while Away | Claude | `breaks` |
| Media-playing query (SMTC playback status), toast action buttons and their activation | Claude | `platform` |
| Wiring, statistics schema (outcomes, reasons, present-only counts), tray menu entries | Claude | `app` logic, `settings` |
| Break window states: reason chips, step-away ring, tally dots, budget tokens, last-skip warning, mandatory variant | Claude | `crates/app/ui/break_window.slint` |
| Statistics window: skip rate while present, reasons | Claude | `crates/app/ui/statistics_window.slint` |
| English wording | Claude | In the code, as for the other English-only texts; `en.json` keeps the upstream keys |

The break window receives, in addition to today's properties:

| Property | Type | Meaning |
| --- | --- | --- |
| `recent` | `[int]` for the last 5 Long breaks: 0 taken, 1 skipped | Dots for F |
| `recent-label` | `string` | "1 skip left" under the dots |
| `last-skip` | `bool` | Show the last-skip warning |
| `mandatory` | `bool` | Mandatory variant: no Postpone, no Skip |
| `held` | `bool` | Step-away state for D |
| `skip-reasons` | `[string]` | Chip labels |
| callback `skip(int)` | reason index | Replaces `skip()` |

## Verification

Next month's log is the check: skip rate while present, median time to press, and the share of skips that follow a postpone, from the same `main.log` lines used above.
