---
name: speckit-checklist
description: Check requirements against evidence and record unresolved items.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Checklist Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Use the selected spec, plan, rules and acceptance scenarios. Focus on missing, conflicting
or untestable requirements. Record a short checklist under checklists/ without overwriting
previous results. The assigned reviewer checks each item against evidence, marks verified
items and returns gaps to the author. Recheck corrections and continue the requested work.
