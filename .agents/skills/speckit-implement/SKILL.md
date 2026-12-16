---
name: speckit-implement
description: Execute, test and review the requested v8-runner change.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Implement Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Run `.specify/scripts/powershell/check-prerequisites.ps1 -Json -RequireSpec -RequireTasks -IncludeTasks`.
Read the selected spec, plan, tasks, applicable contracts and checklists. Resolve incomplete
checks with their responsible author or reviewer before dependent work. Never bypass a check
or mark another reviewer's work. Execute in dependency order. Investigate failures, fix
the cause in scope and rerun. Mark verified tasks only. Obtain independent reviews for
the current diff, address findings, and reconcile all acceptance criteria before reporting.
