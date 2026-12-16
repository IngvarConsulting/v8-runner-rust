---
name: speckit-plan
description: Plan the approved outcome and required checks.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Plan Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Run `.specify/scripts/powershell/setup-plan.ps1 -Json` for a new plan only.
Read the spec, constitution and applicable rules. Fill plan.md with the cause, ownership,
scope, applicable checks, task class, dependencies and required reviews. Keep research,
data models and contracts separate only when needed or required. Recheck the constitution
after design. Apply the review gate before implementation. Continue to tasks.
