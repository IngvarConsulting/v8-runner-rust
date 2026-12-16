---
name: speckit-analyze
description: Check consistency and coverage of the selected task.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Analyze Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Read spec.md, plan.md, tasks.md and applicable contracts. Check each criterion, constrained
field, dependency, test and required review. Report conflicts with location, severity and
missing proof. Keep analysis read-only. For an implementation request return gaps to the
responsible stage, then repeat analysis. Unresolved blockers prevent dependent work.
