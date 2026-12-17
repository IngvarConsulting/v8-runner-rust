---
name: speckit-specify
description: Create a local specification or resume the matching v8-runner task.
compatibility: Requires spec-kit project structure with .specify/ directory
metadata:
  author: github-spec-kit
  source: preset:v8-runner
  version: 2.0.0
---

# Speckit Specify Skill

Follow AGENTS.md § Spec Kit for Codex and .specify/memory/development.md § Spec Kit.
Respect the requested deliverable. Continue implementation across stages without
asking for routine approvals. Use the direct path for local fixes unless Spec Kit
was requested or the change requires it.

Match the request to existing work first. Resume the first unfinished step without
overwriting files. For a new topic choose a free specs/NNN-name, set
SPECIFY_FEATURE_DIRECTORY and run .specify/scripts/powershell/resolve-template.ps1
spec-template -Json. Fill spec.md from TEMPLATE_CONTENT. Set feature_directory in
.specify/feature.json to the relative path. Record the outcome and how to verify it.
Preserve agreed issue criteria. Clarify remaining ambiguity, then plan.
