---
name: backlog
description: Write a task file with testable acceptance criteria to .tasks/backlog/. Use when the user asks to add something to the great.sh backlog.
argument-hint: "[P0-P3] [what is needed]"
---

# Add to the backlog

Request: $ARGUMENTS

Capture the requirement only. Do not build it.

Check `.tasks/backlog/` first. If a task already covers the request, update that one.

Write `.tasks/backlog/NNNN-short-description.md`, where NNNN is the next number across all of `.tasks/`, with:

- **Priority**: P0 to P3. Use the one in the request if it gives one.
- **Type**: feature, bugfix, refactor or docs
- **Context**: the problem, who has it, and what you found in the code
- **Acceptance criteria**: at most 5, each checkable by a command or an observable result. If it needs more, split the task.
- **Dependencies**: tasks that have to be done first

Tell the user the path, the priority, and anything you had to assume.
