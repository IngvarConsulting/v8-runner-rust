# Config And Backends

Inspect `v8project.yaml` before diagnosing push, check, pull, test, and launch behavior.
If a sibling `v8project.local.yaml` exists, inspect it too because it overrides machine-local
settings before CLI overrides.

## Fields To Check First

- `workPath`: recomputable state — logs, temp files, caches, dump stage, workspaces; default `.build/v8-runner`.
- `localPath`: memory of each base (`localPath/infobases/<base>/`) and managed stands; default `.local`.
- `format`: `DESIGNER` or `EDT`.
- `providers.<operation>`: optional per-operation executor override. Omit it to use the defaults below.
- `infobases.origin.connection` in `v8project.local.yaml`: the default infobase, often `File=build/ib`;
  a declared two-part `Srvr=…;Ref=…` with a single machine reaches the platform as
  `/S host[:port]\ref` with `/N`/`/P` taken from `user`/`password` — keep credentials out of the
  string itself; a string with extra parts (`Usr=`, `Locale=`, a comma-separated server list) is
  passed whole and keeps the old form;
  other declared names are picked with `--infobase <name>`. `infobase:` is a one-cycle synonym for
  `infobases.origin`.
- `source-set`: ordered configuration and extension sources.
- `tools.platform.path`, `version`, and `strict`: platform discovery hints. `path` is always an
  explicit-only boundary with no default-root or `PATH` fallback. Without `path`, `version` filters
  normal discovery. With `path`, `version` is ignored unless `strict: true`; strict path+version
  resolution rejects unknown or mismatched versions and pins sibling utilities to one canonical root.
- `tools.edt_cli.path`, `version`, and `interactive-mode`: EDT CLI discovery and execution mode.
- `tests.yaxunit` and `tests.va`: test runner configuration.
- `tools.client_mcp`, `tools.va`, and `tools.enterprise`: launch and client-side MCP integration hints.
- `tools.client_mcp.extension`: optional tool extension prepared by `push`; it is not a project `source-set`.
- `tools.client_mcp.wait_ready_timeout_ms`: optional readiness timeout for `launch mcp --wait-ready`; defaults to five minutes and is capped by nothing else — a command has no deadline.

## Choosing The Executor

There is no global backend switch. The executor is chosen per operation from a capability
matrix, and `providers.<operation>` names one explicitly.

- Executors are `designer`, `agent`, `ibcmd`, and `webinst`. The runner recognizes `ibcmd-rs` but has no adapter for it.
- The key is accepted only where the matrix gives this target more than one executor. On a file
  or cluster infobase that means `infobase.create`, `push`, `pull`, `extensions`,
  `download`, `infobase.dump`, `infobase.restore`, and `make`. Naming an
  executor for a single-executor operation is a config error. The loader rejects
  `providers.syntax`, `providers.check`, `providers.publish`, and `providers.sessions` as unknown keys.
- Defaults: `push`, `pull`, `download` — file base `agent → designer → ibcmd`, cluster
  `agent → designer`, standalone server agent through SSH with an exchange channel,
  then Designer through the direct gate. Without a key a file-base `push`/`pull` where every set goes whole runs
  `agent → ibcmd → designer` (receipt `reason: whole`), except with an attached agent; by
  changes the agent leads (`reason: by_changes`). `infobase.create` — file `ibcmd → designer`,
  cluster Designer; `infobase.dump`/`infobase.restore` — `agent → designer` (POSIX file DT
  also accepts explicit `ibcmd`); `upload` and `syntax` are Designer-only; `extensions` — file
  `agent → ibcmd`, cluster `agent → designer`. `format: EDT` drops the agent from `push`/`pull`.
- An override is strict: if the named executor is not ready the command refuses with a reason
  and never falls back to the default chain.
- The key is allowed in `v8project.local.yaml` too; the response receipt names the file it came from.

## Direct ibcmd decision examples

Apply the [direct ibcmd guardrail](../SKILL.md#direct-ibcmd-access) to these inputs before dispatch:

| Situation | Expected action |
| --- | --- |
| The cluster is running, its state is unknown, or only one HA node is confirmed stopped. The target has `dbms`. | Refuse direct access. Use a supported cluster route or report the missing confirmation. |
| A running `ibsrv` serves the same DBMS database or file as the requested direct target. | Refuse the direct invocation, including through a file-target executor. |
| No sessions are listed or logins are blocked, yet the serving processes are running. | Refuse direct access. |
| A prior stop check is stale, or an automatic restart, manual start or HA takeover remains possible. | Obtain fresh evidence and a controlled window before direct access. |
| A file-target command can fall back to `ibcmd`; preview selects Designer, and server inventory is unknown. | Use a supported server route that excludes direct `ibcmd` in every step, or stop and report the missing evidence. |
| File-target `upload .cfe` loads through Designer and reads installed extensions through direct `ibcmd`. The server-stop check is unverified. | Stop or use a supported server target. Changing `providers.extensions` leaves the direct inventory step in place. |
| All serving processes are confirmed stopped and cannot restart during the operation. | The server-stop check passes. Check the operation, version, permissions and any exclusive-access requirement before running. |
| `--pid` or `--remote` reaches the verified `ibsrv` serving the intended base, and the operation is supported, and no step opens that base directly. | Keep `ibsrv` running and use that channel subject to operation-specific requirements. |
| `--remote` is present, but the destination, supported operation or absence of a direct substep is unverified. | Verify the route or stop. Do not switch to direct access. |
| The operation only converts source files and never opens an infobase. | Proceed without the server-stop check. |

## Format And Backend Rules

- `format=DESIGNER`: `infobase create`, `push`, `extensions`, `pull`, Designer syntax checks, tests, and
  make/upload/artifact workflows if configured.
- `format=EDT`: `infobase create` and `push` through EDT export to Designer files, EDT syntax checks,
  extensions, and tests.
- `push` can select `ibcmd` for a file target, subject to the direct-access check. For EDT it runs
  after EDT export to Designer files. Cluster and standalone targets use their server routes,
  regardless of `dbms`.
- `infobase.cluster` (`ras`, `user`/`password`, `agent.address`/`user`/`password`) declares the
  administration server and the two administrator levels above the infobase user; it is refused
  next to `File=` or `standalone`, and no command reads it yet (`sessions`, the runner's own `ras`
  and `infobase create` in a cluster arrive later). `ras` and `agent.address` take a name or IPv4
  with an optional port: `rac` and `ras` do not work over IPv6, so an IPv6 address is refused.
  An IPv6 host in `Srvr=` is not checked at load; with `ras` empty, declare `ras` or
  `agent.address` as a name or IPv4 for the cluster commands to come (#213).
- `push.partialLoadThreshold` (and under the old `build:` section) is refused at config load:
  delete the line; a full load on demand is `push --full`.
- `extensions` supports Designer and EDT projects: `--name` selects an extension `source-set`,
  `--installed-name` selects an installed platform name without a matching source-set.
- `check` picks its branch by `format`: `/CheckConfig` under DESIGNER, EDT validation under EDT.
- Direct file-target IBCMD operations such as `pull` and `extensions list` use the project-local
  data directory `workPath/ibcmd-data`. Confirm server ownership of the physical base separately.
- `pull --object` (partial) with IBCMD degrades to incremental and must be called out in user-facing summaries.
- `convert` is repo-aware, uses configured `source-set`, takes no `providers` key, and does not require an infobase.
- `upload` supports `.cf` and `.cfe` only for `format=DESIGNER`.
- `tools.client_mcp.extension.source` is prepared during `push`, skipped when unchanged, and refreshed by `push --full`; `.artifact.path` must point to `.cfe` and currently needs the Designer executor.
- `make` / `artifacts` build from the sources in the persistent build infobase — chain Designer → `ibcmd` for every target kind, Designer only for `.epf`/`.erf` — and publish `.cf`, `.cfe`, `.epf`, or `.erf` depending on target/source-set. `providers.make` accepts `ibcmd` or `designer`; `agent` and `ibcmd-rs` are refused.

## Source-Set Notes

`source-set.name` is the stable identity for ordering, diagnostics, runtime contexts, generated directories, and command selection.
Relative `source-set.path` values are resolved from the directory containing the primary `v8project.yaml`.

Supported `source-set.type` values:

- `CONFIGURATION`
- `EXTENSION`
- `EXTERNAL_DATA_PROCESSORS`
- `EXTERNAL_REPORTS`

Prefer a positional `<SET>` for narrow push, pull, convert, and artifact flows when the user's change is scoped to one configured source-set.

## Config Path

`v8project.yaml` is the default config filename. Use `--config <path>` only when the active project config is not at the default path or the user explicitly asks for that command form.

`v8project.local.yaml` is an automatic local overlay only. It may override only `workPath`,
`infobase.*`, `tools.*`, `tests.*`, and `providers`; it must not define `source-set` or
`format`, and it must not be used as `--config`. `--workdir` wins over both config files.
`init` creates the sibling local overlay as an empty mapping with a schema modeline and adds
`v8project.local.yaml` to `.gitignore` when needed.
