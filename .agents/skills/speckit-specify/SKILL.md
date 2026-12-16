---
name: speckit-specify
description: Create a local specification or resume the matching v8-runner task.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 1.0.0
---

# Speckit Specify Skill

Read AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Apply the owner decision and scope rules there to the original request and $ARGUMENTS.
Continue the requested task across stages. A stage report is not a handoff to the user.

Match the request against existing specs first. On resume preserve work and start at the first
unmet dependency. For a new task follow the issue branch rule when applicable, choose a free
specs/NNN-name, and set SPECIFY_FEATURE_DIRECTORY. Run
`.specify/scripts/powershell/resolve-template.ps1 spec-template -Json` and fill TEMPLATE_CONTENT
in spec.md. Record the relative path as feature_directory in .specify/feature.json.
State the outcome, scenarios, boundaries and an observable check per acceptance criterion.
Verify against the request and rules. Resolve actual gaps with speckit-clarify, then plan.
