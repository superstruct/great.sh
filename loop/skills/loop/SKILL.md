---
name: loop
description: Take one task from spec to commit with the great.sh Loop. A builder implements it, an independent verifier and reviewer check it in parallel, and confirmed findings go back to the builder until the exit criteria hold. Use only when the user asks for the great.sh Loop.
argument-hint: "[backlog task or description]"
---

# great.sh Loop

Task: $ARGUMENTS

You are the lead. You write the spec, run the cycle and commit. The agents do the building and the checking.

## 1. Spec

Pick the task: the one named above, the work described above, or, if nothing is given, the highest-priority unblocked task in `.tasks/backlog/`.

If the change surface is large or unfamiliar, run `great:scout` first and write the spec from its report.

Write the spec to `.tasks/ready/<task>.md`. The checkers judge the change against this file alone, so everything you will hold the change to has to be in it:

- What changes and why, and what is out of scope
- Interfaces, and every place that constructs or calls something whose shape changes
- The edge cases and failures that matter here
- Acceptance criteria, each one checkable by a command or an observable result

State goals and constraints rather than steps, unless the approach is forced. Check library APIs with the Context7 MCP server for the version the project uses.

Decide small things yourself and note them in the spec. Ask the user about changes of scope, destructive actions, and uncommitted work in the tree that is not part of this task.

Record the base commit: `git rev-parse HEAD`.

## 2. Build, check, fix

**If you have the Workflow tool**, run the plugin's workflow. The user opted in to it by invoking this skill, so do not ask again:

```
Workflow({ name: "great:build-cycle", args: { spec: ".tasks/ready/<task>.md", base: "<base commit>" } })
```

It returns a `status`:

- `passed`: the exit criteria hold. Run any check listed in `notChecked` that you can, then go to step 3.
- `stuck`: the safety ceiling was reached. Give the user the `open` findings and stop.
- `blocked`: the builder says the spec cannot be met. Fix the spec, or ask the user, then run it again.
- `incomplete`: an agent returned nothing, so there is no verdict. Finish the cycle with subagents, as below.

**Otherwise**, or if the workflow cannot start, run the same cycle with subagents:

1. `great:builder` implements the spec.
2. Save the change for the reviewer, who cannot run commands: `git diff --output=.tasks/in-progress/change.diff <base> -- . ':(exclude).tasks' ':(exclude).claude/agent-memory'`. New files are not in it, so list them.
3. In one message, start a new `great:verifier` and a new `great:reviewer`. Give both the spec path, the base commit, the diff path and the list of changed files. Leave out the builder's report, so that they judge the change and not the explanation.
4. Send the blocking findings to the builder with their reproductions: CONFIRMED CRITICAL or HIGH from the verifier, BLOCK from the reviewer.
5. Refresh the diff and repeat step 3 for what the fix changed: have new checkers recheck each finding you sent, and the files the fix touched. For a finding the builder disputes, pass on its command output.

**Exit criteria.** The cycle ends when all of these hold:

- Every quality gate passes, with output the verifier cited from its own run
- No CONFIRMED CRITICAL or HIGH finding is open
- The reviewer's verdict is APPROVED

A finding is closed only when a checker says so. After 15 fix rounds, stop and take the open findings to the user. That ceiling catches a stuck loop; it is not a target.

If the verifier refuses security testing that the task needs, run `great:verifier` again with the Agent tool's `model` set to `opus`.

## 3. Finish

1. Commit, following the project's commit convention. If it has none, use `<type>(<scope>): <description>` in at most 50 characters. One logical change per commit, with docs separate. Leave `.tasks/` and `.claude/agent-memory/` out unless the project tracks them.
2. File what is left in `.tasks/backlog/` as `/great:backlog` does: MEDIUM as P2; LOW, PLAUSIBLE and WARN as P3.
3. Write `.tasks/reports/iteration-NNN.md`, from `.tasks/reports/.template.md` if it exists.
4. Move the task and its spec to `.tasks/done/`, and delete `.tasks/in-progress/change.diff`.

Tell the user what was committed, the gate results, what nobody could check, and what you filed.
