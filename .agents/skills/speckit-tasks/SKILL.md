---
name: speckit-tasks
description: Build an executable checklist including acceptance and review.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Tasks Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Read spec.md, plan.md and relevant contracts. For a new list use
`.specify/scripts/powershell/setup-tasks.ps1 -Json` and the resolved tasks template.
Write tasks.md with T001-style IDs, story and paths, dependencies, test per criterion,
required review passes and reconciliation. Keep existing IDs and verified progress.
Check coverage and order. Continue to implementation only after required reviews and decisions.
