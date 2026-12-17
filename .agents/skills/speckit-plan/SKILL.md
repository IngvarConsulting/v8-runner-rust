---
name: speckit-plan
description: Plan the approved outcome and required checks.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 2.0.0
---

# Speckit Plan Skill

Follow AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Respect the requested deliverable. Continue implementation across stages without
asking for routine approvals. Use the direct path for local fixes unless Spec Kit
was requested or the change requires it.

Read spec.md, the constitution and applicable rules. For a new plan run
.specify/scripts/powershell/setup-plan.ps1 -Json. In plan.md identify the existing
mechanism and the boundary of the change. Justify added protections with evidence
and cost. For shared contracts show the call, response and consumer. Continue to tasks.
