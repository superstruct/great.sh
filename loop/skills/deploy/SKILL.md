---
name: deploy
description: Build, check and deploy a release, with a rollback path prepared before anything ships.
argument-hint: "[target or version]"
disable-model-invocation: true
---

# Deploy

Target: $ARGUMENTS

Work out how this project deploys from its config, CI and docs. If the target is not clear from that and the line above, ask.

1. **Rollback first.** Write down what aborts the deploy (a failing gate, a missing artifact, a size regression, a failing smoke test), the command that restores the current version, and evidence that it would work, such as the previous artifact being retrievable. If there is no rollback path, stop and tell the user.
2. **Build.** `great:builder` builds the release artifact from a clean tree with the project's own build system and runs the quality gates.
3. **Check the artifact.** `great:verifier` smoke-tests that artifact and compares its size with `.tasks/baselines/`. A CONFIRMED CRITICAL or HIGH finding aborts the deploy.
4. **Deploy** the artifact that was checked, without rebuilding it.
5. **Check the deployment** with the smoke tests against the live target. If one fails, roll back at once, then report.

Report what was deployed, where, and the output of each check.
