use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

fn main() {
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    let mut output = None;
    let mut directory_output = None;
    let mut platform_log = None;

    for pair in arguments.windows(2) {
        let option = pair[0].to_string_lossy();
        if matches!(option.as_ref(), "/DumpCfg" | "/DumpDBCfg" | "/DumpIB") {
            output = Some(pair[1].as_os_str());
        } else if option == "/DumpConfigToFiles" {
            directory_output = Some(pair[1].as_os_str());
        } else if option == "/Out" {
            platform_log = Some(pair[1].as_os_str());
        }
    }

    // Unit tests run the use case in-process. Each installed executable carries
    // its own scenario, so parallel tests need no process-wide environment changes.
    let scenario = std::env::current_exe()
        .expect("fake platform executable path")
        .with_extension("dump-fixture");
    if scenario.is_dir() {
        run_dump_fixture(
            &scenario,
            &arguments,
            directory_output.map(Path::new),
            platform_log.map(Path::new),
        );
        return;
    }

    if let Some(calls) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_CALLS") {
        let mut calls = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(calls)
            .expect("open fake platform call log");
        writeln!(calls, "{arguments:?}").expect("record fake platform call");
    }

    if let Some(root) = std::env::var_os("V8_RUNNER_FAKE_F5") {
        if f5(Path::new(&root), &arguments) {
            return;
        }
    }

    if let Some(fixture) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_JUNIT") {
        let write_junit = |report, config: &str| {
            if let Ok(seconds) = std::env::var("V8_RUNNER_FAKE_PLATFORM_JUNIT_DELAY") {
                std::thread::sleep(Duration::from_secs(seconds.parse().unwrap()));
            }
            if let Some(native) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_ALLURE") {
                let source = Path::new(&native);
                fs::copy(config,source.with_extension("config")).unwrap();
                let dir = Path::new(config).parent().unwrap().join("allure");
                fs::create_dir_all(&dir).unwrap();
                for file in fs::read_dir(source).unwrap() {
                    let file = file.unwrap();
                    fs::copy(file.path(), dir.join(file.file_name())).unwrap();
                }
            }
            fs::copy(&fixture, report).expect("write JUnit fixture");
            if let Ok(code) = std::env::var("V8_RUNNER_FAKE_PLATFORM_JUNIT_EXIT") {
                std::process::exit(code.parse().expect("fixture exit code"));
            }
        };
        if let Some(params) = arguments.iter().find_map(|argument| {
            argument
                .to_str()?
                .trim_matches('"')
                .strip_prefix("StartFeaturePlayer;VAParams=")
        }) {
            let run_dir = Path::new(params).parent().expect("Vanessa run directory");
            write_junit(run_dir.join("junit/report.xml"),params);
            return;
        }
        if let Some(config) = arguments.iter().find_map(|argument| {
            argument
                .to_str()?
                .trim_matches('"')
                .strip_prefix("RunUnitTests=")
        }) {
            if let Some(capture) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_YAXUNIT_CONFIG") {
                fs::copy(config, capture).expect("capture YaXUnit configuration");
            }
            let run_dir = Path::new(config).parent().expect("YaXUnit run directory");
            write_junit(run_dir.join("report.xml"),config);
            return;
        }
    }

    let checking = arguments.iter().any(|arg| arg == "/CheckConfig");
    let refusing_generation = std::env::var_os("V8_RUNNER_FAKE_EXPECT_DESIGNER_PASSWORD").is_some()
        && arguments.iter().any(|arg| arg == "/GetConfigGenerationID");
    let restoring = arguments.iter().any(|arg| arg == "/RestoreIB");
    if std::env::var_os("V8_RUNNER_FAKE_PLATFORM_FAIL_WITH_PASSWORD").is_some()
        && (directory_output.is_some() || checking || restoring || refusing_generation)
    {
        let password = arguments
            .windows(2)
            .find(|pair| pair[0] == "/P")
            .expect("password from Designer argv")[1]
            .to_str()
            .expect("UTF-8 test password");
        if let Ok(expected) = std::env::var("V8_RUNNER_FAKE_EXPECT_DESIGNER_PASSWORD") {
            assert!(
                password == expected
                    && arguments.windows(2).any(|pair| {
                        pair[0] == "/N" && pair[1] == r#"Оператор "Тест""#
                    }),
                "Designer credentials changed in transit"
            );
        }
        let log = platform_log.expect("Designer /Out");
        if checking {
            let first_line = password.lines().next().expect("first password line").trim();
            let suffix = if first_line.contains(char::is_whitespace) {
                ""
            } else {
                first_line
            };
            write_artifact(
                Path::new(log),
                format!(
                    "{{CommonModules.TestModule{suffix}(4,2)}}: compile error: {password}\n\
                     Catalogs.Demo{suffix} object error: {password}\n"
                )
                .as_bytes(),
            );
            eprintln!("Designer stderr rejected [{password}]");
            std::process::exit(101);
        }
        if restoring {
            let user = &arguments
                .windows(2)
                .find(|pair| pair[0] == "/N")
                .expect("user from Designer argv")[1];
            eprintln!("Designer rejected user {}", user.to_string_lossy());
        }
        write_artifact(
            Path::new(log),
            format!(
                "Designer /Out authentication rejected [{password}] DBPwd=fake-database-secret;SPwd=fake-cluster-secret;\n"
            )
            .as_bytes(),
        );
        println!("Designer stdout rejected [{password}]");
        eprintln!("Designer stderr rejected [{password}]");
        std::process::exit(1);
    }
    if checking {
        write_artifact(Path::new(platform_log.expect("Designer /Out")), b"");
        return;
    }
    if restoring {
        if let Some(platform_log) = platform_log {
            write_artifact(Path::new(platform_log), b"platform log");
        }
        return;
    }

    if arguments.iter().any(|arg| arg == "create") {
        if let Some(target) = arguments
            .windows(2)
            .find(|pair| pair[0] == "--db-path")
            .map(|pair| &pair[1])
        {
            write_artifact(&Path::new(target).join("1Cv8.1CD"), b"staged database");
            return;
        }
    }
    if std::env::var_os("V8_RUNNER_FAKE_COLD").is_some()
        || std::env::var_os("V8_RUNNER_FAKE_PLATFORM_YAXUNIT_CONFIG").is_some()
    {
        let option = |key: &str| {
            arguments
                .windows(2)
                .find(|pair| pair[0] == key)
                .and_then(|pair| pair[1].to_str())
        };
        if let Some(db) = option("--db-path") {
            let trusted = |name| Path::new(db).join(format!("fake-trusted-{name}"));
            if arguments
                .windows(2)
                .any(|pair| pair[0] == "extension" && pair[1] == "update")
            {
                let name = option("--name").expect("explicitly trusted extension");
                assert!(["YAXUNIT", "Tests", "Plain"].contains(&name));
                assert_eq!(option("--safe-mode"), Some("no"));
                assert_eq!(option("--unsafe-action-protection"), None);
                fs::write(trusted(name), "fixture trusts the extension")
                    .expect("record trust on staged ib");
                return;
            }
            let inventory = arguments
                .windows(2)
                .any(|pair| pair[0] == "extension" && pair[1] == "list");
            let info = arguments
                .windows(2)
                .any(|pair| pair[0] == "extension" && pair[1] == "info");
            if inventory || info {
                let hash = if std::env::var_os("V8_RUNNER_FAKE_PLATFORM_YAXUNIT_CONFIG").is_some() {
                    "AAAAAAAAAAAAAAAAAAAAAAAAAAA="
                } else {
                    "ERERERERERERERERERERERERERE="
                };
                for name in ["Tests", "YAXUNIT", "Plain"] {
                    if info && option("--name") != Some(name) {
                        continue;
                    }
                    let safe = if trusted(name).is_file() { "no" } else { "yes" };
                    print!("name: {name}\nversion: \nactive: yes\npurpose: add-on\nsafe-mode: {safe}\nsecurity-profile-name: \nunsafe-action-protection: yes\nused-in-distributed-infobase: no\nscope: infobase\nhash-sum: {hash}\n\n");
                }
                return;
            }
        }
    }
    if let Some(save) = ibcmd_config_args(&arguments, "save") {
        let path = save.last().expect("ibcmd save destination");
        write_artifact(Path::new(path), b"payload");
        return;
    }
    if ibcmd_config_args(&arguments, "import").is_some() {
        return;
    }
    if let Some(apply) = ibcmd_config_args(&arguments, "apply") {
        if apply
            .windows(2)
            .any(|pair| pair[0] == "--extension" && pair[1] == "Tests")
        {
            if let Some(address) = std::env::var_os("V8_RUNNER_FAKE_COLD_COLLISION_GATE") {
                let mut gate =
                    std::net::TcpStream::connect(address.to_str().expect("collision gate address"))
                        .expect("notify collision writer");
                gate.write_all(&[1]).expect("stage applied");
                let mut release = [0];
                gate.read_exact(&mut release)
                    .expect("collision writer released");
                assert_eq!(release, [1]);
            }
        }
        return;
    }

    let ibcmd_generation = ibcmd_config_args(&arguments, "generation-id").is_some();
    let designer_generation = arguments
        .iter()
        .any(|argument| argument == "/GetConfigGenerationID");
    if ibcmd_generation || designer_generation {
        let mut token =
            std::env::var("V8_RUNNER_FAKE_PLATFORM_GENERATION").unwrap_or_else(|_| "1".repeat(40));
        if let (Ok(after), Some(path)) = (
            std::env::var("V8_RUNNER_FAKE_PLATFORM_GENERATION_AFTER_DUMP"),
            std::env::var_os("V8_RUNNER_FAKE_PLATFORM_CALLS"),
        ) {
            if fs::read_to_string(path).is_ok_and(|calls| {
                calls.contains("/DumpConfigToFiles") || calls.contains("\"export\"")
            }) {
                token = after;
            }
        }
        if let Ok(sequence) = std::env::var("V8_RUNNER_FAKE_PLATFORM_GENERATIONS_AFTER_LOAD") {
            let path = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_CALLS").expect("call log");
            let calls = fs::read_to_string(path).expect("platform calls");
            let (load, read) = if ibcmd_generation {
                (r#""config", "import""#, r#""generation-id""#)
            } else {
                ("/LoadConfigFromFiles", "/GetConfigGenerationID")
            };
            if let Some((_, since_load)) = calls.rsplit_once(load) {
                // The current request is already in the log. An empty item is no answer.
                let index = since_load.matches(read).count() - 1;
                token = sequence
                    .split(',')
                    .nth(index)
                    .expect("scripted generation")
                    .to_owned();
            }
        }
        let token = format!("{token}\n");
        let token = token.as_bytes();
        if ibcmd_generation {
            std::io::stdout()
                .write_all(token)
                .expect("generation response");
        } else if let Some(platform_log) = platform_log {
            write_artifact(Path::new(platform_log), token);
        }
        return;
    }
    if ibcmd_config_args(&arguments, "export").is_some() {
        directory_output = arguments.last().map(|argument| argument.as_os_str());
    }

    if let Some(directory) = directory_output {
        if std::env::var_os("V8_RUNNER_FAKE_PLATFORM_FAIL_DUMP").is_some() {
            eprintln!("controlled dump failure");
            std::process::exit(1);
        }
        let directory = Path::new(directory);
        write_artifact(
            directory.join("Configuration.xml").as_path(),
            b"<Configuration/>\n",
        );
        write_artifact(
            directory.join("Module.bsl").as_path(),
            b"Procedure Published()\nEndProcedure\n",
        );
        write_artifact(
            directory.join("ConfigDumpInfo.xml").as_path(),
            b"<ConfigDumpInfo version=\"2.20\"/>\n",
        );
        if let Some(platform_log) = platform_log {
            write_artifact(Path::new(platform_log), b"platform log");
        }
        if let Some(gate) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_DUMP_GATE") {
            let address = gate.to_str().expect("own writer gate address");
            let mut gate = std::net::TcpStream::connect(address).expect("connect own writer gate");
            gate.set_read_timeout(Some(Duration::from_secs(30)))
                .unwrap();
            gate.set_write_timeout(Some(Duration::from_secs(30)))
                .unwrap();
            // EOF is deliberately earlier than process exit: an EOF-only wait
            // must not make this live finite writer eligible for publication.
            close_output_pipes().expect("close finite writer stdout/stderr");
            gate.write_all(&std::process::id().to_le_bytes())
                .expect("held writer PID");
            gate.flush().expect("flush writer identity");
            let mut release = [0];
            // Disconnect on test failure also ends this bounded fixture, never a detached writer.
            gate.read_exact(&mut release)
                .expect("finite writer release");
            assert_eq!(release, [1]);
        }
        return;
    }

    if arguments
        .iter()
        .any(|arg| arg == "/LoadConfigFromFiles" || arg == "/UpdateDBCfg")
    {
        if let Some((list, captured)) = arguments
            .windows(2)
            .find(|pair| pair[0] == "-listFile")
            .map(|pair| &pair[1])
            .zip(std::env::var_os("V8_RUNNER_FAKE_PLATFORM_LOAD_LIST"))
        {
            fs::copy(list, captured).expect("capture partial load list");
        }
        if let Some(log) = platform_log {
            write_artifact(Path::new(log), b"platform log");
        }
        return;
    }
    let Some(output) = output else {
        eprintln!("fake platform did not receive a supported export target");
        std::process::exit(2);
    };

    if let Some(marker) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_CONSOLE_EVENT") {
        record_console_events(marker.into());
    }
    if let Some(pid_path) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_PID") {
        write_artifact(
            Path::new(&pid_path),
            std::process::id().to_string().as_bytes(),
        );
    }
    if let Some(ready_path) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_READY") {
        write_artifact(Path::new(&ready_path), b"ready");
    }
    if let Some(release_path) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_RELEASE") {
        let release_path = Path::new(&release_path);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !release_path.is_file() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for fake platform release at {}",
                release_path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    write_artifact(Path::new(output), b"payload");
    if let Some(platform_log) = platform_log {
        write_artifact(Path::new(platform_log), b"platform log");
    }
}

fn ibcmd_config_args<'a>(arguments: &'a [OsString], command: &str) -> Option<&'a [OsString]> {
    let start = arguments
        .windows(2)
        .position(|pair| pair[0] == "config" && pair[1] == command)?;
    Some(&arguments[start + 2..])
}

fn run_dump_fixture(
    scenario: &Path,
    arguments: &[OsString],
    designer_target: Option<&Path>,
    platform_log: Option<&Path>,
) {
    let joined = arguments
        .iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    let calls = fs::read_to_string(scenario.join("calls-path")).expect("call log path");
    let mut calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(calls)
        .expect("open dump call log");
    writeln!(calls, "{joined}").expect("record dump call");
    if let Some(log) = platform_log {
        write_artifact(log, format!("designer log for {joined}\n").as_bytes());
    }

    // These scenarios exercise dumps without a readable generation.
    if arguments.iter().any(|arg| arg == "/GetConfigGenerationID")
        || ibcmd_config_args(arguments, "generation-id").is_some()
    {
        return;
    }
    let ibcmd_export = ibcmd_config_args(arguments, "export");
    if ibcmd_export
        .and_then(|args| args.first())
        .is_some_and(|arg| arg == "status")
    {
        if let Some(message) = fixture_option(scenario, "status-error") {
            eprintln!("{message}");
            std::process::exit(-1);
        }
        if let Some(forecast) = fixture_option(scenario, "forecast") {
            print!("{forecast}");
        }
        return;
    }
    if arguments
        .iter()
        .any(|arg| arg == "/DumpExternalDataProcessorOrReportToFiles")
    {
        // This scenario exercises a successful process that left no descriptor.
        return;
    }
    let target = designer_target.or_else(|| ibcmd_export?.last().map(Path::new));
    let Some(target) = target else {
        panic!("unsupported fake dump command: {joined}");
    };
    if let Some(refusal) = fixture_option(scenario, "refusal") {
        let (code, flag) = refusal
            .split_once('\n')
            .expect("exit code and refusal flag");
        if arguments.iter().any(|arg| {
            arg == flag || flag.ends_with('=') && arg.to_string_lossy().starts_with(flag)
        }) {
            if flag == "--base=" && scenario.join("staged").is_file() {
                // The retry must clear even a partially written export.
                write_artifact(&target.join("unfinished.xml"), b"partial");
            }
            if let Some(message) = fixture_option(scenario, "export-error") {
                eprintln!("{message}");
            }
            std::process::exit(code.parse().expect("fake platform exit code"));
        }
    }
    fs::create_dir_all(target).expect("create fake dump target");
    if scenario.join("staged").is_file() {
        if fs::read_dir(target)
            .expect("read fake dump target")
            .next()
            .is_some()
        {
            eprintln!("fake platform requires an empty export directory");
            std::process::exit(255);
        }
        write_artifact(&target.join("Configuration.xml"), b"new\n");
        write_artifact(&target.join("Catalogs/Items.xml"), b"item\n");
        write_artifact(
            &target.join("ConfigDumpInfo.xml"),
            b"<ConfigDumpInfo version=\"2.20\"/>\n",
        );
    }
}

fn fixture_option(scenario: &Path, name: &str) -> Option<String> {
    match fs::read_to_string(scenario.join(name)) {
        Ok(value) => Some(value),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => panic!("read dump fixture option {name}: {error}"),
    }
}

/// Событие консоли (`CTRL_BREAK`, `CTRL_C`) этот процесс переживает и отмечает файлом
/// `marker`: так тест видит, что событие до потомка раннера дошло. Обработчик пишет отметку
/// первым делом, а снимает процесс раннер.
#[cfg(windows)]
fn record_console_events(marker: std::path::PathBuf) {
    static MARKER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    unsafe extern "system" fn record(kind: u32) -> i32 {
        if let Some(marker) = MARKER.get() {
            let _ = std::fs::write(marker, format!("console event {kind}"));
        }
        1
    }

    MARKER.set(marker).expect("one console event marker");
    // SAFETY: the handler is a plain function that lives for the whole process.
    assert_ne!(
        unsafe { SetConsoleCtrlHandler(Some(record), 1) },
        0,
        "install the console event handler"
    );
}

#[cfg(not(windows))]
fn record_console_events(_marker: std::path::PathBuf) {}

fn write_artifact(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create artifact parent");
    }
    std::fs::write(path, contents).expect("write fake platform artifact");
}

#[cfg(unix)]
fn close_output_pipes() -> std::io::Result<()> {
    unsafe extern "C" {
        fn close(fd: i32) -> i32;
    }
    for fd in [1, 2] {
        // SAFETY: this single-threaded fixture owns its standard descriptors;
        // all intended writes are complete. The TCP gate was opened separately.
        if unsafe { close(fd) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(windows)]
fn close_output_pipes() -> std::io::Result<()> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> *mut c_void;
        fn SetStdHandle(kind: u32, handle: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    let kinds = [(-11_i32) as u32, (-12_i32) as u32];
    let mut handles = [std::ptr::null_mut(); 2];
    for (kind, slot) in kinds.into_iter().zip(&mut handles) {
        // SAFETY: kind is Win32 STD_OUTPUT_HANDLE or STD_ERROR_HANDLE.
        let handle = unsafe { GetStdHandle(kind) };
        if handle.is_null() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "fixture standard pipe missing",
            ));
        }
        if handle == (-1_isize) as *mut c_void {
            return Err(std::io::Error::last_os_error());
        }
        *slot = handle;
    }
    for kind in kinds {
        // SAFETY: detach only this fixture's standard-handle table entries;
        // keep their owned values above until CloseHandle below.
        if unsafe { SetStdHandle(kind, std::ptr::null_mut()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    // A launcher may alias the two standard entries; each owned handle closes once.
    let unique = if handles[0] == handles[1] {
        &handles[..1]
    } else {
        &handles[..]
    };
    for &handle in unique {
        // SAFETY: these are valid process-owned handles, detached above, and
        // all intended writes are complete. The TCP gate is a different handle.
        if unsafe { CloseHandle(handle) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn close_output_pipes() -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "fixture standard pipe closure",
    ))
}

// The client has no access to the expected answer. It opens only the applied
// copy selected by the actual /F argument. An old ready file cannot satisfy a new PID.
fn f5(root: &Path, args: &[OsString]) -> bool {
    let option = |key: &str| {
        args.windows(2)
            .find(|w| w[0] == key)
            .map(|w| Path::new(&w[1]))
    };
    let client = args
        .iter()
        .any(|arg| arg == "ENTERPRISE" || arg == "DESIGNER");
    if args
        .iter()
        .any(|a| a.to_string_lossy().contains("RunUnitTests="))
    {
        return false;
    }
    let db = if client && option("/S") == Some(Path::new(r"test\sample")) {
        if matches!(
            option("/C").and_then(Path::to_str),
            Some("DoWork" | "\"DoWork\"")
        ) {
            return true;
        }
        Some(root.join("dev"))
    } else if client {
        option("/IBConnectionString")
            .and_then(|value| value.to_str()?.strip_prefix("File="))
            .map(std::path::PathBuf::from)
            .or_else(|| option("/F").map(Path::to_path_buf))
            .or_else(|| {
                args.iter().find_map(|s| {
                    s.to_str()?
                        .strip_prefix("/F")
                        .filter(|s| !s.is_empty())
                        .map(std::path::PathBuf::from)
                })
            })
    } else {
        option("--db-path").map(Path::to_path_buf)
    };
    let Some(db) = db else {
        return false;
    };
    assert!(["dev", "qa"].iter().any(|n| root.join(n) == db));
    let loaded = db.join("loaded.bsl");
    let applied = db.join("applied.bsl");
    if client {
        let bytes = fs::read(applied).expect("database has no applied module");
        assert!(bytes.starts_with(b"Procedure Version") && bytes.ends_with(b"EndProcedure\n"));
        let ready = db.join(format!("ready-{}", std::process::id()));
        let temp = ready.with_extension("tmp");
        fs::write(&temp, bytes).unwrap();
        fs::rename(temp, &ready).unwrap();
        let until = Instant::now() + Duration::from_secs(6);
        while ready.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    } else if ibcmd_config_args(args, "import").is_some() {
        let dir = option("--base-dir").unwrap_or_else(|| Path::new(args.last().unwrap()));
        if option("--base-dir").is_some() {
            assert!(args.iter().any(|p| Path::new(p).ends_with("Module.bsl")));
        }
        fs::copy(dir.join("Module.bsl"), loaded).unwrap();
        let version = fs::read_to_string(db.join("version"))
            .ok()
            .map_or(1, |s| s.parse::<u64>().unwrap());
        fs::write(db.join("version"), (version + 1).to_string()).unwrap();
    } else if ibcmd_config_args(args, "apply").is_some() {
        fs::copy(loaded, applied).unwrap();
    } else if ibcmd_config_args(args, "generation-id").is_some() {
        if let Ok(value) = fs::read_to_string(db.join("version")) {
            println!("{:040x}", value.parse::<u64>().unwrap());
        } else {
            return false;
        }
    } else if let Some(save) = ibcmd_config_args(args, "save") {
        let source = if save.iter().any(|arg| arg == "--db") {
            applied
        } else {
            loaded
        };
        fs::copy(source, Path::new(save.last().unwrap())).unwrap();
    } else if ibcmd_config_args(args, "export")
        .is_some_and(|a| a.first().is_some_and(|p| p == "info"))
    {
        let dir = args
            .iter()
            .find_map(|s| s.to_str()?.strip_prefix("--out=").filter(|p| !p.is_empty()))
            .unwrap();
        write_artifact(
            &Path::new(dir).join("ConfigDumpInfo.xml"),
            b"<ConfigDumpInfo version=\"2.20\"/>\n",
        );
    } else {
        return false;
    }
    true
}
