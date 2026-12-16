---
name: speckit-converge
description: Compare implemented work to the approved scope and identify gaps.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Converge Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Compare current code and checks to every criterion, task and applicable rule. Append only
uncovered work within the approved scope to tasks.md, preserving IDs and completed work.
For an implementation request complete missing items and rerun verification and review.
A report-only request does not authorize edits.
