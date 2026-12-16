# Agent Rules for v8-runner

## Where to Look First

Before changing code in an unfamiliar area, read the two sections of
[arc42](.specify/memory/arc42/architecture.md) that answer questions
`rg` cannot:

- [Building blocks](.specify/memory/arc42/05-building-block-view.md) — what each module
  under `src/` owns and which way the dependencies point. Every block links to its code,
  so this is also the route from a responsibility to the code.
- [Runtime view](.specify/memory/arc42/06-runtime-view.md) — what actually happens, step by step,
  when a command crosses several modules, and at the command boundary with admission and
  cancellation.

These describe the system; they are not commitments and name no checks.

The agreed guarantees live in [`spec/rules/`](spec/rules/README.md). Read the rules of
the area you touch **before choosing a solution**: search `spec/rules/` with `rg` by
source path, subject and test name. A rule names its checks as `path::test_name`, or a `gap`
issue while it is not yet fulfilled.

Read next when the task reaches it:

| When | Read |
| --- | --- |
| Work continues from an issue | The issue **with its comments**, linked PRs; the umbrella plan #233 when the issue belongs to it |
| A test fails | Its rule: `rg -n -F '::<test_name>' spec/rules/`. Most tests have none, and a missing rule does not permit changing the behavior or deleting a meaningful test |
| A response form, a CLI flag, a config key or the MCP surface changes | `spec/rules/{wire,cli,config,mcp}/`; `README.md`, `docs/CAPABILITIES.md`, `docs/CONFIGURATION.md`, `docs/DEEP_DIVE.md` |
| Work touches a 1C platform adapter | [`references/1c/`](references/1c/README.md) — hidden from plain `rg` except the measurements file; use `rg -uu` or `git grep` |
| CI is red or does not start | The failed job's log if there is one, then [`scripts/test/README.md`](scripts/test/README.md) |
| Speed is measured on a stand: the runner against Designer, the agent or `ibcmd` | [`scripts/bench/README.md`](scripts/bench/README.md) — stands, scenarios and the measuring flag `E:\stands\.measuring` |
| The site under `docs/site/` changes | [`docs/site/README.md`](docs/site/README.md) |
| You need why something was chosen | Git history — it explains and does not bind. The removed decisions are at `4639a92~1:spec/arch/decisions/`; `DEC.<date>.<NAME>` is the file `<date>-<name>.md` in lower case |
| The fork's migration history or a `quarantine/*` branch | [`docs/provenance/upstream-migration/README.md`](docs/provenance/upstream-migration/README.md) — those branches are a locked record; never delete them |
| A skill this file requires is not available | Its source in the [development guide](.specify/memory/development.md#4-скиллы), section 4 |
| These routes themselves change | Update the [development guide](.specify/memory/development.md) in the same change |

A document written for agents that no route reaches is useless: link it from a route or
remove it. Knowledge every agent needs goes into a routed file, not into personal memory.

## Spec Kit for Codex

For new non-trivial tasks in Codex, follow the [project constitution](.specify/memory/constitution.md)
and the [Spec Kit steps](.specify/memory/development.md#spec-kit). Simple cosmetic edits and existing work
need no migration. Other agents keep their current workflow.

An implementation request covers the whole cycle. Run the project skills in sequence
(specify → plan → tasks → implement), including applicable checks and independent reviews.
Treat reports as progress. Never ask whether to advance, test, review, or fix in-scope findings.
Stop at the requested deliverable for research, planning or review only. Publication and
extra scope still need their own authority. Skip optional improvements outside the task.

**Owner decisions.** Before asking, check the request, prior answers in this chat, issue,
rules, public docs, tests and observed behavior. Resolve omissions from evidence.
Choose implementation details within existing responsibilities and guarantees yourself,
including files, private names, decomposition, test cases and corrective work. A strict
review class alone does not imply a new decision. Use clarify only for remaining ambiguity.
Ask the owner before a new product choice or unclear acceptance, a new architectural
decision (including ownership, dependencies and invariants), a rule change or exception,
or a process change. Describe concrete consequences, options and a recommendation.
Group related choices where permitted. Ask once per unresolved decision, using a single
channel. In non-interactive runs put the question only in the final response.
In chat, do not repeat a pending question in progress or closing messages. Reopen it
only if material facts change, clarification is required or a stricter gate mandates it.
Never infer consent from silence, a task file,
a different chat or a reviewer. Preserve stricter host rules including reference behavior,
personal approval, interproject contract gates and external actions.

**Progress.** Return an incomplete check to its responsible author or reviewer. Diagnose
and retry fixable failures. Block only dependent work unless a gate covers the whole task.
On pause record verified progress, decisions with sources, blockers and next steps in
tasks.md (or the current document before tasks exist). On resume match the goal and issue
against the actual spec and working tree. Do not select by branch or latest number alone.
Resolve the path yourself. If multiple goals still fit, ask about the intended outcome.
Resume the first unmet dependency without regenerating completed work.

After reading the sources above and following the issue branch rule when applicable,
use one local directory under `specs/` per task. Write the outcome, acceptance criteria and
explicitly required checks in `spec.md`. Use `plan.md` for the approach and applicable
rules. Get the owner's direct approval in this chat for any architectural decision
before implementing it. Include the required tests and review passes for the task
class in `tasks.md` and mark them complete only after verification.

Follow Constitution-only. Keep task files out of Git and available through delivery and
review. Before removing the working copy, preserve lasting requirements, acceptance
criteria and rationale in the project sources named in the constitution. Never link
from tracked documents to local task files.

Treat changes to this process, its checks and Spec Kit upgrades as separate owner-approved
work. Recheck the generated skills and run the acceptance scenarios in the development
guide before delivery. Keep local evidence private. CI checks consistency only.

Before any authorized push, verify the destination and outgoing files. From a full clone
with the exact outgoing tip checked out, run
`python3 scripts/test/check_spec_kit.py --outgoing-base <published-base>` for each tip.
Use the destination's published base, never a local unpublished ancestor. Stop on failure.
Inspect intermediate commits too. CI after upload cannot prevent disclosure.

GitHub Issues remains the backlog. When working from an issue, link it and preserve
its agreed criteria. Spec Kit templates do not override the review gate, authorize publication
or expand the scope of changes. Keep local diagnostics out of tracked documents.

## When a Rule and the Code Disagree

Code and tests show what happens; a rule states what must keep holding. When they disagree,
find the cause: an implementation defect, a missing or weak check, or an obligation that has
to change. Fix the first two in code and tests. Never weaken a test or rewrite a rule to match
the current behavior without the owner's decision. If the rule already carries a `gap`, the
divergence is known and its issue owns the fix.

The public docs — `README.md`, `docs/CAPABILITIES.md`, `docs/CONFIGURATION.md`,
`docs/DEEP_DIVE.md` — are the users' contract and follow the same order. When they disagree
with the code, decide which side is wrong: a defect in either is fixed; changing documented
behavior is a public-contract change under Task Classification. A change that adds a `gap`
about behavior users see names that gap, with its issue, in the public doc describing that
behavior.

If keeping a rule blocks the task, ask the owner in the session and show:

1. the rule and its exact wording;
2. the cost of keeping it;
3. the cost of changing it — which guarantees and consumers are affected;
4. both options, with a recommendation.

Do not start work that depends on the answer before it arrives; independent work may continue.
A decision the owner already made in this work needs no second approval. Record the answer as
a rule edit; while the code does not follow, the rule carries `check: []` and a `gap` issue.

## Branches for New GitHub Issues

Every new task that comes from a GitHub issue must start in a separate new branch created from the current `master`.

1. Before planning or implementing an issue, check the current branch and worktree status.
2. Update `master` and create a new feature/fix branch from `master`, unless the user explicitly names a different base branch.
3. Do not start work for a new issue in an existing feature branch, even if that branch is clean.

## Mandatory Review Requirements

Any review of Rust code changes is incomplete without explicitly applying the `/rust-expert-best-practices-code-review` skill.

1. The **review subagent** must independently apply the checklist and rules from `/rust-expert-best-practices-code-review` when reviewing Rust changes, even if a separate Rust expert subagent is also run in parallel.
2. The **Rust expert subagent** remains a required independent review pass before commit and is not replaced by a normal reviewer pass.
3. If a task includes Rust code review, refactoring, error handling, type safety, API design, or performance-sensitive changes, `/rust-expert-best-practices-code-review` is mandatory.
4. Missing a separate pass with this skill is a review policy violation; findings from it must not be ignored silently. Each finding must be fixed or explicitly recorded as an accepted waiver with a short rationale.

## Expected Result and Acceptance Criteria

When you file an issue, state its expected result and an acceptance section. The result says
what changes for the user of v8-runner (a person, or an agent through the CLI, MCP or
`SKILL/SKILL.md`) or for the agent developing it. The acceptance section — «Приёмка»; the
older headings «Критерий готовности» and «Готово, когда» count too — is a list of checkable
statements: which test, rule `check`, scenario of the target model (#233; for the site, the
issue's lines removed from `scripts/site_matrix_known.txt` with `scripts/site_matrix.py`
green), or live run on the platform will prove the work done, and — only for what no check
can show, such as wording — which reviewer conclusion. A live run states its command and
result in the PR; a new fact about the platform itself goes into
`references/1c/confirmed-runtime-measurements.md`. For a defect the criterion can be a
reproduction that shows the expected behavior after the fix, kept as a regression test when
it does not need the platform; for a measurement, the facts the record must state. If the
result or the criteria are not clear yet, ask the owner in the session instead of filing an
issue with an open question.

Before taking a task into work, be able to name its result and the check that proves it
without guessing the author's intent. Read the area's rules first: the proving check is often
an existing rule's `check` or the `gap` the work closes. When the result and the check are
obvious, name them in one sentence of the plan or the first reply; for a simple cosmetic edit
the request itself is the criterion. A criterion already agreed in the issue, in an agreed
rule (its `check`, or the `gap` the work closes), or in this work is not agreed again. When
the result or the criterion is unclear or needs a product choice, ask the owner in the
session before implementing: the options, their cost, and a recommendation. A conflict with
an agreed rule follows [When a Rule and the Code Disagree](#when-a-rule-and-the-code-disagree).
Record the agreed criterion in the PR description; update the issue only when the owner asks.

## Task Classification

Use these categories to decide which review gates apply.

| Task type | Definition | Required sidecar pass when available |
| --- | --- | --- |
| Simple cosmetic edit | One file; spelling, formatting, wording, or comment-only cleanup; no semantic change to rules, specs, public contracts, command behavior, examples, fixtures, or tests. | Self-review is enough. |
| Non-cosmetic docs or rules | Documentation that changes agent obligations, user workflows, CLI/MCP/config contracts, `SKILL/SKILL.md`, `AGENTS.md`, `spec/`, architecture docs, examples, or acceptance criteria. | Reviewer subagent; skeptic subagent when the edit changes rules, specs, architecture descriptions, or public contracts. |
| Rust implementation | Any `.rs` change, generated Rust, or test/fixture change that affects behavior. | Tester subagent for meaningful behavior risk; reviewer subagent; Rust expert review when Rust review/refactoring/API/error/performance is involved. |
| Public contract or architecture change | Changes to CLI/MCP surface, `v8project.yaml`, output/error contracts, `workPath`, source-set behavior, platform adapters, parsers, change detection, or documented invariants. | Explorer, skeptic before implementation, tester, reviewer, and reconciliation against the rules in `spec/rules/`. |

If a task fits multiple rows, apply the strictest row. If subagent tooling is unavailable, the main agent must perform the check locally and explicitly record the fallback.

## Mandatory During Work

For non-trivial tasks as classified above, use subagents during research and verification, not only before commit, when subagent tooling is available in the current environment.

1. **Explorer subagent** - for repo-wide file search, reading and gathering evidence, and finding affected modules, interfaces, and contracts.
2. **Tests/Tester subagent** - for running tests, smoke checks, and other verification (`cargo test`, targeted suites, integration checks).
3. **Reviewer subagent** - for independent review of risks, architectural consequences, and completeness when a task touches multiple modules, public contracts, or complex refactoring.
4. **Skeptic subagent** - for adversarial review of non-trivial plans, rule/spec changes, public-contract decisions, broad refactoring proposals, and workflow/rule changes before implementation begins.
5. If subtasks are independent, run them in parallel. The main agent must integrate the results instead of doing all search and verification only locally.

The purpose of this rule is to keep implementation, search, review, and test evidence in separate independent passes while speeding up work in a large repository.

## Review Gate

Apply this gate at the stated phase for non-trivial changes, especially when they touch CLI contracts, `v8project.yaml` configuration, use-case orchestration, the domain model, platform/process adapters, MCP server/tools, parsers, change detection, output/reporting, fixtures, or public workflows documented in `SKILL/SKILL.md`.

1. Keep deterministic operations in the main session: project rule and specification updates, final verification, reconciliation of findings, staging, commits, and accepted-waiver records.
2. Before implementation begins, run `skeptic-review` for non-trivial plans, rule/spec changes, architecture changes, public-contract changes, broad refactoring, or workflow/rule changes. Critical or high skeptic findings block implementation until fixed or accepted by skeptic re-check; they cannot be waived by the agent alone.
3. For non-trivial, cross-module, or output-contract changes, run a fresh reviewer subagent on the current repository state before marking the task complete or committing. Findings must be fixed, re-reviewed, or explicitly recorded as non-actionable for the current task.
4. Accepted waivers or accepted risks require explicit user/maintainer approval or an existing rule. Record them in the final response or task notes; if they affect a public contract or an architecture invariant, record them in the relevant rule under `spec/rules/` before commit.
5. Before completing a non-trivial implementation that changes interfaces, adapters, public contracts, shared behavior, or multiple modules, review the actual diff with `codebase-design`: verify that added modules, interfaces, seams, and adapters remain deep, match the approved plan or decision, and do not introduce shallow pass-through layers.
6. Treat these as blocking codebase-design findings when they duplicate an existing owner or public contract shape in the touched area: one-field wrappers, mirrored DTOs or enums, compatibility adapters without real external translation, duplicate registries or mappings, repeated readers/parsers/normalizers/loaders/scanners, alternate barrel/re-export surfaces with duplicate ownership, and multi-hop conversion chains. Exceptions are allowed only for a concrete external contract, a distinct invariant, an intentional crate-facade re-export, or a recorded project decision.
7. For cleanup work that removes duplication, enforces an invariant, or closes a documented regression in an area governed by a rule, a cleanup note, an issue/PR note, or a guardrail test, require a `Reintroduction guard`. The guard must name the root cause, the single owner, and a way to detect the same problem reappearing under a different name. The guard may be a test, architecture guardrail, lint/check, fixture/snapshot, or explicit review checklist entry.
8. Before completion or commit, reconcile only against artifacts explicitly cited by the task or directly relevant to touched files/public contracts: approved plan, the rules in `spec/rules/` that govern the touched area, other relevant `spec/` architecture documents, issue/PR notes, skeptic review, or explicit task notes. Compare the actual diff against the stated contracts, invariants, ownership rules, data-flow paths, conversions, mappings, registries, and public re-exports; verify that promised deletions happened. An unlisted addition or retained duplicate requires updating the relevant plan or decision and repeating review before commit.
9. Actionable non-trivial findings must be fixed, re-reviewed, waived by the rule above, or marked out of scope only when they are unrelated to the current task. When worker subagents are available, use at most one focused worker/fix pass per related finding group before re-review.

## Repo-Local Skill

`SKILL/SKILL.md` is the skill for using `v8-runner` in other 1C projects. When implementing tasks, update it if commands, workflows, configuration contracts, constraints, or diagnostic practices that matter for external use change.

Changes to `SKILL/SKILL.md` must be short, dense, and practical: add only applicable instructions, without restating internal implementation details or bloating the reference.

## Commit message format

```
feat(scope): short description

- bullet points of what was done
```
