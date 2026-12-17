---
name: speckit-implement
description: Execute, test and review the requested v8-runner change.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 2.0.0
---

# Speckit Implement Skill

Follow AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Respect the requested deliverable. Continue implementation across stages without
asking for routine approvals. Use the direct path for local fixes unless Spec Kit
was requested or the change requires it.

Run .specify/scripts/powershell/check-prerequisites.ps1 -Json -RequireSpec -RequireTasks
-IncludeTasks. Read the selected spec.md, plan.md and tasks.md. Resume the first
unfinished step. Fix the cause within scope, repeat the original scenario and check
each agreed outcome. Obtain independent review where AGENTS.md requires it. Mark
verified results in tasks.md. Report outstanding work and any unverified claims.
