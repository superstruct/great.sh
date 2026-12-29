---
name: bugfix
description: Fix one bug with the great.sh Loop. A builder reproduces it with a failing test and fixes it, then an independent verifier checks the fix. Use only when the user asks for a great.sh bugfix.
argument-hint: "[bug report or backlog task]"
---

# Targeted bugfix

Bug: $ARGUMENTS

1. Record the base commit, then have `great:builder` write a regression test, show it failing, fix the bug, and show the test and the quality gates passing.
2. Give a new `great:verifier` the bug report, the base commit and the changed files, without the builder's explanation. It confirms that the test fails without the fix and passes with it, and looks for regressions.
3. Send CONFIRMED CRITICAL and HIGH findings back to the builder, and have a new verifier recheck those findings and what the fix changed.

Done when the regression test and all gates pass, with output the verifier cited, and no CONFIRMED CRITICAL or HIGH finding is open. After 15 fix rounds, stop and take the open findings to the user.

Commit the fix and its test together, following the project's commit convention (`fix:` if it has none). File other findings as `/great:backlog` does.

If the fix needs a design decision or grows beyond the bug, stop and suggest `/great:loop`.
