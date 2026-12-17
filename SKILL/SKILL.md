---
name: v8-runner
description: "Use when Codex needs to operate v8-runner on local 1C projects from the CLI: configure v8project.yaml, initialize infobases or EDT workspaces, build Designer or EDT sources, run syntax checks and tests, dump infobase changes, convert source formats, load or export artifacts, launch 1C clients, or choose safe 1C automation command sequences."
---

# v8-runner

Use this skill to operate `v8-runner` as the automation layer for local 1C development projects.

Keep this file as the decision entrypoint. Load only the reference file that matches the task:

- `references/command-selection.md` for choosing the right command sequence.
- `references/config-and-backends.md` for `v8project.yaml`, source sets, formats, per-operation providers, and backend limits.
- `references/project-workflows.md` for common push, check, pull, launch, and source sync workflows across Designer and EDT projects.
- `references/file-and-artifact-workflows.md` for pull, convert, upload, make/artifacts, and staged publication.
- `references/testing.md` for YaXUnit, Vanessa Automation, syntax checks, and artifacts.
- `references/troubleshooting.md` for setup failures, stale state, and environment diagnostics.

## Command Form

Use the available `v8-runner` binary directly. If it is not on `PATH`, ask for the binary path or use a project-provided wrapper script.

`v8project.yaml` is the default project config name. A sibling `v8project.local.yaml` declares the project's infobases (`infobases` map, `origin` by default) and holds machine-local paths, credentials, tools, tests, and MCP settings. Do not pass `--config v8project.yaml` unless the user explicitly wants a non-default command shape or the active config path differs from the default; never pass `v8project.local.yaml` as `--config`. Relative paths in both files resolve from the directory of `v8project.yaml`, also when `--config` points into a nested directory.

Generated `v8project.yaml` files include a `yaml-language-server` modeline that points to the published `master` JSON Schema artifact. `init` and `clone` also create sibling `v8project.local.yaml` with the local overlay schema modeline and add it to `.gitignore` when needed, together with `.dump-*.lock*`; the file is the project directory's `.gitignore` (the `init` working directory — run `init` from the project: an `--output` outside it is refused before anything is written, and a failed `init` leaves no file changed — or `clone --project-dir`, never a worktree root above it; unanchored patterns cover every source set and a nested `--output`), and only a `.gitignore` inside the worktree counts as coverage, not `.git/info/exclude` or a global excludes file.

Use JSON output only when another tool, script, or final answer needs structured results:

```bash
v8-runner --json-message push
```

Use text output for direct human diagnostics.

Use `v8-runner version` or `v8-runner --version` to check the installed application version; it does not require `v8project.yaml`.

Useful global flags:

- `--version` to print the application version and exit.
- `--config <CONFIG>` when the active config is not `./v8project.yaml`.
- `--json-message` for machine-readable CLI envelopes. On Windows, responses name paths without `\\?\`; a shown path over 260 characters or with a name like `con.cf` may not open in an external program. Only `ready.target_path` and `ready.stage_path` of `--publication-stdio` may keep the prefix, so do not byte-compare them with `result`.
- `--json-message --events -` streams NDJSON as the command runs. `step` has `phase`, `set`, `step_index` and a growing `step_count`. On an apply retry, `retry_of_step_index` points to the preceding attempt in this stream. In v2, an `agent` progress event may carry a native `percent` and the matching `step_index`. Show the phase when the percentage is absent. `agent.text` is masked diagnostics. `cancel` reports a request to stop. Read the final one-line envelope for the outcome. This stream is unavailable with `--publication-stdio` or `mcp serve`.
- `--workdir <WORKDIR>` overrides `workPath`, including a value from `v8project.local.yaml`. On Windows, an existing file before `..` is refused before the directory is created, including in preview.
- `--infobase <NAME|CONNECTION>` to work with another declared infobase or an ad hoc connection string; defaults to `origin`. An ad hoc string carries nothing the output masks: `Usr=`, `Pwd=`, `Wsn=`, `Wsp=`, `Wsppwd=`, `Password=`, `WspUser=`, `/N`, `/P`, `/WSN`, `/WSP`, `/UC`, `/AccessToken`, a user or password in a `ws=`/`/WS` address — anywhere in it, glued forms included (so `/Proxy` is refused as `/P`) — is refused with `invalid_argument`; declare the base with `user`/`password` under `infobases.<name>` in `v8project.local.yaml` and pass its name.
- `--clean-before-execution` to clear logs before execution.
- Use `--source-history-stdio` on `status`, `push` or `test` only with a trusted JSONL v1 client tracking external edits. Report gaps, retain events until `stored` advances, and check `terminal.result`. Preview never persists the index.
- Use `-v` / `--verbose` to trace exchange steps on stderr alongside JSON. Read the final platform, client wait and remaining wall time separately. Nested steps overlap.
- `--log-level <error|warn|info|debug|trace>` for diagnostics.
- `--no-color` for plain text output.

## First Pass

1. Check whether `v8project.yaml` exists in the 1C project root.
2. If it is missing and source files already exist, run the narrowest `v8-runner init ...` command that fits the project shape. Generated relative `source-set[].path` values use `/` on every OS and are relative to the generated YAML, including with a nested `--output`.
3. If it is missing and the only goal is to export CF/CFE/DT from an existing infobase, create a
   minimal `v8project.yaml` with `format`, platform discovery settings and
   `source-set: []`, plus a sibling `v8project.local.yaml` with `infobases.origin.connection`; do not bootstrap project sources that the user did not request.
4. If it is missing and the current source of truth is an existing infobase that must become
   project sources, run `v8-runner clone --from <CONNECTION> --platform-version <VERSION>`.
   It writes only into an empty directory (nothing but `.git`); a non-empty one is refused with
   exit code 2 before anything is written, unless `--force`.
   Add `--dry-run` first: it names the four paths it would write and the dump utility it found,
   and creates nothing — not even the project directory.
5. If it exists but the worktree has its own infobase to point at (a new worktree, a copied `v8project.local.yaml`), run `v8-runner init --infobase "File=.local/db"`: it leaves `v8project.yaml` untouched, writes only the local layer, and keeps the previous `origin` with its credentials as `upstream` (refused if `upstream` exists).
6. Inspect generated `v8project.yaml` and keep machine-local overrides in generated `v8project.local.yaml`.
7. Run `v8-runner infobase create` only when the infobase does not exist yet (an existing file base is refused, exit 2); `infobase create --recreate` replaces this copy's base (CLI only): a file base loses only its top-level `1Cv8*` entries (other files stay), a runner stand over its own PostgreSQL (`dbms.managed`) loses its database and cluster registration; an open base → `infobase_sessions` (exit 3, `error.sessions`, nothing removed, close the sessions — the runner ends none), a running own `ibsrv` → `next: standalone stop`; a failed creation puts the old base back with its memory erased (`pull <SET> --force`/`push --force` next); `data.removed` lists every part; `--dry-run` names them and idle live agents to stop. File base: `ibcmd` (else Designer) builds it with the main configuration (EDT sources are converted to XML first, after the workspace import), memory knows that set, the first push sends the rest. Cluster: probe the registration via RAC before Designer `CREATEINFOBASE`; with Designer missing, `rac infobase create` is the fallback. Needs `infobase.dbms` `kind`/`server`/`name`/`locale` (+ `user`/`password`; PostgreSQL custom port: `server: "host port=N"`) and, if the cluster has administrators, `cluster.user`/`password` in the local layer; the base is empty (scheduled jobs denied, `SchJobDn=Y`) and the first push is full; `CrSQLDB=Y` silently takes an existing database of that name, so check the DBMS first; `providers.infobase.create` on a cluster is a config error. Standalone server: refused with the `ibcmd server config init` + `ibcmd infobase create` recipe. EDT format also imports the workspace. `infobase create --from <declared base>` copies another base with its data: Designer `/DumpIB` to `workPath/copies/<base>.dt`, the source locked for the whole command (a source busy with another command → `infobase_busy`; it must be free of sessions too — the runner ends none; a failed snapshot names the recipe: close Designer/clients of the owner copy, or `sessions deny`/`terminate` … `allow` in a cluster), then the image is loaded: file base — `ibcmd infobase restore` on POSIX (sessions checked), Designer `/RestoreIB` when `ibcmd` is not found, on Windows or with `providers.infobase.create: designer` (the receipt names the skipped `ibcmd`); cluster — `CREATEINFOBASE` + `/RestoreIB`; `data.source` names base and snapshot. In a cluster the preview and answer warn: `CrSQLDB=Y` takes an existing database of that `dbms.name`, and the image overwrites its data — check the name. The copy keeps the source's infobase users: declare one of them at the copy's section. Standalone source or target: refused with a recipe. Pushes after a copy are full and not refused for memory until every set has been pushed (a `push <SET>` of one set keeps the copy mark); until then no refusal offers `pull`. `providers.infobase.create` naming an executor that cannot load the image (not `designer`/`ibcmd`, or `ibcmd` on Windows) is refused before the snapshot.
8. Run the narrowest validation command that answers the user's goal.

Minimal infobase-only shape (two files):

```yaml
# v8project.yaml
format: DESIGNER
source-set: []
```

```yaml
# v8project.local.yaml
infobases:
  origin:
    connection: "File=/absolute/path/to/ib"
```

A standalone server (`ibsrv`) is declared by an `infobases.<name>.standalone` section; the runner never starts or creates it. Declare its direct gate `connection: 'Srvr=<host>:<--direct-regport, 1541>;Ref=<--name>'` (with `standalone: {}` when there is no SSH gate): the Designer then serves `push`, `pull`, `download` (also `--state db`), `upload`, `check`, `infobase dump|restore` with files on the runner's side. `standalone.gate: host:port` adds the agent through the SSH gate (second in the chain, the only one for `extensions`) and needs `standalone.exchange` (`sftp` or `{ dir: … }`) when no direct gate is declared. An operation with no declared way is refused as `validation` naming the key to add.

`infobase:` in either file is a one-cycle synonym for `infobases.origin` and warns. `init` in a project whose `v8project.yaml` still has `infobase:` treats it as the declared `origin` (merged field by field with the local one) and never edits the project file; `--infobase` moves that effective section to `upstream` in the local layer and warns (key names only) when the project section has fields besides `connection`, since the loader still merges them into the new `origin`: move `infobase:` to `v8project.local.yaml`.

Useful setup commands:

```bash
v8-runner init
v8-runner init --infobase "File=.local/db"
v8-runner init --format edt
v8-runner clone --from "File=/path/to/ib" --platform-version 8.3.27
v8-runner tools download yaxunit --sources
v8-runner tools download vanessa
v8-runner tools download client-mcp --sources
v8-runner infobase create
```

## Default Use-Case Routing

- For a hierarchical DESIGNER configuration or extension rooted at the project (`path: .`), `push` and `status` consider `Configuration.xml` and subdirectory payload. Adjacent project files stay out of partial load lists and full SFTP transfer. Root .git and .build are also excluded under case aliases confirmed by the filesystem.
- Source files changed and infobase may be stale: run `v8-runner push`. With a prior file snapshot, it sends root edits, added objects and confirmed whole-object deletions in a partial load; an edited common-module, form or object module (`ObjectModule.bsl`) goes alone, without unchanged object/form XML (an agent over SFTP still sends the XML). Deleting a module, help or template payload of a retained object uses a full load. If `ibcmd` refuses a long partial command line, select `designer` or `agent` in `providers.push` when available.
- Minimum platform is 8.3.24: a lower one whose version is visible from its install path is refused before it starts (`environment_unavailable`, previews too); `platforms` names the reason in `warnings`. A path without a version is not checked, and a platform below the minimum may hang there. Below 8.3.27 `infobase restore` skips the agent for the Designer; `providers.infobase.restore: agent` refuses there. With several platforms installed, point `tools.platform.path` at the version directory.
- Before creating a project, `v8-runner platforms` lists installed versions and tools without YAML. On Windows it searches per-user installations under `%LOCALAPPDATA%\Programs`. To inspect a custom installation or Windows `common` launcher directory, use `v8-runner --json-message platforms --platform-path <PATH>`. Pass the selected utility's `version` and `installation_root` to `clone --platform-version` and `--platform-path`.
- Which platform will run: `v8-runner platforms` (starts nothing) lists installations with components, the sources format, and per utility the chosen one with `chosen_by` (`version`, `source_format`, `newest`). Without `tools.platform.version` the release writing the sources format (root `version` of the main set's `Configuration.xml`) wins over the newest; an unknown format or a missing release falls back to the newest with a `warnings` entry — set `tools.platform.version` then. To forbid that fallback set `tools.platform.version: sources` (DESIGNER projects with a main set; with `path` the release is required there too; `strict: true` keeps its boundary guarantees): every command that would locate the platform (also `status --deep`) then refuses before starting with `platform_release_missing` (kind `environment`, exit 2; MCP `runtime_failure`) when the format's release is not installed or the format is unknown/unreadable; `error.platform_release` carries `source_format` (version, file, release) and `installations`. Map it to "install that release"; a missing component inside an installed release stays `environment_unavailable`.
- A generated projection of a checkout (a separate config dir an integration runs `pull` from) names the checkout in its `v8project.local.yaml` as `working-copy: <dir>`; the owner marker then treats it as that checkout (no "another working copy" warning on its own base). The named dir must declare the same infobase, else `validation` before the platform; the key is refused in `v8project.yaml`.
- Unsure how the sources and the base relate: run `v8-runner status` (memory only, no platform, works without one) — per set `memory` (`none` → `push` is refused `untracked_base`), the recorded generation, `changed_files` and `detection` (`git`/`git+fsmonitor` — git named the changes; `scan` with `reason` — every file was read); for a file base `holders.owners` — the live copies holding it (gone ones are not listed; `this_copy`, `this_machine`), so an owner other than this copy means writes will hit another copy's base; `status --all` for every declared base. `status --deep` asks the platform (the `push` executor): `base.comparison: moved_ahead` means a `push` that loads this set without `--force` is refused `non_fast_forward` — pull first; `extensions.installed[].source_set: null` with `tool: false` is an extension of the base with no project set (names match case-insensitively); `base.unapplied: true` means the base holds loaded but not applied changes (`apply` them or `reset`), `null` — not known (agent). It writes no memory, only logs; in a git working tree its `git status` may refresh file stats in the git index, as a plain `git status` does. An ad hoc `--infobase` connection string is not listed by `--all`. Read the generation executor in `data.provider`, including `endpoint.live` for a managed agent; when it is the agent, the same session lists the extensions (`extensions.provider` names the agent, no `ibcmd` process) unless `providers.extensions` names another executor. CLI only.
- An ordinary extension `push` (including `--no-apply`) requires `ibcmd` and a matching loaded-generation baseline from `ibcmd`. Establish the baseline through `pull` with `ibcmd`. Other providers require explicit `--force` for extension loads. `--force` bypasses generation checks with every provider; ownership and locking still apply.
- `v8-runner diff` lists metadata version changes against the runner's copy of the main set's `ConfigDumpInfo.xml` without exporting sources. `data.full_dump: true` means the platform could not enumerate changes. After `push` every loaded object is listed until a pull refreshes the copy. The `--against` report is UTF-16LE with a BOM. `diff --against db|vendor:<name>|<file>` returns the full Designer TXT report path in `data.report`. Quote names and paths containing spaces. An explicit `providers.diff: ibcmd` cannot produce a report. CLI only.
- `push` checks, in order: who holds the base, memory of it, its generation. No memory for a set (fresh `localPath`, even an empty base; memory of another base or directory counts as none) → `untracked_base` (exit 3; also for `push --full`, `push --dry-run` and `test`): run `pull <SET>` if the base is right, `push --force` if the sources are; `infobase create`, a full `pull` and any successful push write memory. Base moved ahead of the recorded generation → `non_fast_forward` (exit 3, `base_generation`/`local_generation`, `next: pull <SET>`); a server base may have been changed by another copy. After taking a base over (no marker / gone owner) the only way out until the first push is `push --force`. `push --force` loads every selected set in full and overwrites the base; it is the only way past the memory and generation checks (`--full` is checked too); CLI only, not in MCP.
- A `pull` message saying the infobase was changed while being dumped: the next `push` is refused `non_fast_forward`; pull again before pushing. A failed push leaves the base unverified: if its generation moved, the next push is refused naming the failed load — pull or `push --force`.
- Only one source-set changed: name it positionally (`push <SET>`, `pull <SET>`, `make <SET>`, `download <SET>`, `convert <SET>`). A positional value is always a source set, never a base: name the base with `--infobase`. For `push`, an extension's `dependsOn` includes its declared dependencies in the plan before the extension. Run a dependency plan with application enabled since `--no-apply` is refused. In a project with both declared dependencies and multiple configurations, choose a source set before pushing to an infobase.
- Check login before a pull with `v8-runner --json-message infobase check` (MCP: `check_infobase`). Success reports `data.platform_version`. `infobase_not_found` confirms a missing local database file. CLI `credentials_rejected` and `infobase_designer_busy` identify exact probe refusals. `connection_failed` leaves the cause open.
- File base without project sources: `infobase create --empty` creates an empty base, `infobase create --input <file.cf>` applies the configuration, and `infobase create --input <file.dt>` restores a full snapshot. These flags conflict with `--from` and `--recreate`. On Windows, DT creation requires one `File=…` or `/F <path>` address. The runner preserves supported platform options such as `Locale` and `/L`. Quote a path containing `;` as in `File="folder;copy";Locale=ru`. A failed restore before publication leaves the final infobase untouched. Retry after fixing the cause. If the response reports uncertain publication or leftover files, check the named paths before retrying. On an exact Designer license refusal during DT restore, `platform_failure` carries `data.platform_cause: "platform_license_unavailable"`. To obtain sources from the new base, declare a set and run `pull <SET> --force`.
- Package vs whole base: `.cf`/`.cfe` is `download`/`upload <FILE>`, `.dt` is `infobase dump`/`infobase restore`; `infobase dump --output *.cf|*.cfe` is refused before the platform starts and names `download`; `upload *.dt` names `infobase restore`. `download --state db` takes the database configuration through Designer or `ibcmd` (chain order); `providers.download: agent` and a standalone server (agent only) refuse it with `capability_unavailable` before the platform starts.
- Change detection compares bytes of every selected regular source file, including edits with the same size and exactly the remembered old mtime. A timestamp change with identical bytes does not require loading. Cancellation during pre-load analysis stops without full-load fallback or changing memory; successfully completed steps/publications still record memory after deferred cancellation.
- After successful full `pull` in `DESIGNER` format, the next unchanged `push` skips loading for the same named base/source set. If the response says sources were published without updating hash memory, repeat full `pull`; do not repair a failed pull by pushing old sources.
- The agent reaches project directories through a symlink, or a junction on Windows without the symlink right. Where neither is possible, as on a network path, `pull` without `--force` refuses with kind `environment`: name another executor in `providers.pull`.
- An integration that owns full XML publication uses `pull <SET> --force --publication-stdio <STAGE>` with the original source-set path and workPath. Follow the two decisions and terminal states in [the protocol](https://github.com/IngvarConsulting/v8-runner-rust/blob/master/docs/CAPABILITIES.md#внешняя-публикация-полной-выгрузки); acknowledge `published` only after publishing the verified stage. The caller owns stage cleanup. After `published`, `result.data.losses` names what the replacement destroyed, as with plain `pull --force`.
- For an unpublished snapshot of a named file or direct cluster infobase, add `--snapshot-only` to the full-pull protocol and reply `rejected` to `ready`. Preview uses `--snapshot-only --dry-run` without a stage. Cluster snapshots are for viewing and have no merge receipt. File snapshots require `ibcmd`; `providers.pull` still applies to ordinary pulls. For a named file base, add `--prepare-merge-baseline`. Use `ready.merge_baseline.id` with `pull <SET> --check-merge-baseline <UUID>` before saving and `pull <SET> --accept-merge-baseline <UUID>` after saving. Keep the same project, profile, base, set and workPath. An unavailable unaccepted receipt needs a new fetch. A confirmed retry returns `accepted` without rewriting memory. `--snapshot-platform-from-sources` resolves an unpinned version for the current call and preserves the project recipes.
- `workPath` defaults to `.build/v8-runner` beside `v8project.yaml` (`init`/`clone` no longer write the key; an explicit `workPath: build` stays as is) and holds only what the runner recomputes: logs, temp, caches, the dump stage `workPath/stage`, the EDT Designer snapshot `workPath/infobases/<base>/designer/<set>` (lost → the next EDT pull is full). Deleting it keeps the memory. The runner puts a `.gitignore` (`*`) into `workPath` and into a `.build/` it creates itself. `pull` stages dumps in `workPath/stage` and publishes by rename, so the set directory and `workPath` must share a volume: otherwise `pull` is refused before dumping, nothing written — `work_path_on_another_volume`, kind `validation`, exit 2 (MCP `invalid_argument`); move the set or `workPath` onto one volume.
- Memory (hashes, version-file copy, generation ledger, new-owner and copy marks) lives per base under `localPath/infobases/<base>/` (default `.local`); an ad hoc connection string is remembered under `@<hash>` of its credential-free address, so repeating the same string continues with its memory. Foreign memory (another base or directory) counts as none: `push` is refused `untracked_base`, also with `--full` — `pull <SET> --force` if the base is right, `push --force` if the sources are right. Memory from older runner versions (including `workPath/infobases/`) is not read or migrated: after upgrading run `pull <SET> --force` once per set (or `push --force`); until then `push` is refused `untracked_base`. The old `build/` directory is left alone; delete it by hand.
- Full `pull` refuses a target containing `workPath` or `localPath`, including symlink aliases. EDT export cache stays shared.
- `localPath` (top-level key, project file or local layer, default `.local` beside `v8project.yaml`; `--workdir` does not move it) holds the personal state of the working copy: data, records and ports of managed stands under `localPath/infobases/<base>/managed/` and the default file base of `init`, `File=.local/db` (a declared `origin`, like an old `File=build/ib`, is kept). Deleting `workPath` keeps stands, bases and the memory of the base: the next `push` goes by changes. The runner writes `.gitignore` (`*`) into it; it never touches the project's `.gitignore` — add `/.local/` there yourself. `localPath` must not hold the project or a source set, nor overlap `workPath` or `standalone.exchange.dir`. `dbms`/`cluster`/`standalone` `start|stop|restart` take `<localPath>/.lock` after the `workPath` lock. A copied `.local` never adopts the original's running servers: records remember their directory and project. A `localPath` shared by two projects does not share the stand: it belongs to the project that first raised it, stopped or not, and the second project's stand commands, `infobase create` and working commands on that base are refused `workspace_busy` naming the first; give each project its own `localPath`.
- A Designer `pull` by the version file in Git checks actual destinations and deletions after staging. Unrelated edits stay. Outside Git, for partial dumps, without a usable version file and for EDT replacements, save work across the directory before pulling. Unresolved removals require another pull even with an unchanged generation. If a conflict leaves a recovery directory, compare both copies before retrying. Replacing or deleting files requires `localPath` on the source volume. On Unix remove the reported `localPath/pull-recovery-*` manually after verifying the files and closing editors. `--dry-run` lists potential losses across the directory. `pull --force` replaces the tree and reports the exact count and first 20 paths in `data.losses`. After `pull --force` a `.dump-backup-<run>` beside the set may stay for a while (git ignores it); the runner removes it in the background or on the next `pull`, do not delete or commit it. On Windows that background process keeps `v8-runner.exe` busy for some tens of seconds after `pull --force`: replacing or updating the runner binary fails until it ends.
- If Windows refuses a directory rename during full pull, use the source and destination in the error to locate the failing operation. If a process is holding a file open without delete sharing, release the handle before retrying.
- `pull --all` pulls every configuration/extension set (each as `pull <SET>`, `--force` replaces each) and asks the infobase which extensions it has: one without a set is pulled whole into `src/ext/<Name>` (relative to `basePath`) and then appended to `source-set:` of `v8project.yaml` (comments kept; commit it with the new directory); disabled ones too, `tools.client_mcp.extension` never. The planned project is validated before the first dump. `data.declared` names the new sets, `data.not_installed` the project's extension sets missing from the base (skipped). An extension named like a Windows device (`CON`, `AUX`…) gets no set: it is listed in `data.not_declared` with the reason; the same for one whose `src/ext/<Name>` would nest in (or hold) another set's directory; declare it by hand under another path. A leftover `src/ext/<Name>` with uncommitted files (crash between dump and declaration) is refused: commit or move it, or declare the set by hand; `pull --all --force` would replace every set. `--dry-run` starts no platform: `declared: null`, only the configuration set previewed, extension sets in `if_installed`. CLI only; not combinable with a set, `--extension` or `--object`.
- `ConfigDumpInfo.xml` lives only in the runner memory (`localPath/infobases/<base>/dump-info/<set>/`), never in the source directory: pulls dump into `workPath/stage` by that copy and lay everything but the description over the directory; `push` passes no `-updateConfigDumpInfo`; it fetches a fresh description into the runner memory (`-configDumpInfoOnly`) after a full push, a push of 1000+ files (modules and object descriptions alike), or one after which the next pull would dump in full (object deleted or renamed, configuration renamed, `Ext/Predefined.xml`, `Ext/Flowchart.xml`; an added object or a configuration property edit counts too); after any other push the next pull re-dumps what was loaded. A `ConfigDumpInfo.xml` left in the sources by older runners is neither read nor touched and need not be ignored or untracked; do not use it for manual Designer dumps. No usable copy (first pull, a recloned or recreated source directory, a base the runner cannot remember) or one without a root `version` turns a plain `pull` into a full dump over the directory before the first work command to the platform (`mode: FULL`, `mode_reason: version_file`, details in `message`; `--dry-run` shows the same). It removes no extra files and records no hashes (the message says so); `pull <SET> --force` aligns fully. A recorded format version other than the one the platform writes (8.3.24 → 2.17, 8.3.25 → 2.18, 8.3.26 → 2.19, 8.3.27 → 2.20, 8.5.1 → 2.21, 8.5.4 → 2.22) also turns the dump full, and a load from a newer format is refused before the platform starts — only for a platform in the measured table whose version is visible from its install path (`…/8.3.27.2074/bin/1cv8`); other platforms are not compared. That full dump also goes through `workPath/stage` and is laid over the directory, so extra files stay.
- A `pull` answer names `requested_mode` and the `mode` that happened. Designer and agent count verified byte matches by their staged timestamps even when the original stays in place. A dump covering every file of the set gives `mode: FULL`, `mode_reason: platform_rewrote_all`. A failed listing gives `mode: UNKNOWN`. `ibcmd` tries `export --base` directly. If the platform requires a full export, the runner retries in a clean stage and reports `FULL` with `platform_forecast`. Object selection still requests a forecast. Decide on `mode`/`mode_reason`, not on `message`.
- For a single cluster address, CI can pass the same temporary `V8TR_MAINTENANCE_CODE` to CLI `sessions deny`, individual CF/CFE downloads, DT dump or `restore --replace`, and `sessions allow`. Designer receives it via `/UC`. Keep it secret. [Check any pending restore](../docs/CAPABILITIES.md#sessions) before reopening access.
- To restore a preconfigured permission code, keep the same account state through `sessions allow`. Across containers share `localPath` and pass the same fresh random UUIDv4 (32 hex digits without hyphens) in `V8TR_MAINTENANCE_CODE` for the whole window.
- Cluster maintenance: `sessions list`, `sessions deny [--jobs]`, `sessions terminate --all` (skips RAS, system jobs and Designer), then `sessions allow` in the same project. Use explicit `cluster.ras` or the exact server build on Windows/Linux. For `deny/allow` supply infobase credentials when RAC supports them. RAC 8.5.4 without those flags uses cluster rights and checks the state version on update. Designer still needs its own infobase login. Supply cluster credentials if the cluster requires authentication. For external standalone `sessions list|terminate`, set `standalone.host-fingerprint` to check the key before sending infobase credentials. Termination is verified by a fresh list.
- Open sessions must keep working: `push --no-apply` loads into the main configuration only (record `applied: false`), `apply [<SET>]` applies later (`providers.apply`; CLI only). A push whose apply failed keeps the load and names `next: apply <SET>`; when other sessions hold a file base, the agent reports them, or the server's own session list shows foreign awake sessions (`rac` of the runner's cluster, `ibcmd session list` of a standalone server — own `ibsrv` by pid, another one via `standalone.gate`), it is `infobase_sessions` (exit 3) with `error.sessions.list` (computer, application, started), `error.sessions.evidence` (`executor` — the refusal is surely about the sessions; `server_list` — the base is busy, but the refusal may have another cause, given in `error.sessions.executor_error`: show it to the user before offering force) and `next` = the same call — with `--sessions force` only on a standalone server or cluster (`terminable: true`, ends them by the executor's key, `data.sessions.terminated` names them); a file base is never terminable: ask the user to close the sessions, then repeat. `force` ends sessions only on that evidence: any other failure (or a cluster the runner did not start, with the Designer) comes back as a plain platform failure and nothing is terminated; on the runner's own `ibsrv` over a file base a failed retry after force names `next: standalone restart` (8.5.4 defect). A foreign Designer on a file base is `infobase_designer_busy` (load refused, never terminated). `--sessions-message <text>` goes with `force` only and reaches users only through `ibcmd`; `make`/`push --no-apply` take no `--sessions`; a later `push` with nothing to load applies its own unapplied. To discard the unapplied instead: `reset` (main configuration) or `reset <SET>` (an extension) — Designer or ibcmd, not through the agent or SSH gate; mine and foreign unapplied alike; `nothing_to_discard` when there is none; the next `push` loads the set again; a Designer open on the base makes it fail; `generation: kept` means the base had moved from the record (the next loading `push` may be refused `non_fast_forward`), and a record made by the agent is erased (the next `push` is a full load without that check). CLI only.
- After `publish` or `publish --delete` runs `webinst` to completion, read both diagnostic streams from `data.platform_log_path`. `--dry-run` creates no platform log.
- Branch switch, rebase, large object moves, stale source-backed tool extension state, or suspicious incremental state: run `v8-runner push --full`.
- Configuration check: run `v8-runner check`. The project `format` picks the branch — `/CheckConfig` for DESIGNER, EDT validation for EDT — and a key the branch does not execute is refused. With no mode key the default profile runs; name modes to narrow it. One executor (Designer), no `providers` key. A project of external data processors and reports only is refused with `error.code: subject`. `--dry-run` stops after the utility is located and before the platform runs: no platform log directory is created, and the answer names `status: planned`, `provider_dispatched: false` and `exit_code: -1`.
- EDT check with `interactive-mode: true` reads the shared session's verdict exactly as MCP `check_syntax_edt` does: any stderr or stdout without log issues is `tool_failed`, `exit_code` is `101` for issues and `-1` for a failure, and `tools.edt_cli.command_timeout_ms` bounds each project.
- Behavior validation: run the relevant `v8-runner test ...` command; tests run `push` first unless the
  caller explicitly requests `--no-push` for an already prepared infobase.
- Local PostgreSQL for a dev stand (Windows and Linux): declare `dbms.managed: {}` beside `cluster.managed` or `standalone.managed` and `tools.postgres.path` (the runner does not download the build: without it `dbms start|restart` refuses with where to get the free "PostgreSQL for 1C" and its license; installing it needs admin rights, so the caller decides how), then `v8-runner dbms start|status|stop`. `status` gives the address and the password file, not the password. Local `ibsrv` (Windows, Linux and macOS, non-root on Unix, file storage only on macOS): declare `standalone.managed: { name, db-path }`, then `infobase create` → `standalone start` → `push` → `test` → `standalone stop`; other commands refuse until the server runs and name `standalone start`. For an existing file base skip creation. Use `standalone status` and open `http` only if `http_ready` is true. HTTP stays on loopback. The direct gate listens on all interfaces. With a database in PostgreSQL on Windows or Linux declare `dbms.managed: {}` and `dbms.name` instead of `db-path`: `dbms start` → `infobase create` → `standalone start` → … → `standalone stop` → `dbms stop`. Local cluster (Windows and Linux): declare `cluster.managed: { name }` with `dbms` (managed or yours), then `cluster start` → `infobase create` → `push` → `test` → `cluster stop`; a pinned port taken by another process makes a new registry over the same database by itself (`previous_regport`, occupant in `warnings`). A taken pinned port of `standalone start` likewise moves the server to a new port block: same gate key and fingerprint, `previous_port` in `data`, occupant in `warnings`. The runner never edits `v8project*.yaml`: take the stand address from the `start`/`status` answer, do not cache it. Still refused: a foreign `ragent` over this registry, a foreign `ibsrv` over this base (`workspace_busy`); no free block or unverified Linux or macOS `ibsrv` inventory (`environment_unavailable`).
- Managed Apache 2.4 for a named local file infobase or the managed cluster (Windows and Linux): in the local layer set `web: { managed: true, wsdir: demo }` and, if needed, `tools.apache.path` (`httpd`/`apache2`, not `apachectl`); `cluster start` → `infobase create` → `publish`, then open the returned loopback `url`. For a file infobase declare `connection: File=…`, run `web start` then `publish`, and use the returned URL. Republish after changing the file path. `web start|status|stop|restart`; `web start` starts only Apache and keeps it across `cluster stop`. Run everything unprivileged: on Linux the runner elevates only `webinst` via `sudo -n`, so the user needs a sudoers `NOPASSWD` rule for it. Such a rule effectively gives that user root writes (`-dir`/`-confpath` lie under the user's own `localPath`), so add it only where the user may have root anyway, e.g. a personal dev machine; pinning it to the exact command line from `publish --dry-run` (after `sudo -n --`, escape `=` `:` `,`) only narrows the command; update it after a `regport` move. `publication_stale` in `web status` — publish again.
- Missing local YAxUnit, Vanessa Automation, or onec-client-mcp-devkit setup: run
  `v8-runner tools download yaxunit --sources`, `v8-runner tools download vanessa`, and
  `v8-runner tools download client-mcp --sources` for source-backed setup. Omit
  `--sources` on `yaxunit` or `client-mcp` to download `.cfe` artifacts; loading a
  `.cfe` needs the Designer executor. Downloads go to `workPath/tools` (default
  `.build/v8-runner/tools`; `yaxunit --sources` still unpacks into the `tests` set, its ownership mark goes to `localPath/tools`, an old mark in `build/` is still honoured) and the
  local layer is pointed there; an old `build/tools` is left alone. Tools come from the GitHub `releases/latest`;
  `tools download vanessa --prerelease` takes the highest version including pre-releases.
  `tools download vanessa` also works without `origin` and with a stopped managed cluster.
  For an exact release in a standalone cache, use
  `v8-runner --workdir <absolute-cache-root> --json-message tools download <vanessa|yaxunit> --cache-only --tag <tag> --sha256 <asset-sha256>`.
  Use the verified file at `data.artifact.path` and its checksum at `data.artifact.sha256`.
  For `runtime_failure`, use `error.download_reason` when present. Keep the failure generic when it is absent.
- Vanessa Automation debugging or scenario authoring: use `v8-runner launch mcp va --wait-ready ...` to start the client MCP server with VA loaded and verify the VA MCP tools before driving `.feature` workflows.
- Extension security properties: use `extensions --name <SOURCE_SET>` or
  `extensions --installed-name <PLATFORM_NAME>` for a separately loaded CFE such as YAXUNIT.
  Repeat/combine selectors for explicit targets; neither selector means all configured extensions.
  Append `--dry-run` to preview without platform calls. Apply disables safe mode and unsafe action protection.
- Infobase changes need to become Git-visible files: check `git status`, then run the relevant `v8-runner pull ...` command.
- In a git working tree a DESIGNER set takes its changes from git: `git config core.untrackedCache true` speeds it up; on Windows `core.fsmonitor true` made it slower in measurements, because the runner asks git for untracked files too. The runner never sets either itself. After upgrading to a runner with git-based change detection, run `pull <SET> --force` once per set: older hash memory is not memory (`push` refuses `untracked_base`, `status` says `unreadable`). A `.gitignore` rule that hides a file the platform writes into a set refuses `status`/`push`/`pull`/`make` with `source_set_ignored_by_git`: anchor the rule (`/build/`, not `build/`) or remove it.
- Need a CF/CFE package of the state currently stored in the infobase: use
  `v8-runner download <SET> [--state db] --output <file.cf|file.cfe>` (without `--state` the working configuration, `db` the database one),
  or `--extension <name>` with a `.cfe`. Both selectors support dotted extension names such as `Demo.Document`.
  Without a set and `--extension`, `--output` is a directory: every configuration/extension set
  goes to `<dir>/<SET>.cf|.cfe`, extension sets missing from the infobase are skipped and listed in `data.not_installed`
  (`make --output <dir>` likewise builds every set, external ones into `<dir>/<SET>/`). A file path without a set is refused
  (`error.next` names `<command> <main set> --output <file>.cf`) — except `download` in an infobase-only project
  (`source-set: []`), which still writes the main configuration to the file. Choose a `<dir>` outside the source-set directories and `workPath`: a package landing on, inside or around them is refused before the platform starts. This is not `make`, which builds
  artifacts from project sources.
- Need the BSL text the infobase actually runs (e.g. for a debugger): the `push` receipt carries no BSL hashes and
  proves nothing about it. Use `v8-runner download <SET> --state db --output <file.cf|file.cfe>`, then
  `v8-runner convert <file> --to xml --output <dir>` (`<dir>` outside the project; Designer XML layout) and hash the
  `.bsl` files yourself. It reflects the base at that moment; `push --no-apply` leaves it unchanged; a never-applied
  extension and a standalone server without a direct gate are refused. A module without source may have no `.bsl`.
- Need a complete portable DT image including data: use `v8-runner infobase dump --output <file.dt>`.
  A DT is not a backup. The executor comes from the matrix (`providers.infobase.dump`): the
  agent, then Designer; POSIX file DT transfers also accept explicit IBCMD via
  `providers.infobase.dump|restore: ibcmd`. Close all file-base sessions first; a busy base
  refuses with its holder PID. On Windows, both previews and actual DT requests refuse IBCMD
  during provider selection until its session probe is measured.
  `restore --create` skips the agent.
- Apply the [direct ibcmd guardrail](#direct-ibcmd-access) before running a command that can select it.
- Default chains: file base `agent → designer → ibcmd`, cluster `agent → designer` for `push`,
  `pull`, `download`. Without a `providers` key a file-base `push`/`pull` where every set goes
  whole (`--force`, `--full`, a set without hash memory, a pull without a usable version file)
  runs `ibcmd → agent → designer` (receipt `reason: whole`; by changes — `by_changes`, agent
  first); not with an attached agent. Only a missing `ibcmd` moves on; an `ibcmd` that fails
  does not fall back; `upload`/`check` — Designer only; `extensions` — file `ibcmd → agent`,
  cluster `agent → designer` for `list` only. Set `providers.extensions: designer` on a cluster
  for names-only inventory. Other extension operations with that override fail `capability_unavailable`.
  The agent drops out of `push`/`pull` for `format: EDT` and out of `push`
  with `tools.client_mcp.extension`. The managed agent gets a one-time ED25519 host key (pinned) and a free loopback port unless `tools.designer_agent.host-key`/`port` are declared. A collision on an automatically selected port allows one relaunch on a different port before the startup timeout expires. A collision on a declared port fails immediately. If the managed agent does not start, the command fails (`environment_unavailable`, receipt `selected: agent`) with no fallback to the batch Designer. `upload .cfe` on a cluster or standalone server uses the `extensions list` provider, which needs no `dbms`; if the selected agent cannot start, the upload fails `environment` before loading. `providers.<op>: designer` restores the Designer-first choice;
  a cluster base refuses `providers.<op>: ibcmd` for these operations. On a file target,
  `upload .cfe` checks the installed extensions through direct `ibcmd` before the Designer load,
  regardless of `providers.extensions`. Apply the guardrail to that step too.
- `error.kind` and `error.code` are closed enumerations. Within `capability`, the code says why:
  `capability_unavailable`, `target` (not for this target), `soon` (not yet). A refusal that has a
  way out names it in `error.next` — `{command, source_set?, keys?}` — so an orchestrator reads the
  step instead of parsing the message.
- Through `agent`, a reply that is not a JSON message array (a non-JSON bracket, an unknown
  message type, a cut-off array, or prose after the first JSON reply, when the session ended) answers `error.code: invalid_output`, exit 4 (MCP:
  `platform_failure`), and nothing the agent wrote reaches the target; the agent's own `error`
  message stays `platform_failure`.
- A busy `workPath` (another run holds its lock) answers at once with `error.kind: workspace`,
  `error.code: workspace_busy`, step `workspace lock` and exit 3 for every CLI command; MCP
  answers `runtime_failure`. Wait for the other run and retry. The same answer comes from a busy
  base memory: a command that writes the base (`push`, `pull`, `apply`, `reset`, `test`,
  `infobase create`, …) also locks `<localPath>/infobases/<base>/.lock`, so two runs with
  different `workPath` (`--workdir`, an integration projection) cannot write one memory at once;
  `status --deep` and `diff --against` do not take it.
- A file infobase is held for the whole command by a lock next to its directory, taken after the
  `workPath` lock: a second command on the same base — even from another working copy — answers
  at once `error.code: infobase_busy` (kind `workspace`, step `infobase lock`, exit 3) and names
  the holding command and its `workPath`; MCP answers `runtime_failure`. Retry when it finishes.
  If the lock cannot be taken for another reason (the directory next to the base is read-only),
  a writing command refuses with the directory and the reason, and a reading one (`download`,
  `infobase dump`, `extensions list`) goes on with an `infobase lock …` warning. `make` takes no
  infobase lock: it uses the persistent build infobase under `workPath/temp/build-infobase/`.
- A development file infobase is held by one working copy, recorded in the owner marker
  `.<dir>.v8-runner.owners.json` next to the base directory. A writing command on a base held by
  another live copy is not refused: it runs, and the preview and the answer carry a `warnings`
  entry (step `infobase owner`) naming the owning copy, saying the command changes its base, and
  the ways to an own base — `init --infobase File=.local/db` (keeps the old section as
  `upstream`), then `infobase create --from upstream` (copy with data), `infobase restore --input
  <reference>.dt --create` or `infobase create` (bare base from the sources). Read the warning
  before accepting the plan: running it means you agree to write another copy's base. The marker
  is left as is; the owner's next `push` then refuses `non_fast_forward`. A gone owner (directory
  deleted or no longer declaring the base) is replaced automatically and named in `warnings`.
  Detect it by `warning_details[].code == "infobase_of_another_copy"` (with `name`, `address`,
  `owners[]`), never by the prose; `--dry-run` gives the same code without writing, so ask the
  human before the real run. `--infobase <connection string>` never becomes an owner. An unreadable marker or one of an
  unknown version stops a write with `runtime_failure`. MCP tools behave the same and carry the
  same texts in `warnings`, after the command's own, and the same `warning_details` (on the run:
  MCP has no preview).
- An operator's interrupt is Ctrl+C, SIGTERM (Unix) or CTRL_BREAK (Windows; send it with
  `GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid)` to a runner started with
  `CREATE_NEW_PROCESS_GROUP` — CTRL_C cannot reach another group). Only the runner gets it: its
  console children (`ibcmd`, `1cedtcli`, `git`) run in their own groups and are ended by the
  runner's cancellation, so a database write still finishes (`deferred: true`); a keyboard
  Ctrl+Break reaches every process of the console. A second one, at least 1 s
  later, stops waiting for an external agent (below). Closing the console window is not an
  interrupt.
- When an operator's interrupt ends a command, the CLI envelope answers
  `error.kind: interruption`, `error.code: cancelled` and exit 4 for every command; MCP folds it
  into `platform_failure`. A pending interrupt alone decides nothing: an unrelated failure keeps
  its own code, and a critical phase such as a database write runs to its end — a success stays
  a success and names the interrupt with `deferred: true`. In `upload`, `infobase restore`, `push`,
  `extensions` and `infobase create` a later failure or a stop at the next safe point names it too
  (forms without `execution` say it in the step message). In forms with `execution`, the
  interruption record's `phase` says where it stopped: `command_boundary` — a safe point, no work
  of the command was cut short; `provider_command`, `run`, `apply`, `update_db_cfg`,
  `publication` — the executor's work was cut short or, with `deferred: true`, waited for.
  When the command was stopped (`status: cancelled`), `test`, `upload`, `make`, `download`,
  `infobase dump` and `infobase restore` also put `{code: "cancelled"}` in `execution.errors[]`
  next to that record; a `deferred: true` record carries no such error.
- Interrupting a command already sent to an attached agent or SSH gate does not stop it on the
  agent side: the runner logs that it waits and reads the terminal reply first (`success` or the
  agent's `canceled` -> `cancelled`; a refusal, question or lost channel keeps its own error).
  A second interrupt (MCP: a repeated `notifications/cancelled` for the same request)
  stops waiting and answers `agent_command_abandoned` (kind `platform`, exit 4; MCP
  `platform_failure`): the agent may still run the command and keep the base locked for the
  Designer even after it ends; on a runner standalone server `standalone restart` clears it.
  Ordinary MCP clients cancel once, so over MCP the call usually waits for the agent's reply.
- A `providers.*` key naming an executor outside the matrix is refused at config load with
  `invalid_argument` (exit 2, message lists the implemented executors); fix the key, do not
  retry. `download`, `infobase configuration export`, `infobase dump` and `infobase restore`
  each check only the key of their own operation (`download`, `infobase.dump` or
  `infobase.restore`), so a key of another operation does not block them; `test --no-push` and `launch` check no key; every
  other command that loads the project checks all keys.
- `provider.endpoint` (`mode`: `managed`/`attached`/`gate`, `address`: `host:port`, never credentials) appears only when the command opened an agent session, including an `upload` extension-presence probe on a server target; previews and commands without an opened session omit it.
- The managed agent is live: it outlives the command (next command of the same working copy reuses it, `endpoint.live.reused: true`), stays connected to the infobase between commands (the next command skips `connect-ib`), so while alive it holds a 1C license session and the infobase as a Designer session (file base: `1Cv8.cgr`), and closes after 15 idle minutes without a holder. Enterprise client startup (`launch`, `test`) keeps the connection automatically. `launch designer` and other executors disconnect idle agents. Restore and recreation stop them. Before opening the base in your own Designer or a foreign exclusive tool run `v8-runner agent release` (no keys: only disconnects). On a limited license (Unica, community) free the session with `v8-runner agent stop` (`--all` for the whole OS account, no project needed); the live agent lives in `workPath/agent/live` and its keeper holds that directory (on Windows the copy cannot be deleted meanwhile), so cleaning up a working copy (`git worktree remove`, `git clean`) starts with `v8-runner agent stop`; if the keeper fails, a command falls back to a one-shot agent (`reason: keeper_failed`), and `agent hold` refuses `agent_start` naming the keeper log `workPath/agent/live/<key16>.log`; `agent status` (`--all` likewise) lists live agents without the workspace lock. Keep it for a series of commands with `agent hold --holder-pid <your pid>` or `--ttl <s>`, then `agent release` (`--holder-pid <pid>` or `--ttl`); a holder that exits or a `--ttl` that runs out closes the agent at once, so keep re-running `hold --ttl` before it expires. `hold` refusals: `live_agent_off` (`tools.designer_agent.live: false` turns it off), `agent_limit` (`live-max`, default 2), `live_agent_job`. At the limit `hold` waits for agents busy with commands; it refuses `agent_limit` only when every agent is held: close the other project, `agent stop`, or raise `live-max`. A normal command never fails for these reasons: it uses a one-shot agent with `live.kept: false` and `reason`. `pull`/`push` raise the live agent at the start, while they prepare, so even a refused one (guard, version file) may leave an idle live agent behind: on a limited license free it with `agent stop`.
- For infobase export failures, distinguish `capability_unavailable` (no implemented adapter)
  from `environment_unavailable` (adapter exists, but binary/version/connection is not ready).
  Never retry another provider after the selected provider has been spawned.
- Branch on `error.layer` of `environment_unavailable`, never on its text: `infobase_user` (agent rejected the infobase user/password; also an unlicensed agent; also `ibcmd` asking for a user of a base with users — declare `infobases.<name>.user`/`password` in `v8project.local.yaml`), `agent_endpoint` (unreachable, SSH handshake, host key), `agent_start` (agent/keeper did not start, port), `platform` (utility missing/wrong/not selected); no field = layer unknown. MCP carries the same field.
- Before an orchestrator applies `download` or `infobase dump`, append `--dry-run` to obtain the exact
  provider selection and output plan without creating `workPath`, locks, output paths, or a
  platform process. Treat `mode=preview` and `provider_dispatched=false` as the non-execution proof.
- Need to load a complete infobase back from a DT image: use
  `v8-runner infobase restore --input <file.dt>` with exactly one target mode — `--replace` to
  discard the data of an existing infobase, `--create` to create an absent one. A mode that does
  not match the observed target is refused before the platform starts; neither provider asks, and
  there is no staging step that could undo a load. Append `--dry-run` first to see the selected
  provider and the planned input without touching the infobase. For a new file infobase,
  Designer skips the separate `user` and `password` fields until subsequent commands can
  sign in with the users from the restored image.
- `pull` modes come from dictionary keys: no key — incremental dump over the directory;
  `--object <TYPE:NAME>` — partial; `--force` — full dump that replaces the directory. The hidden
  `--mode incremental|partial` means no key; `--mode full` is refused and names `pull [SET] --force` for the same set.
  `--force` next to `--object` or `--mode` is refused before the platform; pick one form.
- In an EDT-format project every `pull` (no key, `--object`) replaces the whole project directory.
  Without `--force`, uncommitted work there makes it refuse: commit or stash it and repeat, or
  run the exact `v8-runner --config … pull <SET> --force` the refusal names (full dump, uncommitted
  work is lost; never add `--force` to a call with `--object` or `--mode` — that is refused).
  There is no partial EDT pull with consent.
- `convert`, any EDT-format `pull` without `--force` and MCP `dump_config` with `FULL` (any mode
  in an EDT project) replace the target source directory as a whole, so they first ask git what
  inside it exists nowhere else — untracked files, ignored files, a worktree edit on top of the
  index, unresolved merge markers. Finding any, the command refuses before touching anything with
  exit 2 and names them. Commit or stash them and repeat, or run the command the refusal names
  as written: for `pull`/MCP `dump_config` an exact `v8-runner --config <abs> [--infobase …]
  [--workdir …] pull <SET> --force` (MCP over HTTP: on the server's machine; a connection-string
  `--infobase` is not repeated — add the same `--infobase` value yourself); for `convert` the
  same command with `--force` added — never drop the set or `--output`. The flag destroys them and keeps no
  copy, so check `git status` first. `clone` has no such consent: commit or stash.
  Staged content is not a loss: it is
  recoverable from the index. Where git cannot answer — no git, outside a worktree, a git error, a
  directory git could not read — the command proceeds exactly as it did before this check existed,
  and the guard claims no protection there.
- `--dry-run` is a global key: it means the same before and after the command. Commands with no
  preview — `version`, `init`, `tools download`, `test`, `platforms`, `status`, `mcp serve` — refuse it
  with a named reason instead of running.
- Before any command that starts the platform or touches the infobase, append `--dry-run` to see
  what it would do: `clone`, `infobase create`, `push`, `upload`, `pull`, `convert`, `artifacts`,
  `launch`, `check`, `infobase restore`, `download` and `infobase dump` accept it. A preview locates the platform first,
  so a missing one is refused before the plan is approved, and it takes no locks and creates
  nothing — not the target, not `workPath`, not the action log — so a preview also runs under a
  read-only sandbox. The record of the call is the envelope on stdout, not a log file. It
  neither takes nor waits for the workspace or infobase lock, so a preview works while
  another command holds them. `provider_dispatched: false` means no executor got the
  command's work; export-shaped verbs also answer `mode: preview`. The flag is not a preview
  marker — refusals before any work and runs with nothing to do answer `false` too — so know
  the preview from your own `--dry-run`. `true` means an executor got the work: a failure
  with `true` is not "nothing ran", so check the target before a retry. A failure after the
  executor got the work answers the command's own form; the shared refusal form, without the
  flag, means no executor got work. Two limits are named
  rather than guessed: `upload` reports `compatibility_state: not_probed` because the probe is
  itself a Designer run, and `infobase create` against a cluster infobase cannot tell "created" from
  "already existed" without creating it (a failed creation may leave its database in the DBMS — check before a retry).
- Source files need conversion between Designer and EDT, a set into a `.cf`/`.cfe` (`convert <SET> --to package`) or a package into XML (`convert main.cf --to xml`): use `v8-runner convert`; this is CLI-only, never selects the project infobase (`--infobase` is refused) and uses `ibcmd` for package directions. Source-to-package shares the `make` build infobase. Package-to-XML uses a throwaway infobase.
- To inspect a binary EPF/ERF, run `convert ./<file> --to xml --output <new-directory-outside-project>`. Add `--dry-run` for paths, Designer and `input_sha256`. The live receipt includes descriptor, object identity and a sorted SHA-256 inventory in `outputs[0].dump`. A bare filename matching a declared set selects the set. Check `warning_details`: `external_reference_types_may_change` means empty-base Designer can substitute `xs:string` for configuration reference types.
- EDT-to-XML may recover in a separate workspace if EDT confirms a missing convert stage. Use `data.workspace_path` to locate the last export attempt. For a live name conflict, the error identifies the source and the registered project.
- Apply packages with `v8-runner upload <FILE>`. For an extension, `--ref <NAME>` is the
  extension name in the base: an extension source-set is named by its set name, as in `push`.
  In `--mode load`, match the CFE's internal name exactly, including case. A mismatch is
  rejected before loading into the target infobase.
  Vendor distribution `.cf` and update `.cfu` use `--mode update --settings <FILE>`.
- Release artifacts need to be built or external artifacts published: use `v8-runner make ...` or the `artifacts` alias. `make` builds from the sources in the persistent build infobase (Designer, then `ibcmd`) and never opens the project base: no `origin` needed, `--infobase` and `providers.make: agent` are refused. Use `make --full` to recreate it. Unexported Designer edits do not reach the package: `pull` first, or take the base's package with `download`.
- Need to know which extensions are installed in an infobase, or to change that composition:
  use `v8-runner extensions list|info|create|delete|activate`. These subcommands address the
  infobase. Through the SSH gate, `create` reads the working configuration's language codes
  before creating anything. Supply a configured code in `--synonym "ru='Text'"` if the base
  has neither `ru` nor `en`. If the gate reports a failure after creation was attempted, check
  the inventory with `extensions list`. Bare `v8-runner extensions` means "update the security
  properties of the configured extension source-sets". For `ibcmd`, a successful read
  reports `name_prefix` from the applied DB configuration; for the agent it is `null` (not
  attested, unlike `""`). With a live agent of the working copy up, `extensions list` on a file
  base reads through it (`provider.selected: agent`, `ibcmd` in `skipped`), so `name_prefix` is
  `null`; if you need the prefix, apply the [direct ibcmd guardrail](#direct-ibcmd-access)
  before switching away from the live agent or setting `providers.extensions: ibcmd`. Never fill
  it from source files or the working configuration after `upload` without `apply`. A read that fails after the
  platform got the request answers `ok: false` with an empty `extensions`: the composition is
  unknown, not empty — check `ok` first.
  Every subcommand of this family, reads included, accepts `--dry-run`: reading the composition
  starts the platform, authenticates and leaves a journal trace, so it is an action. The preview names the
  target infobase, the account and the utility, and never echoes the connection string.
- With `--source-history-stdio=project` the runner still checks Git or disk. With `--json-message --events -`, answer v1 history requests only, read v2 progress, then one v1 terminal frame.
- For a single named file base and one main configuration, pass `data.launch_receipt` from a successful JSON `push main --prepare-launch` to `launch thin --after-push <id>` within five minutes. Never retry a lost result or fall back to an unconditional launch.
- For an already bound Windows ibcmd target, [guard a linked push](../docs/CAPABILITIES.md#допуск-связанной-загрузки) with `--require-scope-stdin`. Send the private scope line before history. Do not replace the database during the command. The runner rechecks the file but releases it for ibcmd. Only a clean skip or confirmed application with a successful receipt permits launch.
- Need a 1C UI session: use `v8-runner launch designer`, `launch thin`, `launch thick`, or `launch ordinary`.
  Launch uses the configured infobase and client settings; no source-set is required.
- To leave login to 1C for one launch, use `launch thin --interactive-login` (also
  `thick` and `ordinary` without waiting). The runner omits the saved infobase credentials
  and disables OS auto-login for that client. 1C decides whether to show a dialog under its
  own token and publication settings. The selected infobase, platform and `--debug` carry through.
- Client address: `launch thin`, `launch mcp` and the `test` client go by `infobase.connection`, or by `infobase.web.url` as a ws connection when no connection string is declared; `launch thin --via web|connection` picks one explicitly, and `--via` is accepted only where the client is thin. On a standalone server the connection string is the direct gate (`/S host:port\name`), `launch designer` goes by it too, and `thick`/`ordinary` (also `test --client-mode`) are refused with code `target`. Both `/S` and `/WS` pass `infobase.user`/`infobase.password` as `/N` and `/P`, with the password masked in command output. A `/IBConnectionString` in `tools.enterprise.additional-launch-keys` lands after the runner's address, though the platform wants it before `/S` — declare the address in `infobase.*`, not there.
- Need to know which binary and arguments a launch would use without starting a client: append
  `--dry-run` to `launch designer|thin|thick|ordinary`. It returns `provider_dispatched=false`,
  `pid=null`, and a `plan` with the selected `program` and the composed `args`; credential values
  inside `plan.args` are replaced by `***`, so the plan is readable but not reusable as a manual
  command line. It cannot be combined with `--wait-for-exit` or `--wait-ready`.
- Need to read a failed launch: the command in the error text and in `logs/mcp/actions.log` is
  masked the same way, and there the user name is hidden too (`/N ***`, `Usr=***`) because those
  lines outlive the run. Server, base and paths stay readable; run `--dry-run` to see the account.
- Need an observable local external EPF runtime gate: use `launch thin --execute <file.epf> --output <out> --stderr-output <stderr> --wait-for-exit --wait-timeout-ms <ms>`. This opt-in mode is limited to explicit `.epf` files, reports PID/exit-or-timeout/artifacts, treats timeout as a CLI failure after terminating the client group, answers an interrupted wait with `exit_code: null` and `timed_out: false`, and rejects raw or configured `/C`, `/Execute`, and `/Out` aliases; callers must inspect the reported exit code because non-zero EPF exit is observational rather than a CLI failure; plain launch remains asynchronous.
- To wait for application startup logic without an EPF, replace `--execute <file.epf>` in the bounded thin launch above with `--c=<value>`; `--c=` preserves an explicit empty parameter. Pass the original string using your shell’s normal quoting: on every OS the runner encodes it for the 1C command-line parser, so it reaches `ПараметрЗапуска` as exactly one value and no part of it becomes another launch key; do not double quotes yourself. To run an external processor, use `--execute`, never a `/Execute` inside `--c`. Live-verified on macOS 8.3.27; Windows and Linux are not measured live: Linux is assumed to parse like macOS, and on Windows the client is assumed to parse its raw command line with `""`. Inspect `client_wait.exit_code` and `timed_out`; a completed launch does not prove application-level success. Combining typed `--c` with an EPF keeps the legacy `external_epf_wait` receipt. Neither form accepts NUL or raw reserved aliases.
- Need onec-client-mcp-devkit launched inside 1C without VA authoring: use `v8-runner launch mcp --wait-ready ...` when the caller needs a ready MCP endpoint; tune readiness with `tools.client_mcp.wait_ready_timeout_ms` when the project needs a shorter or longer wait, and use bare `launch mcp` only for fire-and-forget startup.
- Prepare native debugging with `v8-runner --infobase <name> --json-message debug-server start --owner-pid <pid>`. Pass `url` to the debugger and to `launch thin --debug`, and pass `infobase_alias` as RDBG `infoBaseAlias`. The `scope` is `client` or `client_and_server`. Borrowed endpoints return `release: null`. A configured but unavailable or unverified server gives a typed refusal.
- For an owned `dbgs`, diagnose the returned lease with `debug-server status <release.session>` and release it with `debug-server stop <release.session>`. `released` means another lease still uses the process. On Linux, owned startup requires loopback listener and accepted RDBG socket ownership evidence. Read the running managed standalone debugger address from `standalone status`.

- Web debugging: run `web publish --prepare-debug <IDE_URL>`, connect the debugger using `data.debug.ide_url`, and enable `WEBClient` auto-attach before `launch web --web-debug <data.debug.debugger_url>`. A managed Apache uses `infobase.web.debugger-url`, managed `ibsrv` uses `standalone start --debug`. For an external publication, run preparation on its host with `infobase.web.dir`, `url`, and `debugger-url` set. `external_route_verified` covers the descriptor and route from that host. The external owner activates descriptor changes.

## Guardrails

- Do not delete or recreate an infobase, workspace, temp directory, or generated state unless the user explicitly asks or the command itself is the documented recovery path.
- Never pass `infobase restore --replace` to recover from a failed command: it discards the data of the target infobase, and `target_state: uncertain` after a failed restore means an unknown amount of data was already replaced. Dump first.
- Do not invent raw `1cv8`, `ibcmd`, or `1cedtcli` flags; prefer the `v8-runner` command surface.
- Check `git status` before `pull` when the result may overwrite or mix with existing source changes.
- Give each git worktree or clone its own file infobase (`origin` in its own `v8project.local.yaml`):
  the runner does not yet detect two working copies sharing one base; pushes from different
  branches silently mix in it, and a test run in one copy blocks apply in the other.
- Preserve failed test artifacts under `workPath/temp/<runner-id>/runs/<run-id>/` for diagnosis instead of cleaning them immediately.
- Report missing local 1C utilities as environment/setup issues, not as project source failures:
  a missing or wrong-version utility answers `environment_unavailable` (exit 2).
- Keep final answers concrete: command run, result, relevant artifact path, and any follow-up command.

### Direct ibcmd access

Apply this check before any direct `ibcmd` access to a physical infobase. The agent owns the
check both for raw invocations and for v8-runner commands. Check every step that can reach the base, including
implicit operations and default or fallback executors. A preview naming one executor only shows
that selection. If the check cannot be met, use a supported server route that excludes direct access
throughout the operation (pin an executor where the operation allows it), or stop and report the
missing evidence.

- Identify the physical target (resolved file location or DBMS instance and database) and the access
  mode separately. Identify every cluster process and `ibsrv` instance that serves that target,
  including remote nodes, HA standbys and aliases for the same storage.
- Before opening the base directly, obtain current, verifiable evidence from the relevant hosts
  or their service managers that all those processes are stopped, or that the target has no server
  assigned. Require a controlled maintenance window covering the operation, with manual starts,
  automatic restarts and HA failover prevented for the target until the operation ends. Use evidence
  that identifies the target, services and time. A timestamped status alone leaves a restart race.
  Leave unrelated servers running. Stop infrastructure only when separately instructed.
- Treat unknown mode, incomplete coverage, unavailable checks and stale evidence as a refusal of
  direct access. An empty session list, blocked logins, an unreachable port or RAS, an empty local
  process list, `File=`, a `dbms` section, the utility name and a previous successful run are
  insufficient. Check operation support, platform version, permissions and any exclusive-access
  requirement separately, including for file bases.
- On Windows and Linux, direct file access through the runner can return
  `environment_unavailable` before invoking `ibcmd` when the process inventory or a detected
  `ibsrv` cannot be inspected. Resolve process visibility or use a supported server route.
- For a supported `ibcmd --pid` or `--remote` operation, verify the running `ibsrv` instance,
  the physical base it serves, operation support and its access requirements. Keep the server
  running for this route and verify that no step opens the same base directly. If the channel
  is unavailable, report that or use another supported server channel. Use the runner's published
  providers as documented and avoid substituting direct access for a server call.
- Operations that open no infobase, such as source-file-only conversions, skip this check. If
  `make` or package `convert` uses a runner build or temporary infobase, assess that actual
  target. Those workflows do not open the project infobase.

See [executor decision examples](references/config-and-backends.md#direct-ibcmd-decision-examples).

## Output Discipline

Agent command failures retain the terminal message plus a bounded excerpt of the
same command's diagnostics, prioritizing nearby typed loading issues and log
messages while keeping their order; a failed `push` load names `agent load`.
Use the reported file and reason when available. The session transcript under
`workPath/logs/platform/` contains re-encoded parsed messages with credentials
masked. Unparsed replies, banners and raw stderr are omitted with their byte
count, so malformed output cannot disclose escaped credentials. A bare
`ConfigFilesError` without diagnostic messages does not identify a specific
source validation rule.


When reporting results, distinguish:

- project source failures;
- v8-runner command/config failures;
- local 1C platform, EDT, IBCMD, or tool discovery failures;
- test failures and their artifact paths.
