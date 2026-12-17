---
name: speckit-tasks
description: Build an executable checklist including acceptance and review.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 2.0.0
---

# Speckit Tasks Skill

Follow AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Respect the requested deliverable. Continue implementation across stages without
asking for routine approvals. Use the direct path for local fixes unless Spec Kit
was requested or the change requires it.

Read spec.md and plan.md. For a new list run .specify/scripts/powershell/setup-tasks.ps1
-Json and use its template. List work and checks in execution order. Refer to the
acceptance criteria in spec.md. Preserve existing IDs and verified progress. Start
implementation when requested and the required decisions are in place.
