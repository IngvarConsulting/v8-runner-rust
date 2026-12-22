# File And Artifact Workflows

Use these commands when the task is about files, artifacts, publication, or source-format conversion.

## Pull

`pull` reverse-syncs the current infobase state back to project files. Apply the
[direct ibcmd guardrail](../SKILL.md#direct-ibcmd-access) if its executor chain can select `ibcmd`.

```bash
git status --short
v8-runner pull
git diff
```

Supported modes:

```bash
v8-runner pull --force
v8-runner pull
v8-runner pull --object Catalog:Items
```

Useful selectors:

```bash
v8-runner pull <NAME>
v8-runner pull --extension <EXTENSION>
```

No key is incremental, `--object` is partial, `--force` allows a full replacement (check `git status` first). Built-in Designer publication with `--force` replaces the directory even when the files match. When `ibcmd` executes the pull, object-scoped partial degrades to incremental with a warning.

Use `TYPE:NAME` as the canonical partial selector form, for example `Catalog:Items`.
The dotted `TYPE.NAME` form remains compatible. The Designer list and JSON
`data.selectors[*].normalized` use `TYPE.NAME`; JSON `data.selectors[*].requested`
preserves the submitted selector. Before the platform starts, selector syntax is validated:
`TYPE` and `NAME` must be non-empty, exactly one `:` or `.` separator is required, and
control characters are rejected. When Designer executes the pull it validates whether the
metadata root type exists; when `ibcmd` does, the object list is not used because partial
degrades to incremental.

For `format=EDT`, `pull` uses an internal Designer snapshot under `workPath/infobases/<base>/designer/<sourceSetName>`, then imports the result into the EDT target.

## Export From An Infobase

Use configuration export when the artifact must reflect state already stored in the infobase:

```bash
v8-runner download main --output dist/main.cf
v8-runner download --state db --output dist
v8-runner download --state db --extension Sales --output dist/sales.cfe
```

Without a set and `--extension`, `--output` is a directory: the infobase is asked which extensions
it has, and every configuration/extension set is written as `<dir>/<SET>.cf` / `<dir>/<SET>.cfe`;
an extension set missing from the infobase is skipped and named in `data.not_installed`. A file
path without a set is refused with `error.next` naming the set. With `source-set: []` there is
nothing to walk, and `download --output <file.cf>` takes the main configuration as before.

Append `--dry-run` when an orchestrator needs the selected provider and compact output plan before
apply. Preview does not create `workPath`, locks, staging/output paths, or a provider process.

These commands accept `source-set: []` because project source trees are not inputs. If no config
exists and sources are not requested, create the minimal infobase-only config described by the
skill entrypoint instead of running `clone`.

This differs from `make`: `make` builds from project sources, while this command reads the
working or database configuration from the configured infobase. The executor comes from the
matrix or from `providers.download`; runner may choose a ready alternate
during pure preflight, but never after dispatch.

Use a DT only as a portable full-infobase image, not as a backup:

```bash
v8-runner infobase dump --output dist/base.dt
```

Choose the DT executor using the project matrix. On POSIX a file target also accepts explicit
`providers.infobase.dump: ibcmd` without fallback. Apply the [direct ibcmd guardrail](../SKILL.md#direct-ibcmd-access)
and close file-base sessions before proceeding. Windows refuses IBCMD DT at provider selection.

Load a DT image back with the paired command, stating which irreversible change is allowed:

```bash
v8-runner infobase restore --input dist/base.dt --replace
v8-runner infobase restore --input dist/base.dt --create
```

Exactly one mode is required, and a mode that does not match the observed target is refused
before the platform starts: `--create` over an existing infobase and `--replace` over an absent
one are both `invalid_argument`. Neither provider asks on its own — Designer creates an absent
infobase and overwrites a present one — and unlike an export there is no staging step, so the
mode is the only protection the caller gets. A restore that fails after the provider started
reports `target_state: uncertain`, because how much data it had already replaced is not
observable; a refusal before the start leaves `unchanged`. The same file-target restrictions
apply to explicit `providers.infobase.restore: ibcmd`. On POSIX a busy file base refuses before
the IBCMD DT transfer and reports the process holding it. The load is a critical phase: Ctrl+C
or SIGTERM does not stop it. The runner waits for the platform and reports the deferred interruption in
`execution.interruptions` with `phase: provider_command`.

## Convert

`convert` is repo-aware conversion between Designer XML, EDT projects and `.cf`/`.cfe` packages.

```bash
v8-runner convert                      # every set into the other source format
v8-runner convert <NAME> --to package  # a set into <NAME>.cf/.cfe
v8-runner convert main.cf --to xml     # a package file into Designer XML
v8-runner convert --output <DIR>
```

It is not a `pull` alias:

- it never selects the project infobase: a project without one converts, `--infobase` is refused;
- a positional value ending in `.cf`/`.cfe` is a package file, anything else a set; a set whose name ends in `.cf`/`.cfe` is named with `--source-set <NAME>`;
- `--to xml|edt|package`; without it a set goes to the other source format and a package file to xml; Designer sets go to edt/package, EDT sets to xml/package (through xml), a package file only to xml — any other pair is refused before the lock;
- package directions run `ibcmd`: source-to-package shares the `make` build infobase, and package-to-XML uses a throwaway infobase. `data.provider` names the executor. A missing `ibcmd` returns `environment`. `providers.convert` is refused while `ibcmd` is the only executor;
- `--to package` without a set takes the configuration and extension sets; an external set is refused (use `make`);
- without `--output`, results go under `workPath/convert/out/<sourceSetName>/<designer|edt>/`, packages under `workPath/convert/out/packages/`, a package file's XML under `workPath/convert/out/from-package/<file name>/`;
- `--output` is a target root and mirrors `source-set.path` relative to the primary config directory; with `--to package` it reads like `make`: without a set a directory for `<SET>.cf|.cfe` (a file path is refused with `next`), with a set the package file itself or its directory; for a package file `--output` is the XML directory itself.

## Vendor distributions

Use `dist --output release.cf` on a database with the intended configuration already applied.
For an update, pass `--output release.cfu` and repeat `--from previous.cf` for each supported
distribution. Use files from `dist` or `/CreateDistributionFiles`. Ordinary configuration files
from `download` or `make` do not carry the distribution information. Use `--dry-run` to check
the plan. A previous output file can survive failure, so check `ok` and `data.published` in CI.

## Upload

`upload` applies existing `.cf` or `.cfe` artifacts and installs vendor updates in a supported main configuration.

```bash
v8-runner upload <FILE> [--no-apply]
v8-runner upload <FILE> --mode combine --settings <FILE>
v8-runner upload <FILE.cfe> --ref <NAME> [--no-apply]
v8-runner upload <VENDOR_PACKAGE> --mode update --settings <FILE>
```

Rules:

- supported only for `format=DESIGNER`, and `upload` is Designer-only;
- `.cfe` requires `--ref <NAME>`, the extension name in the base. An extension source-set
  is named by its set name, as in `push`; its `Configuration.xml` is not read.
  `--extension` remains a hidden alias.
- `load` (default) updates the database unless you pass `--no-apply`. For a successful
  deferred upload, check `ok: true` and both fields in `data.execution.payload`:
  `applied: true` and `update_db_cfg_ran: false`. Use `apply <SET>` or `reset <SET>` for the declared set.
  For CFE, check that the set’s `Name` in `Configuration.xml` matches `--ref`.
  `combine` and `update` reject `--no-apply`.
- `--mode combine` requires `--settings`;
- use `--mode load` for the first installation of an extension. JSON reports
  `compatibility_state: "absent"` when the installed extension inventory omits it. For a file target,
  the inventory step uses direct `ibcmd config extension list` regardless of `providers.extensions`.
  Apply the [direct ibcmd guardrail](../SKILL.md#direct-ibcmd-access) before starting `upload .cfe`;
- `--mode combine` of a configuration needs `--vendor-name <NAME>`: the platform will not
  compare a configuration with its vendor counterpart unnamed, so the state stays
  `not_probed` and the combine is refused. `--mode load` needs no name;
- `not_established` permits nothing — neither a load nor a combine. An authorization
  failure, an unreachable infobase and an unreadable extension list all land here,
  because the platform reports them with a non-zero exit code;
- `upload --mode update` requires a vendor distribution `.cf` or update `.cfu` and
  readable merge-settings XML. It runs `/UpdateDBCfg` only after the working configuration
  reports a changed version. Use `--dry-run` to inspect the `/UpdateCfg` arguments.

## Make And Artifacts

`make` and `artifacts` are the same use case. Prefer `make` in examples unless the user uses the alias.

```bash
v8-runner make --output <DIR>
v8-runner make <NAME> --output <TARGET>
v8-runner make --output <TARGET> --extension <NAME>
```

Behavior:

- without a set and `--extension`, every set is built into `<DIR>`: `<SET>.cf`, `<SET>.cfe`, and `<SET>/` for external files, in the order configuration, extensions, external processors, reports; the first failure stops the walk; a file path is refused with `error.next` naming the main set;

- main configuration exports to `.cf`;
- extension export uses `.cfe`;
- external data processors and reports publish `.epf` / `.erf` into the output directory;
- `make` builds in `workPath/build/` (Designer, then `ibcmd`). It reuses EDT exports and the loaded configuration across runs. Use `make --full` to recreate the build infobase. External `.epf`/`.erf` always use Designer. The project infobase is never selected. `providers.make` accepts `designer` and `ibcmd`. Use `pull` first to include edits made in Designer.

A full `pull` and package/external artifact publication use staged publication with backup/rollback semantics. Incremental and partial pulls are non-atomic update modes. `pull` stages in `workPath/stage/.dump-stage-<run>` and publishes by rename; a set directory on another volume than `workPath` is refused before the dump (`work_path_on_another_volume`, exit 2, nothing written) — put both on one volume. The dump lock `.dump-<hash>.lock*` stays beside the target.
