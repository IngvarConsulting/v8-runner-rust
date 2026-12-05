# Testing

Use tests when behavior matters. Test commands run `push` first, so do not run a separate `push` unless the user specifically asked for a push-only diagnosis. For an already prepared, immutable infobase, use `test --no-push`; never infer this mode merely because a previous push appears successful.

## YaXUnit

Use `test yaxunit --retain-junit <scope>` when you need the raw JUnit XML after a successful run.
Keep the run directory inside the project. After the terminal response, read
`data.retained_paths.junit_xml` and remove only `data.retained_paths.run_dir` once consumed.

All tests:

```bash
v8-runner test yaxunit all
v8-runner test yaxunit --full all
v8-runner test --no-push yaxunit all
```

Target one module:

```bash
v8-runner test yaxunit module <MODULE_NAME>
v8-runner test yaxunit --full module <MODULE_NAME>
```

Use module-level runs for narrow code changes. Use all tests for confidence before sharing broad changes.

For a named file infobase and a test extension with declared source dependencies:

```bash
v8-runner --infobase <IB> --json-message push --source-set <TEST_SET> --dry-run
v8-runner --infobase <IB> --json-message test yaxunit --source-set <TEST_SET> procedure <MODULE> <METHOD>
v8-runner --infobase <IB> --json-message test yaxunit --source-set <TEST_SET> --debug <DBGS_URL> rerun --test <MODULE.METHOD>
```

For a new named file infobase with Designer sources, use
`v8-runner --infobase <IB> --json-message infobase create --source-set <TEST_SET>` on Windows.
The entire target directory must be absent. A successful reply confirms the test closure
is applied and the infobase is published. If the caller trusts YaXUnit, pass
`--trust-extension YaXUnit` to allow that extension to read the run configuration.
Repeat `--trust-extension <NAME>` for other trusted extensions in the selected closure.
Then use the regular scoped test command.

Scoped tests prepare the selected dependency chain and require generation and application proof before launching. Supply the current DBGS URL from the caller's debug session when debugging. Run the same command with `all` or `module <MODULE>` to change scope. For a rerun, take the method from the reported case's `class_name` and append the case's `context` when present, falling back to the suite's `context`. Suite and case `tags` preserve their respective JUnit tags. Repeated `--test` values select multiple methods. The full report is available on test failures and errors.

## Vanessa Automation

Run the configured Vanessa Automation profile:

```bash
v8-runner test va
v8-runner test --no-push va
```

If the user points to a specific feature or profile, inspect `tests.va` in `v8project.yaml` before changing the command.

`test va` uses the configured `tests.va.profile`; do not invent ad hoc feature paths without updating config or using the repo's established wrapper.

`--no-push` requires an existing `1Cv8.1CD` for file infobases. Server infobases are validated by the test-engine connection because a local filesystem preflight is not possible.
This mode does not require project source-set directories or build tooling to be present; runner and platform inputs are still validated.

When driving tests through the MCP `run_all_tests` tool, pass `runner: "vanessa"` plus optional `profile`, `feature`, `filterTag`, `ignoreTag`, or `scenarioFilter`; do not use the default YaXUnit runner for functional `.feature` acceptance scenarios.

`tests.va.fail_fast` defaults to `false`.

When setting `tests.va.profiles.<name>.filter_tags` or `ignore_tags`, or passing `--filter-tag` / `--ignore-tag`, a leading `@` is accepted for user convenience but the generated `СписокТеговОтбор` and `СписокТеговИсключение` in runtime `VAParams` must be written without that leading `@`.

`test va` overwrites both `КаталогВыгрузкиJUnit` and `ОтчетJUnit.КаталогВыгрузкиJUnit` in runtime `VAParams` with the run's `junit` directory; look for the JUnit report in the run artifacts, not in the template's directory.
If the run has no `report.xml`, keep a single XML report under `junit`. Multiple candidates produce `junit_malformed` and the run artifacts are retained.

## VA Debugging And Scenario Authoring

Use `launch mcp va` when the goal is interactive Vanessa Automation debugging, scenario writing, or driving the VA feature player through onec-client-mcp-devkit:

```bash
v8-runner launch mcp va
v8-runner launch mcp va --mode thin
v8-runner launch mcp va --mcp-port <PORT>
v8-runner launch mcp va --mcp-config <FILE>
v8-runner launch mcp va --mcp-port <PORT> --wait-ready
```

This starts the client-side MCP server in 1C and loads Vanessa Automation from `tools.va`. Prefer `--wait-ready` before an agent connects: it probes `/mcp`, runs MCP initialization, lists tools, and confirms VA tools such as `load_features`, `run_scenario`, and `get_test_results` are registered. Tune that readiness wait with `tools.client_mcp.wait_ready_timeout_ms`; it defaults to five minutes and nothing caps it from above.

For functional `.feature` acceptance work, use Vanessa Automation (`test va` or `launch mcp va --wait-ready`), not bare `launch mcp`.

## Launch Options During Tests

Test commands accept launch-related options such as `--client-mode`, `--c`, `--execute`, `--use-privileged-mode`, and repeatable `--raw-key`.

Use these only when the user needs a specific 1C launch context; otherwise prefer the configured defaults.

## Syntax As Validation

Designer module syntax:

```bash
v8-runner check --server --thin-client
```

Designer configuration syntax:

```bash
v8-runner check
```

EDT syntax:

```bash
v8-runner check
```

## Artifacts

Preserve failed test artifacts under:

```text
workPath/temp/<runner-id>/runs/<run-id>/
```

In final answers, include the command, pass/fail result, and artifact path when present.
