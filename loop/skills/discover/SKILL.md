---
name: discover
description: Explore a product's user experience and turn the problems found into backlog tasks, without changing code. Use only when the user asks for a great.sh discovery sweep.
argument-hint: "[area to explore]"
---

# UX discovery sweep

Scope: $ARGUMENTS

`great:reviewer` explores, but it cannot run commands. Prepare what it needs first:

- **Web**: start the app and pass on the URL and any test credentials.
- **Command line or API**: run the main journeys, including the failing ones, save the commands and their output to `.tasks/in-progress/`, and pass on the path.

Have it walk the journeys in scope as a new user would and report every problem, with where it happens and what the user is left unable to do. It is reviewing a product rather than a change, so there is no verdict to give.

Then file the findings as `/great:backlog` does, one task per underlying problem, and give the user the list in priority order.
