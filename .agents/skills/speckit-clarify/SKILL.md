---
name: speckit-clarify
description: Resolve requirements from evidence and isolate owner decisions.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Clarify Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Read spec.md and its sources. Check failure cases, compatibility and acceptance against
rules, public docs, tests and current behavior. Correct omissions with evidence, preserving
agreed requirements. Escalate only decisions reserved to the owner. Record actual decisions
and remaining dependencies in spec.md. Resume the pending stage when permitted.
